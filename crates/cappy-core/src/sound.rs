//! Shared mixer. One bus per application, one device behind it.
//!
//! Every voice is interleaved stereo `f32` at [`SoundBus::rate`]. The default rate is [`MIX_RATE`].
//! The device, when a host binds one, pulls [`SoundBus::render`]. This module does not open a
//! device, does not decode, and does not resample.

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::reactive::{runtime, runtime_if_any};

/// Samples per second of every voice on the bus.
pub const MIX_RATE: u32 = 48_000;

/// Interleaved channels of every voice on the bus.
pub const MIX_CHANNELS: u16 = 2;

/// Something the mixer can pull. A paused slot is not pulled, so a voice must not advance unless
/// [`SoundVoice::pull`] runs.
pub trait SoundVoice: Send + Sync {
    /// Fills `frames` with interleaved stereo samples at the bus rate.
    fn pull(&self, frames: &mut [f32]);

    /// The mixer drops the voice on the next render.
    fn finished(&self) -> bool;

    /// Clip voices loop when this is set. A stream ignores it.
    fn set_repeating(&self, _repeat: bool) {}
}

/// Opens the output the first time a voice is added. The host binds one.
pub trait SoundOutput: Send + Sync {
    fn start(&self, bus: Arc<SoundBus>);
}

/// PCM already at the bus rate, stored as interleaved stereo `f32`.
#[derive(Clone)]
pub struct SoundClip {
    samples: Arc<[f32]>,
}

impl SoundClip {
    /// Copies interleaved stereo `samples`. A trailing sample with no pair is dropped.
    ///
    /// `samples` are already at the bus rate. Changing the rate or the channel count is the
    /// caller's job.
    #[must_use]
    pub fn pcm(samples: &[f32]) -> Self {
        let count = samples.len() & !1;
        Self {
            samples: Arc::from(&samples[..count]),
        }
    }
}

/// Handle to one voice. Dropping it leaves the voice playing. [`VoiceHandle::stop`] removes it.
#[derive(Clone)]
pub struct VoiceHandle {
    id: u64,
    bus: Weak<SoundBus>,
}

impl VoiceHandle {
    pub(crate) fn detached() -> Self {
        Self {
            id: 0,
            bus: Weak::new(),
        }
    }

    /// Removes the voice. A later render no longer pulls it.
    pub fn stop(&self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.remove(self.id);
        }
    }

    /// The next render skips this voice and leaves its cursor where it is.
    pub fn pause(&self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.set_paused(self.id, true);
        }
    }

    /// Pulls this voice again from the cursor [`pause`](Self::pause) left.
    pub fn resume(&self) {
        if let Some(bus) = self.bus.upgrade() {
            bus.set_paused(self.id, false);
        }
    }

    /// Linear gain, `0` silent through `1` full. Other values are clamped. Non-finite becomes `0`.
    pub fn set_volume(&self, volume: f32) {
        if let Some(bus) = self.bus.upgrade() {
            bus.set_voice_gain(self.id, finite_gain(volume));
        }
    }

    /// A clip restarts at the beginning when it reaches the end. A stream ignores this.
    pub fn set_repeating(&self, repeat: bool) {
        if let Some(bus) = self.bus.upgrade() {
            bus.set_repeating(self.id, repeat);
        }
    }

    /// The voice has been stopped, has played out, or was never started.
    #[must_use]
    pub fn finished(&self) -> bool {
        let Some(bus) = self.bus.upgrade() else {
            return true;
        };
        bus.voice_finished(self.id)
    }
}

struct VoiceSlot {
    id: u64,
    voice: Arc<dyn SoundVoice>,
    gain: f32,
    paused: bool,
}

struct Mixer {
    voices: Vec<VoiceSlot>,
    gain: f32,
    scratch: Vec<f32>,
    next_id: u64,
    output: Option<Arc<dyn SoundOutput>>,
    started: bool,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            voices: Vec::new(),
            gain: 1.0,
            scratch: Vec::new(),
            next_id: 0,
            output: None,
            started: false,
        }
    }
}

