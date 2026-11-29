//! Shared mixer. One bus per application, one device behind it.
//!
//! Clips and video voices are interleaved stereo at [`MIX_RATE`]. The device, when a host binds
//! one, pulls [`SoundBus::render`]. This module does not open a device and does not decode.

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
    /// Fills `frames` with interleaved stereo samples at [`MIX_RATE`].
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

/// PCM already in memory, stored as interleaved stereo at [`MIX_RATE`].
#[derive(Clone)]
pub struct SoundClip {
    samples: Arc<[f32]>,
}

impl SoundClip {
    /// Interleaved `samples` at `rate`. One or two channels. Other channel counts become stereo
    /// by keeping the first two, or mono when there is only one.
    #[must_use]
    pub fn pcm(samples: &[f32], channels: u16, rate: u32) -> Self {
        let channels = if channels <= 1 { 1 } else { 2 };
        Self {
            samples: resample(samples, channels, rate.max(1)),
        }
    }

    /// PCM or IEEE-float WAV. Compressed files are rejected.
    pub fn wav(bytes: &[u8]) -> Result<Self, String> {
        let (format, data) = read_wav(bytes)?;
        let decoded = decode_wav(data, &format)?;
        Ok(Self::pcm(&decoded, format.channels, format.rate))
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
    inner: Mutex<Mixer>,
}

impl fmt::Debug for SoundBus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SoundBus")
    }
}

impl SoundBus {
    /// A bus that is not installed on the runtime. Tests render it themselves.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Mixer::default()),
        })
    }

    /// The bus on this thread's runtime, creating it when none is installed yet.
    ///
    /// # Panics
    /// Panics when [`crate::Application::new`] has not run on this thread.
    #[must_use]
    pub fn install() -> Arc<Self> {
        let runtime = runtime();
        if let Some(existing) = runtime.sound.borrow().clone() {
            return existing;
        }
        let bus = Self::new();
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

    /// Mixes one buffer of interleaved stereo at [`MIX_RATE`]. The sum is clamped to `-1..=1`.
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

fn resample(samples: &[f32], channels: usize, rate: u32) -> Arc<[f32]> {
    let frames = samples.len() / channels;
    if frames == 0 {
        return Arc::from([]);
    }
    if rate == MIX_RATE && channels == usize::from(MIX_CHANNELS) {
        let count = frames * channels;
        return Arc::from(&samples[..count]);
    }
    let out_frames = ((frames as u64) * u64::from(MIX_RATE) / u64::from(rate)).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    for index in 0..out_frames {
        let source = (index as f64) * f64::from(rate) / f64::from(MIX_RATE);
        let left = source.floor() as usize;
        let frac = (source - left as f64) as f32;
        let right = (left + 1).min(frames - 1);
        let (l0, r0) = frame_at(samples, channels, left);
        let (l1, r1) = frame_at(samples, channels, right);
        out.push(l0 + (l1 - l0) * frac);
        out.push(r0 + (r1 - r0) * frac);
    }
    Arc::from(out)
}

fn frame_at(samples: &[f32], channels: usize, frame: usize) -> (f32, f32) {
    let start = frame * channels;
    let left = samples.get(start).copied().unwrap_or(0.0);
    if channels == 1 {
        (left, left)
    } else {
        (left, samples.get(start + 1).copied().unwrap_or(left))
    }
}

struct WavFormat {
    format: u16,
    channels: u16,
    rate: u32,
    bits: u16,
}

fn read_wav(bytes: &[u8]) -> Result<(WavFormat, &[u8]), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a wav file".to_owned());
    }
    let mut offset = 12;
    let mut format = None;
    let mut data = None;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().expect("wav size"))
            as usize;
        offset += 8;
        if offset + size > bytes.len() {
            return Err("wav chunk is truncated".to_owned());
        }
        let chunk = &bytes[offset..offset + size];
        if id == b"fmt " {
            format = Some(read_fmt(chunk)?);
        } else if id == b"data" {
            data = Some(chunk);
        }
        offset += size + (size & 1);
    }
    let format = format.ok_or_else(|| "wav file has no fmt chunk".to_owned())?;
    let data = data.ok_or_else(|| "wav file has no data chunk".to_owned())?;
    Ok((format, data))
}

fn read_fmt(chunk: &[u8]) -> Result<WavFormat, String> {
    if chunk.len() < 16 {
        return Err("wav fmt chunk is short".to_owned());
    }
    let format = u16::from_le_bytes(chunk[0..2].try_into().expect("wav format"));
    let channels = u16::from_le_bytes(chunk[2..4].try_into().expect("wav channels"));
    let rate = u32::from_le_bytes(chunk[4..8].try_into().expect("wav rate"));
    let bits = u16::from_le_bytes(chunk[14..16].try_into().expect("wav bits"));
    if format != 1 && format != 3 {
        return Err("wav compression is not pcm".to_owned());
    }
    if channels != 1 && channels != 2 {
        return Err("wav needs one or two channels".to_owned());
    }
    if rate == 0 {
        return Err("wav sample rate is zero".to_owned());
    }
    let allowed = if format == 3 {
        bits == 32
    } else {
        matches!(bits, 8 | 16 | 24 | 32)
    };
    if !allowed {
        return Err("wav sample width is not supported".to_owned());
    }
    Ok(WavFormat {
        format,
        channels,
        rate,
        bits,
    })
}

