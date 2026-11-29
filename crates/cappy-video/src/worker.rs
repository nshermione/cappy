//! Decode loop. It pulls packets and writes pictures. Seek and playlists stay in the adapter.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use crate::decode::FfmpegDecoder;
use crate::packet::{EncodedPacket, PacketSource, Pull, StreamConfig};
use crate::session::Session;
use crate::sound::AudioDecoder;

/// Audio packets kept while the device buffer is full, so the picture queue can still move.
const PARKED_AUDIO: usize = 256;
/// Video packets held while two pictures are already queued, so audio packets behind them
/// can still reach the device. Without this the clock never starts and the queue never drains.
const STAGED_VIDEO: usize = 64;
/// Hard stop so a stream that never fills the cushion cannot stage the whole file.
const STAGED_VIDEO_CAP: usize = 256;
/// Below this, picture pacing waits. Encoded packets are already in the forward buffer;
/// leaving them unread while the screen queue is full lets the soundtrack underrun with the picture.
const AUDIO_CUSHION: Duration = Duration::from_millis(400);

pub(crate) fn run(
    mut source: Box<dyn PacketSource>,
    config: Option<StreamConfig>,
    session: Arc<Session>,
) {
    let mut decoder = match config {
        Some(config) => match FfmpegDecoder::open(&config) {
            Ok(decoder) => Some(decoder),
            Err(_) => {
                session.mark_finished();
                return;
            }
        },
        None => None,
    };
    let mut audio_decoder: Option<AudioDecoder> = None;
    let mut parked: VecDeque<EncodedPacket> = VecDeque::new();
    let mut staged: VecDeque<EncodedPacket> = VecDeque::new();
    let mut pending: VecDeque<crate::decode::FrameOut> = VecDeque::new();
    let mut last_published: Option<Duration> = None;
    let mut saw_end = false;
    loop {
        if source.audio_facts().is_some() {
            session.note_soundtrack();
        }
        if session.stopped() {
            break;
        }
        pump_audio(&mut parked, &mut audio_decoder, source.as_ref(), &session);
        if !session.playing() && !session.seek_pending() {
            session.wait();
            continue;
        }
        if session.seek_pending() {
            staged.clear();
            pending.clear();
        }
        let grows = decoder.as_ref().map(FfmpegDecoder::grows).unwrap_or(0);
        let pictures_waiting = flush_pending(&mut pending, &session, grows, &mut last_published);
        let audio_starving = audio_needs_packets(&session);
        if pictures_waiting && !audio_starving {
            session.wait_timeout(Duration::from_millis(20));
            continue;
        }
        let decode_video = !audio_starving
            && (!session.queue_full() || session.seek_pending() || !session.holds_picture_queue());
        if !decode_video && staged.len() >= STAGED_VIDEO_CAP {
            session.wait_timeout(Duration::from_millis(20));
            continue;
        }
        let staging_full = !decode_video
            && !audio_starving
            && (staged.len() >= STAGED_VIDEO
                || (session.pcm_full() && parked.len() >= PARKED_AUDIO));
        if staging_full {
            session.wait_timeout(Duration::from_millis(50));
            continue;
        }
        let max_edge = session.max_edge();
        let pulled = if decode_video {
            staged
                .pop_front()
                .map(Pull::Packet)
                .unwrap_or_else(|| source.pull())
        } else {
            source.pull()
        };
        let frames = match pulled {
            Pull::Packet(packet) if packet.audio => {
                saw_end = false;
                park_audio(&mut parked, packet);
                pump_audio(&mut parked, &mut audio_decoder, source.as_ref(), &session);
                Vec::new()
            }
            Pull::Packet(packet) if !decode_video => {
                saw_end = false;
                staged.push_back(packet);
                Vec::new()
            }
            Pull::Packet(packet) => {
                saw_end = false;
                let Some(decoder) = ready_decoder(&mut decoder, source.as_ref()) else {
                    session.mark_finished();
                    break;
                };
                decoder.push(&packet, max_edge)
            }
            Pull::Reset => {
                pending.clear();
                if let Some(decoder) = decoder.as_mut() {
                    decoder.reset();
                }
                if let Some(decoder) = audio_decoder.as_mut() {
                    decoder.reset();
                }
                parked.clear();
                staged.clear();
                session.clear_pcm(session.anchor_at());
                last_published = None;
                Vec::new()
            }
            Pull::Idle => {
                session.wait();
                continue;
            }
            Pull::Ended if !staged.is_empty() => {
                // The reader finished, but video packets pulled while the queue was full
                // are still here. Decode those before flushing the decoder.
                if !decode_video {
                    session.wait_timeout(Duration::from_millis(20));
                    Vec::new()
                } else {
                    let packet = staged.pop_front().expect("staged");
                    match ready_decoder(&mut decoder, source.as_ref()) {
                        Some(decoder) => decoder.push(&packet, max_edge),
                        None => Vec::new(),
                    }
                }
            }
            Pull::Ended if saw_end => {
                session.clear_accurate();
                session.mark_finished();
                session.wait();
                continue;
            }
            Pull::Ended => {
                session.clear_accurate();
                saw_end = true;
                match decoder.as_mut() {
                    Some(decoder) => decoder.finish(max_edge),
                    None => Vec::new(),
                }
            }
        };
        pending.extend(frames);
        // Publish in this turn. The next loop drops pending when a seek is waiting,
        // so a frame left until then would never reach the screen.
        let grows = decoder.as_ref().map(FfmpegDecoder::grows).unwrap_or(0);
        let _blocked = flush_pending(&mut pending, &session, grows, &mut last_published);
    }
}