/// Mixes voices into one stereo buffer. The application holds one, behind [`Arc`].
pub struct SoundBus {
    rate: u32,
    inner: Mutex<Mixer>,
}

impl fmt::Debug for SoundBus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SoundBus")
    }
}

impl SoundBus {
    /// A bus at [`MIX_RATE`] that is not installed on the runtime. Tests render it themselves.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Self::with_rate(MIX_RATE)
    }

    /// A bus at `rate` samples per second. `0` uses [`MIX_RATE`]. The rate does not change.
    #[must_use]
    pub fn with_rate(rate: u32) -> Arc<Self> {
        Arc::new(Self {
            rate: live_rate(rate),
            inner: Mutex::new(Mixer::default()),
        })
    }

    /// Samples per second of every voice on this bus.
    #[must_use]
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// The bus on this thread's runtime, creating it at [`MIX_RATE`] when none is installed yet.
    ///
    /// # Panics
    /// Panics when [`crate::Application::new`] has not run on this thread.
    #[must_use]
    pub fn install() -> Arc<Self> {
        Self::install_with(MIX_RATE)
    }

    /// The installed bus. A missing bus is created at `rate`. An existing bus is returned as it
    /// is, including a rate chosen by an earlier call.
    ///
    /// # Panics
    /// Panics when [`crate::Application::new`] has not run on this thread.
    #[must_use]
    pub fn install_with(rate: u32) -> Arc<Self> {
        let runtime = runtime();
        if let Some(existing) = runtime.sound.borrow().clone() {
            return existing;
        }
        let bus = Self::with_rate(rate);
        *runtime.sound.borrow_mut() = Some(Arc::clone(&bus));
        bus
    }

    /// The installed bus. `None` before [`install`](Self::install), or before
    /// [`crate::Application::new`].
    #[must_use]
    pub fn current() -> Option<Arc<Self>> {
        runtime_if_any().and_then(|runtime| runtime.sound.borrow().clone())
    }

    /// Plays `clip` once at full gain. Dropping the handle does not stop it.
    pub fn play(self: &Arc<Self>, clip: SoundClip) -> VoiceHandle {
        self.start(clip, 1.0, false, false)
    }

    /// Plays `clip`. `paused` keeps the cursor at the start until [`VoiceHandle::resume`].
    pub fn start(
        self: &Arc<Self>,
        clip: SoundClip,
        gain: f32,
        paused: bool,
        repeat: bool,
    ) -> VoiceHandle {
        let voice = Arc::new(ClipVoice::new(clip));
        voice.set_repeating(repeat);
        self.insert(voice, gain, paused)
    }

    /// Plays `stream`. `paused` skips pulls until [`VoiceHandle::resume`].
    ///
    /// `stream` is already interleaved stereo at [`rate`](Self::rate). A full ring drops the
    /// oldest frames.
    pub fn play_playback(
        self: &Arc<Self>,
        stream: SoundPlayback,
        gain: f32,
        paused: bool,
    ) -> VoiceHandle {
        self.insert(Arc::new(PlaybackVoice::new(stream)), gain, paused)
    }

    /// Adds a stream, such as a video session. The voice's own gain is separate from `1` here.
    pub fn add_voice(self: &Arc<Self>, voice: Arc<dyn SoundVoice>) -> VoiceHandle {
        self.insert(voice, 1.0, false)
    }

    /// Linear gain applied after each voice. `0` silent through `1` full.
    pub fn set_gain(&self, gain: f32) {
        self.inner.lock().expect("sound").gain = finite_gain(gain);
    }

    /// Remembers `output` and opens it the first time a voice exists.
    pub fn bind_output(self: &Arc<Self>, output: Arc<dyn SoundOutput>) {
        let kick = {
            let mut mixer = self.inner.lock().expect("sound");
            if mixer.output.is_some() {
                return;
            }
            let kick = !mixer.started && !mixer.voices.is_empty();
            mixer.output = Some(output);
            if kick {
                mixer.started = true;
            }
            kick
        };
        if kick {
            self.kick();
        }
    }

    /// Mixes one buffer of interleaved stereo at [`rate`](Self::rate). The sum is clamped to
    /// `-1..=1`.
    pub fn render(&self, out: &mut [f32]) {
        if out.is_empty() {
            return;
        }
        let mut mixer = self.inner.lock().expect("sound");
        out.fill(0.0);
        mixer.scratch.resize(out.len(), 0.0);
        let mut done = Vec::new();
        for index in 0..mixer.voices.len() {
            if mixer.voices[index].voice.finished() {
                done.push(mixer.voices[index].id);
                continue;
            }
            if mixer.voices[index].paused {
                continue;
            }
            let voice = Arc::clone(&mixer.voices[index].voice);
            let gain = mixer.voices[index].gain * mixer.gain;
            mixer.scratch[..out.len()].fill(0.0);
            voice.pull(&mut mixer.scratch[..out.len()]);
            for (sample, source) in out.iter_mut().zip(mixer.scratch.iter()) {
                *sample += source * gain;
            }
            if voice.finished() {
                done.push(mixer.voices[index].id);
            }
        }
        if !done.is_empty() {
            mixer.voices.retain(|slot| !done.contains(&slot.id));
        }
        for sample in out.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }

    fn insert(
        self: &Arc<Self>,
        voice: Arc<dyn SoundVoice>,
        gain: f32,
        paused: bool,
    ) -> VoiceHandle {
        let (id, kick) = {
            let mut mixer = self.inner.lock().expect("sound");
            mixer.next_id = mixer.next_id.wrapping_add(1).max(1);
            let id = mixer.next_id;
            mixer.voices.push(VoiceSlot {
                id,
                voice,
                gain: finite_gain(gain),
                paused,
            });
            let kick = !mixer.started && mixer.output.is_some();
            if kick {
                mixer.started = true;
            }
            (id, kick)
        };
        if kick {
            self.kick();
        }
        VoiceHandle {
            id,
            bus: Arc::downgrade(self),
        }
    }

    fn kick(self: &Arc<Self>) {
        let output = self.inner.lock().expect("sound").output.clone();
        if let Some(output) = output {
            output.start(Arc::clone(self));
        }
    }

    fn remove(&self, id: u64) {
        self.inner
            .lock()
            .expect("sound")
            .voices
            .retain(|slot| slot.id != id);
    }

    fn set_paused(&self, id: u64, paused: bool) {
        let mut mixer = self.inner.lock().expect("sound");
        if let Some(slot) = mixer.voices.iter_mut().find(|slot| slot.id == id) {
            slot.paused = paused;
        }
    }

    fn set_voice_gain(&self, id: u64, gain: f32) {
        let mut mixer = self.inner.lock().expect("sound");
        if let Some(slot) = mixer.voices.iter_mut().find(|slot| slot.id == id) {
            slot.gain = gain;
        }
    }

    fn set_repeating(&self, id: u64, repeat: bool) {
        let voice = self
            .inner
            .lock()
            .expect("sound")
            .voices
            .iter()
            .find(|slot| slot.id == id)
            .map(|slot| Arc::clone(&slot.voice));
        if let Some(voice) = voice {
            voice.set_repeating(repeat);
        }
    }

    fn voice_finished(&self, id: u64) -> bool {
        let mixer = self.inner.lock().expect("sound");
        match mixer.voices.iter().find(|slot| slot.id == id) {
            Some(slot) => slot.voice.finished(),
            None => true,
        }
    }
}