fn decode_wav(data: &[u8], format: &WavFormat) -> Result<Vec<f32>, String> {
    let width = usize::from(format.bits / 8);
    let frame = width * usize::from(format.channels);
    if frame == 0 {
        return Err("wav frame is empty".to_owned());
    }
    let frames = data.len() / frame;
    let mut samples = Vec::with_capacity(frames * usize::from(format.channels));
    for frame_index in 0..frames {
        let start = frame_index * frame;
        for channel in 0..usize::from(format.channels) {
            let sample = &data[start + channel * width..start + (channel + 1) * width];
            samples.push(decode_sample(sample, format)?);
        }
    }
    Ok(samples)
}

fn decode_sample(sample: &[u8], format: &WavFormat) -> Result<f32, String> {
    if format.format == 3 {
        let bytes: [u8; 4] = sample
            .try_into()
            .map_err(|_| "wav float sample is short".to_owned())?;
        return Ok(f32::from_le_bytes(bytes));
    }
    let value = match format.bits {
        8 => (f32::from(sample[0]) - 128.0) / 128.0,
        16 => {
            let bytes: [u8; 2] = sample
                .try_into()
                .map_err(|_| "wav sample is short".to_owned())?;
            f32::from(i16::from_le_bytes(bytes)) / 32768.0
        }
        24 => {
            let unsigned =
                u32::from(sample[0]) | (u32::from(sample[1]) << 8) | (u32::from(sample[2]) << 16);
            let signed = if unsigned & 0x80_0000 == 0 {
                unsigned as i32
            } else {
                (unsigned | 0xFF00_0000) as i32
            };
            signed as f32 / 8_388_608.0
        }
        32 => {
            let bytes: [u8; 4] = sample
                .try_into()
                .map_err(|_| "wav sample is short".to_owned())?;
            i32::from_le_bytes(bytes) as f32 / 2_147_483_648.0
        }
        _ => return Err("wav sample width is not supported".to_owned()),
    };
    Ok(value)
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
        bus.play(SoundClip::pcm(&[0.25, 0.25], 2, MIX_RATE));
        bus.play(SoundClip::pcm(&[0.25, 0.25], 2, MIX_RATE));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);

        let bus = SoundBus::new();
        bus.play(SoundClip::pcm(&[0.75, 0.75], 2, MIX_RATE));
        bus.play(SoundClip::pcm(&[0.75, 0.75], 2, MIX_RATE));
        bus.set_gain(1.0);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 1.0);
    }

    #[test]
    fn master_gain_scales_the_mix() {
        let bus = SoundBus::new();
        bus.set_gain(0.5);
        bus.play(SoundClip::pcm(&[0.4, 0.4], 2, MIX_RATE));
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.2);
    }

    #[test]
    fn pause_holds_the_cursor_and_drop_does_not_stop() {
        let bus = SoundBus::new();
        let handle = bus.play(SoundClip::pcm(&[0.2, 0.2, 0.7, 0.7], 2, MIX_RATE));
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
        let handle = bus.play(SoundClip::pcm(&[0.3, 0.3, 0.6, 0.6], 2, MIX_RATE));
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
        let handle = bus.play(SoundClip::pcm(&[0.4, 0.4], 2, MIX_RATE));
        handle.stop();
        assert!(handle.finished());
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.0);

        let handle = bus.start(SoundClip::pcm(&[0.3, 0.3], 2, MIX_RATE), 1.0, false, true);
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
        let handle = play_sound(SoundClip::pcm(&[1.0, 1.0], 1, MIX_RATE));
        assert!(handle.finished());
    }

    #[test]
    fn a_pcm_wav_plays_through_the_bus() {
        let bytes = wav_mono_i16(16_384, MIX_RATE);
        let clip = SoundClip::wav(&bytes).expect("wav");
        let bus = SoundBus::new();
        bus.play(clip);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);
        near(out[1], 0.5);
    }

    fn wav_mono_i16(sample: i16, rate: u32) -> Vec<u8> {
        let data = sample.to_le_bytes();
        let mut bytes = Vec::new();
        bytes.extend(b"RIFF");
        bytes.extend(36u32.wrapping_add(data.len() as u32).to_le_bytes());
        bytes.extend(b"WAVE");
        bytes.extend(b"fmt ");
        bytes.extend(16u32.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(rate.to_le_bytes());
        bytes.extend((rate * 2).to_le_bytes());
        bytes.extend(2u16.to_le_bytes());
        bytes.extend(16u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        bytes
    }
}
