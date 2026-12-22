//! WAV decoding and resampling for the Whisper clients.
use std::io::Cursor;

use super::MAX_AUDIO_SECS;

const MAX_SOURCE_RATE: u32 = 192_000;
const MAX_CHANNELS: u16 = 2;
const HZ_PER_KHZ: u32 = 1000;
const FLOAT_BITS: u16 = 32;
const PCM_BITS: u16 = 16;

/// WAV bytes -> mono s16 samples + sample rate (stereo is mixed down).
pub fn decode_wav(wav: &[u8]) -> Result<(Vec<i16>, u32), String> {
    let mut r = hound::WavReader::new(Cursor::new(wav)).map_err(|e| format!("not a WAV: {e}"))?;
    let s = r.spec();
    if s.channels == 0
        || s.channels > MAX_CHANNELS
        || s.sample_rate == 0
        || s.sample_rate > MAX_SOURCE_RATE
    {
        return Err(format!(
            "unsupported WAV format (mono/stereo, up to {} kHz)",
            MAX_SOURCE_RATE / HZ_PER_KHZ
        ));
    }
    if r.duration() / s.sample_rate > MAX_AUDIO_SECS {
        return Err(format!("audio is longer than {MAX_AUDIO_SECS} seconds"));
    }
    if r.duration() == 0 {
        return Err("audio is empty".into());
    }
    let all = read_samples(&mut r)?;
    let ch = usize::from(s.channels);
    let mono = all
        .chunks(ch)
        .map(|f| (f.iter().map(|&x| i32::from(x)).sum::<i32>() / ch as i32) as i16)
        .collect();
    Ok((mono, s.sample_rate))
}

/// All samples as i16 (float and 8..32-bit int sources).
fn read_samples(r: &mut hound::WavReader<Cursor<&[u8]>>) -> Result<Vec<i16>, String> {
    let bad = |e: hound::Error| format!("bad WAV data: {e}");
    match (r.spec().sample_format, r.spec().bits_per_sample) {
        (hound::SampleFormat::Float, FLOAT_BITS) => r
            .samples::<f32>()
            .map(|v| {
                v.map(|f| (f.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16)
                    .map_err(bad)
            })
            .collect(),
        (hound::SampleFormat::Int, b @ 8..=FLOAT_BITS) => r
            .samples::<i32>()
            .map(|v| v.map(|i| to_i16(i, b)).map_err(bad))
            .collect(),
        _ => Err("unsupported WAV sample format".into()),
    }
}

fn to_i16(i: i32, bits: u16) -> i16 {
    if bits > PCM_BITS {
        (i >> (bits - PCM_BITS)) as i16
    } else {
        (i << (PCM_BITS - bits)) as i16
    }
}

/// Linear-interpolation resampler (good enough for speech recognition input).
pub fn resample(input: &[i16], from: u32, to: u32) -> Vec<i16> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let n = (input.len() as u64 * u64::from(to) / u64::from(from)) as usize;
    let step = f64::from(from) / f64::from(to);
    (0..n)
        .map(|i| {
            let pos = i as f64 * step;
            let i0 = (pos as usize).min(input.len() - 1);
            let i1 = (i0 + 1).min(input.len() - 1);
            let t = pos - i0 as f64;
            (f64::from(input[i0]) * (1.0 - t) + f64::from(input[i1]) * t).round() as i16
        })
        .collect()
}