/// Plays `clip` on the installed bus. Without a bus the handle is already finished.
/// Dropping the handle does not stop the voice.
pub fn play_sound(clip: SoundClip) -> VoiceHandle {
    match SoundBus::current() {
        Some(bus) => bus.play(clip),
        None => VoiceHandle::detached(),
    }
}

struct ClipVoice {
    samples: Arc<[f32]>,
    cursor: AtomicUsize,
    repeating: AtomicBool,
}

impl ClipVoice {
    fn new(clip: SoundClip) -> Self {
        Self {
            samples: clip.samples,
            cursor: AtomicUsize::new(0),
            repeating: AtomicBool::new(false),
        }
    }
}

impl SoundVoice for ClipVoice {
    fn pull(&self, frames: &mut [f32]) {
        if self.finished() {
            frames.fill(0.0);
            return;
        }
        let mut cursor = self.cursor.load(Ordering::Relaxed);
        let repeating = self.repeating.load(Ordering::Relaxed);
        for sample in frames.iter_mut() {
            if cursor >= self.samples.len() {
                if repeating && !self.samples.is_empty() {
                    cursor = 0;
                } else {
                    *sample = 0.0;
                    continue;
                }
            }
            *sample = self.samples[cursor];
            cursor += 1;
        }
        self.cursor.store(cursor, Ordering::Relaxed);
    }

