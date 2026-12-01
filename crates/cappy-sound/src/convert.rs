//! Turn PCM or WAV into interleaved stereo `f32` at a caller-chosen rate.

use cappy_core::{MIX_CHANNELS, SoundBus, SoundClip};

/// Interleaved `samples` at `rate`, written as stereo `f32` at `target_rate`.
///
/// One channel is copied to both sides. More than two channels keep the first two.
#[must_use]
pub fn clip(samples: &[f32], channels: u16, rate: u32, target_rate: u32) -> SoundClip {
    let channels = if channels <= 1 { 1 } else { 2 };
    SoundClip::pcm(&resample(
        samples,
        channels,
        rate.max(1),
        target_rate.max(1),
    ))
}

/// PCM or IEEE-float WAV, resampled to stereo `f32` at `target_rate`. Compressed files are rejected.
pub fn wav(bytes: &[u8], target_rate: u32) -> Result<SoundClip, String> {
    let (format, data) = read_wav(bytes)?;
    let decoded = decode_wav(data, &format)?;
    Ok(clip(&decoded, format.channels, format.rate, target_rate))
}

fn resample(samples: &[f32], channels: usize, rate: u32, target_rate: u32) -> Vec<f32> {
    let frames = samples.len() / channels;
    if frames == 0 {
        return Vec::new();
    }
    if rate == target_rate && channels == usize::from(MIX_CHANNELS) {
        let count = frames * channels;
        return samples[..count].to_vec();
    }
    let out_frames = ((frames as u64) * u64::from(target_rate) / u64::from(rate)).max(1) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    for index in 0..out_frames {
        let source = (index as f64) * f64::from(rate) / f64::from(target_rate);
        let left = source.floor() as usize;
        let frac = (source - left as f64) as f32;
        let right = (left + 1).min(frames - 1);
        let (l0, r0) = frame_at(samples, channels, left);
        let (l1, r1) = frame_at(samples, channels, right);
        out.push(l0 + (l1 - l0) * frac);
        out.push(r0 + (r1 - r0) * frac);
    }
    out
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

    fn near(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 1.0e-4, "{actual} != {expected}");
    }

    #[test]
    fn a_constant_mono_signal_stays_level_after_resample() {
        let clip = clip(&[0.5], 1, 24_000, 48_000);
        let bus = SoundBus::new();
        bus.play(clip);
        let mut out = [0.0; 2];
        bus.render(&mut out);
        near(out[0], 0.5);
        near(out[1], 0.5);
    }

    #[test]
    fn a_pcm_wav_plays_through_the_bus() {
        let bytes = wav_mono_i16(16_384, 48_000);
        let clip = wav(&bytes, 48_000).expect("wav");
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
