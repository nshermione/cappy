//! Encoded packets between the reader and the decoder.
//!
//! The reader pushes. Play pulls. Neither waits for the other to finish a frame.
//! The store holds about a minute ahead of the playhead, then the reader pauses.
//! Packets already played are dropped, except the GOP the decoder still has open.
//! A seek throws the store away and the reader starts again at the new time.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::packet::{AudioFacts, EncodedPacket, PacketSource, Pull, StreamConfig};
use crate::session::Session;

pub(crate) const RESUME_AHEAD: Duration = Duration::from_secs(30);
const PAUSE_AHEAD: Duration = Duration::from_secs(60);

struct Slot {
    packet: EncodedPacket,
    at: Option<Duration>,
}

struct Shared {
    packets: VecDeque<Slot>,
    /// Next slot play has not taken.
    cursor: usize,
    /// Play must flush the decoder before the next packet.
    reset: bool,
    ended: bool,
    closed: bool,
    /// Last video time handed to play.
    taken: Option<Duration>,
    /// Bumped on seek so a read that started earlier is thrown away.
    generation: u64,
    pending_seek: Option<Duration>,
    /// Reader is paused because the store is a minute ahead.
    high: bool,
    time_base: Option<(i32, i32)>,
    config: Option<StreamConfig>,
    audio: Option<AudioFacts>,
}

/// Shared by the reader thread and the decode thread.
#[derive(Clone)]
pub(crate) struct ForwardBuffer {
    shared: Arc<Mutex<Shared>>,
    wake: Arc<Condvar>,
    session: Arc<Session>,
}

impl ForwardBuffer {
    pub(crate) fn spawn(inner: Box<dyn PacketSource>, session: Arc<Session>) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            packets: VecDeque::new(),
            cursor: 0,
            reset: false,
            ended: false,
            closed: false,
            taken: None,
            generation: 0,
            pending_seek: None,
            high: false,
            time_base: None,
            config: None,
            audio: None,
        }));
        let wake = Arc::new(Condvar::new());
        let buffer = Self {
            shared: Arc::clone(&shared),
            wake: Arc::clone(&wake),
            session: Arc::clone(&session),
        };
        std::thread::spawn(move || read_ahead(inner, shared, wake));
        buffer
    }

    /// Drops every stored packet and asks the reader to start at `at`.
    pub(crate) fn flush(&self, at: Duration) {
        let mut shared = self.shared.lock().expect("video");
        shared.generation = shared.generation.wrapping_add(1);
        shared.packets.clear();
        shared.cursor = 0;
        shared.reset = true;
        shared.ended = false;
        shared.taken = None;
        shared.high = false;
        shared.pending_seek = Some(at);
        self.wake.notify_all();
    }

    pub(crate) fn close(&self) {
        self.shared.lock().expect("video").closed = true;
        self.wake.notify_all();
    }

    /// Media still in the store. One range from the open GOP through the newest packet.
    pub(crate) fn ranges(&self) -> Vec<(Duration, Duration)> {
        let shared = self.shared.lock().expect("video");
        let mut times: Vec<Duration> = shared
            .packets
            .iter()
            .filter(|slot| !slot.packet.audio)
            .filter_map(|slot| slot.at)
            .collect();
        times.sort();
        let Some(start) = times.first().copied() else {
            return Vec::new();
        };
        let end = times.last().copied().unwrap_or(start);
        vec![(start, end)]
    }
}

impl PacketSource for ForwardBuffer {
    fn pull(&mut self) -> Pull {
        let mut shared = self.shared.lock().expect("video");
        loop {
            if shared.reset {
                shared.reset = false;
                return Pull::Reset;
            }
            if shared.cursor < shared.packets.len() {
                let packet = shared.packets[shared.cursor].packet.clone();
                if !packet.audio
                    && let Some(at) = shared.packets[shared.cursor].at
                {
                    shared.taken = Some(at);
                }
                shared.cursor += 1;
                drop_played(&mut shared);
                self.wake.notify_all();
                return Pull::Packet(packet);
            }
            if shared.ended || shared.closed || self.session.stopped() {
                return Pull::Ended;
            }
            if !self.session.playing() && !self.session.seek_pending() {
                return Pull::Idle;
            }
            let (next, _) = self
                .wake
                .wait_timeout(shared, Duration::from_millis(50))
                .expect("video");
            shared = next;
        }
    }