    fn finished(&self) -> bool {
        !self.repeating.load(Ordering::Relaxed)
            && self.cursor.load(Ordering::Relaxed) >= self.samples.len()
    }

    fn set_repeating(&self, repeat: bool) {
        self.repeating.store(repeat, Ordering::Relaxed);
    }
}

fn finite_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn live_rate(rate: u32) -> u32 {
    if rate == 0 { MIX_RATE } else { rate }
}

/// Frames kept in a playback ring. About 200 ms at `rate`.
fn playback_frames(rate: u32) -> usize {
    usize::try_from(rate / 5).unwrap_or(1).max(1)
}

/// Live PCM the mixer pulls. One direction: the caller writes, the bus reads.
///
/// Samples are interleaved stereo `f32` at the rate passed to [`SoundPlayback::new`]. [`Clone`]
/// shares one ring. [`SoundPlayback::write`] does not block. A full ring drops the oldest frames.
#[derive(Clone)]
pub struct SoundPlayback {
    inner: Arc<Mutex<PlaybackRing>>,
}

struct PlaybackRing {
    samples: VecDeque<f32>,
    capacity: usize,
    closed: bool,
}

struct PlaybackVoice {
    stream: SoundPlayback,
}

impl PlaybackVoice {
    fn new(stream: SoundPlayback) -> Self {
        Self { stream }
    }
}

impl SoundPlayback {
    /// A ring of about 200 ms at `rate`. `0` uses [`MIX_RATE`].
    #[must_use]
    pub fn new(rate: u32) -> Self {
        let frames = playback_frames(live_rate(rate));
        Self {
            inner: Arc::new(Mutex::new(PlaybackRing {
                samples: VecDeque::with_capacity(frames * 2),
                capacity: frames * 2,
                closed: false,
            })),
        }
    }

    /// Copies interleaved stereo frames. A trailing sample with no pair is dropped.
    ///
    /// A closed stream ignores the write. When the ring is full, the oldest frames are dropped.
    pub fn write(&self, samples: &[f32]) {
        let mut ring = self.inner.lock().expect("playback");
        if ring.closed {
            return;
        }
        let mut incoming = &samples[..samples.len() & !1];
        if incoming.len() > ring.capacity {
            incoming = &incoming[incoming.len() - ring.capacity..];
        }
        let overflow = ring
            .samples
            .len()
            .saturating_add(incoming.len())
            .saturating_sub(ring.capacity);
        if overflow > 0 {
            ring.samples.drain(..overflow);
        }
        ring.samples.extend(incoming.iter().copied());
    }

    /// Ignores later writes. The voice finishes once the ring has been pulled empty.
    pub fn close(&self) {
        self.inner.lock().expect("playback").closed = true;
    }

    fn read_into(&self, out: &mut [f32]) {
        let mut ring = self.inner.lock().expect("playback");
        let mut filled = 0;
        while filled + 1 < out.len() && ring.samples.len() >= 2 {
            out[filled] = ring.samples.pop_front().unwrap_or(0.0);
            out[filled + 1] = ring.samples.pop_front().unwrap_or(0.0);
            filled += 2;
        }
        out[filled..].fill(0.0);
    }

    fn is_finished(&self) -> bool {
        let ring = self.inner.lock().expect("playback");
        ring.closed && ring.samples.len() < 2
    }
}