/// Publishes pictures until the screen queue is full. Frames that do not fit stay queued,
/// so one packet that decodes several pictures does not throw the rest away.
/// Returns true when pictures are still waiting.
fn flush_pending(
    pending: &mut VecDeque<crate::decode::FrameOut>,
    session: &Session,
    grows: u32,
    last_published: &mut Option<Duration>,
) -> bool {
    while !pending.is_empty() {
        let pacing = session.holds_picture_queue();
        if pacing && session.queue_full() {
            return true;
        }
        let frame = pending.pop_front().expect("frame");
        session.publish(frame, grows, last_published);
    }
    false
}

fn audio_needs_packets(session: &Session) -> bool {
    session.audio_live() && session.pcm_started() && session.pcm_below(AUDIO_CUSHION)
}

fn park_audio(parked: &mut VecDeque<EncodedPacket>, packet: EncodedPacket) {
    parked.push_back(packet);
    while parked.len() > PARKED_AUDIO {
        parked.pop_front();
    }
}

fn pump_audio(
    parked: &mut VecDeque<EncodedPacket>,
    audio_decoder: &mut Option<AudioDecoder>,
    source: &dyn PacketSource,
    session: &Session,
) {
    if !session.audio_live() {
        return;
    }
    while !session.pcm_full() {
        let Some(packet) = parked.pop_front() else {
            break;
        };
        let Some(decoder) = ready_audio(audio_decoder, source, session) else {
            parked.push_front(packet);
            break;
        };
        let pcm = decoder.push(&packet);
        session.push_pcm(&pcm);
    }
}

fn ready_audio<'a>(
    slot: &'a mut Option<AudioDecoder>,
    source: &dyn PacketSource,
    session: &Session,
) -> Option<&'a mut AudioDecoder> {
    if slot.is_none() {
        let facts = source.audio_facts()?;
        let (channels, rate) = session.audio_format()?;
        *slot = AudioDecoder::open(&facts, rate, channels).ok();
    }
    slot.as_mut()
}

fn ready_decoder<'a>(
    decoder: &'a mut Option<FfmpegDecoder>,
    source: &dyn PacketSource,
) -> Option<&'a mut FfmpegDecoder> {
    if decoder.is_none() {
        *decoder = source
            .config()
            .and_then(|config| FfmpegDecoder::open(&config).ok());
    }
    decoder.as_mut()
}