    fn config(&self) -> Option<StreamConfig> {
        self.shared.lock().expect("video").config.clone()
    }

    fn audio_facts(&self) -> Option<AudioFacts> {
        self.shared.lock().expect("video").audio.clone()
    }
}

fn read_ahead(mut inner: Box<dyn PacketSource>, shared: Arc<Mutex<Shared>>, wake: Arc<Condvar>) {
    note_facts(inner.as_ref(), &shared);
    loop {
        if shared.lock().expect("video").closed {
            break;
        }
        let seek = shared.lock().expect("video").pending_seek.take();
        if let Some(at) = seek {
            let generation = shared.lock().expect("video").generation;
            inner.seek_to(at);
            if shared.lock().expect("video").generation != generation {
                continue;
            }
        }
        {
            let mut guard = shared.lock().expect("video");
            if guard.closed {
                break;
            }
            let depth = ahead(&guard);
            if guard.high {
                if depth >= RESUME_AHEAD {
                    let _ = wake.wait_timeout(guard, Duration::from_millis(50));
                    continue;
                }
                guard.high = false;
            } else if depth >= PAUSE_AHEAD {
                guard.high = true;
                let _ = wake.wait_timeout(guard, Duration::from_millis(50));
                continue;
            }
        }
        let generation = shared.lock().expect("video").generation;
        let pulled = inner.pull();
        note_facts(inner.as_ref(), &shared);
        let mut guard = shared.lock().expect("video");
        if guard.closed {
            break;
        }
        if guard.generation != generation {
            if matches!(pulled, Pull::Reset) {
                guard.reset = true;
                guard.ended = false;
                guard.packets.clear();
                guard.cursor = 0;
                guard.taken = None;
                wake.notify_all();
            }
            continue;
        }
        match pulled {
            Pull::Packet(packet) => {
                let at = guard
                    .time_base
                    .and_then(|(num, den)| media_at(packet.pts, num, den));
                guard.packets.push_back(Slot { packet, at });
                wake.notify_all();
            }
            Pull::Reset => {
                guard.packets.clear();
                guard.cursor = 0;
                guard.taken = None;
                guard.ended = false;
                guard.reset = true;
                wake.notify_all();
            }
            Pull::Idle => {
                drop(guard);
                let _ = wake
                    .wait_timeout(shared.lock().expect("video"), Duration::from_millis(20))
                    .expect("video");
            }
            Pull::Ended => {
                guard.ended = true;
                wake.notify_all();
                loop {
                    if guard.closed {
                        return;
                    }
                    if guard.pending_seek.is_some() {
                        guard.ended = false;
                        break;
                    }
                    guard = wake
                        .wait_timeout(guard, Duration::from_millis(50))
                        .expect("video")
                        .0;
                }
            }
        }
    }
}

fn note_facts(inner: &dyn PacketSource, shared: &Mutex<Shared>) {
    let mut guard = shared.lock().expect("video");
    if guard.config.is_none()
        && let Some(config) = inner.config()
    {
        guard.time_base = Some((config.time_base_num, config.time_base_den));
        guard.config = Some(config);
    }
    if guard.audio.is_none() {
        guard.audio = inner.audio_facts();
    }
}

fn ahead(shared: &Shared) -> Duration {
    let newest = shared
        .packets
        .iter()
        .filter(|slot| !slot.packet.audio)
        .filter_map(|slot| slot.at)
        .max();
    let Some(newest) = newest else {
        return Duration::ZERO;
    };
    let origin = shared.taken.or_else(|| {
        shared
            .packets
            .iter()
            .filter(|slot| !slot.packet.audio)
            .filter_map(|slot| slot.at)
            .min()
    });
    origin
        .map(|origin| newest.saturating_sub(origin))
        .unwrap_or_default()
}

/// Drops packets before the keyframe that still starts the GOP play is inside.
fn drop_played(shared: &mut Shared) {
    let Some(playhead) = shared.taken else {
        return;
    };
    let open = shared.packets.iter().enumerate().rev().find(|(_, slot)| {
        slot.packet.key && !slot.packet.audio && slot.at.is_some_and(|at| at <= playhead)
    });
    let keep = open
        .map(|(index, _)| index)
        .unwrap_or(shared.cursor)
        .min(shared.cursor);
    if keep == 0 {
        return;
    }
    for _ in 0..keep {
        shared.packets.pop_front();
    }
    shared.cursor -= keep;
}

