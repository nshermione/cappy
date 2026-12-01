//! One output device for [`cappy_core::SoundBus`], plus helpers that turn foreign PCM into the
//! bus contract. The device stays closed until the first voice is added. A missing device leaves
//! the bus silent.
//!
//! The wasm build installs nothing. Playback there waits for a Web Audio backend. [`clip`] and
//! [`wav`] still convert samples on that target.

mod convert;

use std::sync::Arc;

use cappy_core::SoundBus;

pub use convert::{clip, wav};

#[cfg(not(target_arch = "wasm32"))]
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Installs the application bus and, on native targets, opens the default output on the first voice.
///
/// # Panics
/// Panics when [`cappy_core::Application::new`] has not run on this thread.
pub fn bind() {
    #[cfg(not(target_arch = "wasm32"))]
    bind_device();
}

#[cfg(not(target_arch = "wasm32"))]
fn bind_device() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use cappy_core::SoundOutput;

    struct CpalOutput {
        started: AtomicBool,
    }

    impl SoundOutput for CpalOutput {
        fn start(&self, bus: Arc<SoundBus>) {
            if self.started.swap(true, Ordering::SeqCst) {
                return;
            }
            std::thread::spawn(move || speaker_thread(bus));
        }
    }

    let bus = SoundBus::install();
    bus.bind_output(Arc::new(CpalOutput {
        started: AtomicBool::new(false),
    }));
}

#[cfg(not(target_arch = "wasm32"))]
fn speaker_thread(bus: Arc<SoundBus>) {
    let Ok(device) = default_device() else {
        return;
    };
    let Some((config, channels, rate)) = f32_config(&device) else {
        return;
    };
    let mut output = Output::new(bus, channels, rate);
    let stream = device.build_output_stream(
        &config,
        move |data: &mut [f32], _| output.write(data),
        |_error| {},
        None,
    );
    let Ok(stream) = stream else {
        return;
    };
    if stream.play().is_err() {
        return;
    }
    // The stream is not movable. Parking keeps it on this thread.
    loop {
        std::thread::park();
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct Output {
    bus: Arc<SoundBus>,
    channels: u16,
    /// Mix frames advanced for one device frame.
    step: f64,
    phase: f64,
    pending: Vec<f32>,
    scratch: Vec<f32>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Output {
    fn new(bus: Arc<SoundBus>, channels: u16, rate: u32) -> Self {
        let step = f64::from(bus.rate()) / f64::from(rate.max(1));
        Self {
            bus,
            channels,
            step,
            phase: 0.0,
            pending: Vec::new(),
            scratch: Vec::new(),
        }
    }

    fn write(&mut self, out: &mut [f32]) {
        let channels = usize::from(self.channels).max(1);
        if (self.step - 1.0).abs() < f64::EPSILON && channels == 2 {
            self.bus.render(out);
            return;
        }
        let frames = out.len() / channels;
        self.ensure(frames);
        for frame in 0..frames {
            let index = self.phase.floor() as usize;
            let frac = (self.phase - index as f64) as f32;
            let (left, right) = mix_frame(&self.pending, index, frac);
            let base = frame * channels;
            if channels == 1 {
                out[base] = (left + right) * 0.5;
            } else {
                out[base] = left;
                out[base + 1] = right;
            }
            self.phase += self.step;
        }
        let drop_frames = self.phase.floor() as usize;
        let drop_samples = drop_frames.saturating_mul(2).min(self.pending.len());
        self.pending.drain(..drop_samples);
        self.phase -= drop_frames as f64;
    }

    fn ensure(&mut self, frames: usize) {
        let end = self.phase + self.step * frames as f64;
        let need = end.ceil() as usize + 1;
        let have = self.pending.len() / 2;
        if have >= need {
            return;
        }
        let extra = need - have;
        self.scratch.resize(extra * 2, 0.0);
        self.bus.render(&mut self.scratch[..extra * 2]);
        self.pending.extend_from_slice(&self.scratch[..extra * 2]);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn mix_frame(pending: &[f32], index: usize, frac: f32) -> (f32, f32) {
    let (left, right) = stereo_at(pending, index);
    let (next_left, next_right) = stereo_at(pending, index + 1);
    (
        left + (next_left - left) * frac,
        right + (next_right - right) * frac,
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn stereo_at(pending: &[f32], index: usize) -> (f32, f32) {
    let start = index * 2;
    (
        pending.get(start).copied().unwrap_or(0.0),
        pending.get(start + 1).copied().unwrap_or(0.0),
    )
}

#[cfg(not(target_arch = "wasm32"))]
fn default_device() -> Result<cpal::Device, String> {
    cpal::default_host()
        .default_output_device()
        .ok_or_else(|| "no audio device".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
fn f32_config(device: &cpal::Device) -> Option<(cpal::StreamConfig, u16, u32)> {
    let configs = device.supported_output_configs().ok()?;
    for range in configs {
        let channels = range.channels();
        if channels != 1 && channels != 2 {
            continue;
        }
        if range.sample_format() != cpal::SampleFormat::F32 {
            continue;
        }
        let picked = range.with_max_sample_rate();
        return Some((picked.config(), picked.channels(), picked.sample_rate().0));
    }
    None
}