impl SoundVoice for PlaybackVoice {
    fn pull(&self, frames: &mut [f32]) {
        self.stream.read_into(frames);
    }

    fn finished(&self) -> bool {
        self.stream.is_finished()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Application;

    fn near(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1.0e-4, "{actual} != {expected}");
    }

    #[test]
    fn two_voices_sum_and_the_sum_is_clamped() {
        let bus = SoundBus::new();
        bus.play(SoundClip::pcm(&[0.25, 0.25]));
        bus.play(SoundClip::pcm(&[0.25, 0.25]));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);

        let bus = SoundBus::new();
        bus.play(SoundClip::pcm(&[0.75, 0.75]));
        bus.play(SoundClip::pcm(&[0.75, 0.75]));
        bus.set_gain(1.0);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 1.0);
    }

    #[test]
    fn master_gain_scales_the_mix() {
        let bus = SoundBus::new();
        bus.set_gain(0.5);
        bus.play(SoundClip::pcm(&[0.4, 0.4]));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.2);
    }

    #[test]
    fn pause_holds_the_cursor_and_drop_does_not_stop() {
        let bus = SoundBus::new();
        let handle = bus.play(SoundClip::pcm(&[0.2, 0.2, 0.7, 0.7]));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.2);
        handle.pause();
        bus.render(&mut out);
        near(out[0], 0.0);
        handle.resume();
        bus.render(&mut out);
        near(out[0], 0.7);

        let bus = SoundBus::new();
        let handle = bus.play(SoundClip::pcm(&[0.3, 0.3, 0.6, 0.6]));
        drop(handle);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.3);
        bus.render(&mut out);
        near(out[0], 0.6);
    }

    #[test]
    fn stop_removes_the_voice_and_repeat_wraps() {
        let bus = SoundBus::new();
        let handle = bus.play(SoundClip::pcm(&[0.4, 0.4]));
        handle.stop();
        assert!(handle.finished());
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.0);

        let handle = bus.start(SoundClip::pcm(&[0.3, 0.3]), 1.0, false, true);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.3);
        bus.render(&mut out);
        near(out[0], 0.3);
        assert!(!handle.finished());
    }

    #[test]
    fn play_sound_without_a_bus_is_already_finished() {
        Application::new();
        let handle = play_sound(SoundClip::pcm(&[1.0, 1.0]));
        assert!(handle.finished());
    }

    #[test]
    fn install_with_keeps_the_first_rate() {
        Application::new();
        let bus = SoundBus::install_with(22_050);
        assert_eq!(bus.rate(), 22_050);
        let again = SoundBus::install();
        assert_eq!(again.rate(), 22_050);
        assert!(Arc::ptr_eq(&bus, &again));
    }

    #[test]
    fn a_clip_plays_the_samples_it_was_given() {
        let bus = SoundBus::new();
        bus.play(SoundClip::pcm(&[0.5, 0.25, 0.1]));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);
        near(out[1], 0.25);
        bus.render(&mut out);
        near(out[0], 0.0);
    }

    #[test]
    fn playback_underruns_with_silence_and_keeps_the_newest_frames() {
        let bus = SoundBus::new();
        let stream = SoundPlayback::new(bus.rate());
        stream.write(&[0.3, 0.3, 0.2]);
        bus.play_playback(stream.clone(), 1.0, false);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.3);
        bus.render(&mut out);
        near(out[0], 0.0);

        let frames = (bus.rate() / 5).max(1) as usize;
        let mut samples = vec![0.1, 0.1];
        samples.extend(std::iter::repeat(0.4).take(frames * 2));
        stream.write(&samples);
        bus.render(&mut out);
        near(out[0], 0.4);
    }

    #[test]
    fn closing_a_playback_finishes_the_voice_after_the_ring_drains() {
        let bus = SoundBus::new();
        let stream = SoundPlayback::new(bus.rate());
        stream.write(&[0.5, 0.5]);
        stream.close();
        stream.write(&[0.9, 0.9]);
        let handle = bus.play_playback(stream, 1.0, false);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);
        assert!(handle.finished());
        bus.render(&mut out);
        near(out[0], 0.0);
    }
}