fn media_at(pts: Option<i64>, num: i32, den: i32) -> Option<Duration> {
    let pts = pts.filter(|pts| *pts >= 0)?;
    if den <= 0 || num < 0 {
        return None;
    }
    let seconds = (pts as f64) * f64::from(num) / f64::from(den);
    if !seconds.is_finite() || seconds < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(seconds))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::packet::{EncodedPacket, VideoCodec};

    struct Script {
        next_ms: u64,
        reset: bool,
    }

    impl PacketSource for Script {
        fn pull(&mut self) -> Pull {
            if self.reset {
                self.reset = false;
                return Pull::Reset;
            }
            if self.next_ms > 180_000 {
                return Pull::Ended;
            }
            let pts = self.next_ms as i64;
            self.next_ms += 100;
            Pull::Packet(EncodedPacket {
                data: vec![1],
                pts: Some(pts),
                key: pts % 1000 == 0,
                audio: false,
            })
        }

        fn seek_to(&mut self, at: Duration) {
            self.next_ms = u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
            self.reset = true;
        }

        fn config(&self) -> Option<StreamConfig> {
            Some(StreamConfig {
                codec: VideoCodec::H264,
                time_base_num: 1,
                time_base_den: 1000,
                extradata: Vec::new(),
            })
        }
    }

    fn span(ranges: &[(Duration, Duration)]) -> Duration {
        ranges
            .iter()
            .map(|(start, end)| end.saturating_sub(*start))
            .max()
            .unwrap_or_default()
    }

    fn covers(ranges: &[(Duration, Duration)], at: Duration) -> bool {
        ranges.iter().any(|(start, end)| *start <= at && at <= *end)
    }

    fn wait_until(buffer: &ForwardBuffer, ready: impl Fn(&[(Duration, Duration)]) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let ranges = buffer.ranges();
            if ready(&ranges) {
                return;
            }
            assert!(Instant::now() < deadline, "ranges {ranges:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn closing_the_store_drops_the_session() {
        let session = Session::new(Vec::new(), None, Duration::from_secs(1), true);
        let weak = Arc::downgrade(&session);
        let buffer = ForwardBuffer::spawn(
            Box::new(Script {
                next_ms: 0,
                reset: false,
            }),
            Arc::clone(&session),
        );
        session.attach_forward(buffer);
        session.close_forward();
        drop(session);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn the_window_drops_played_media_and_restarts_at_a_seek() {
        let session = Session::new(Vec::new(), None, Duration::from_secs(180), true);
        let buffer = ForwardBuffer::spawn(
            Box::new(Script {
                next_ms: 0,
                reset: false,
            }),
            session,
        );
        wait_until(&buffer, |ranges| {
            span(ranges) >= Duration::from_secs(59) && span(ranges) <= Duration::from_secs(61)
        });
        std::thread::sleep(Duration::from_millis(80));
        let filled = buffer.ranges();
        assert!(
            span(&filled) <= Duration::from_secs(61),
            "preload kept reading past a minute: {filled:?}"
        );

        let mut play = buffer.clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match play.pull() {
                Pull::Packet(packet) if packet.pts.unwrap_or(0) >= 10_000 => break,
                Pull::Packet(_) | Pull::Reset => {}
                Pull::Idle | Pull::Ended => {
                    assert!(Instant::now() < deadline, "play did not reach 10s");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
        let played = buffer.ranges();
        assert!(
            !covers(&played, Duration::ZERO),
            "played media is still buffered {played:?}"
        );
        assert!(span(&played) <= Duration::from_secs(61), "{played:?}");

        buffer.flush(Duration::from_secs(90));
        wait_until(&buffer, |ranges| {
            ranges
                .first()
                .is_some_and(|(start, _)| *start >= Duration::from_secs(89))
                && span(ranges) >= Duration::from_secs(30)
                && span(ranges) <= Duration::from_secs(61)
        });
        let restarted = buffer.ranges();
        assert!(
            !covers(&restarted, Duration::from_secs(10)),
            "the old window survived the seek {restarted:?}"
        );
        assert!(span(&restarted) <= Duration::from_secs(61), "{restarted:?}");
    }
}
