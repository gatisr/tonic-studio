//! WAV + MP3 encoding of f32 mono samples.
use anyhow::{anyhow, bail};
use mp3lame_encoder::{Bitrate, Builder, FlushGap, MonoPcm, Quality, VbrMode};
use std::num::NonZeroU32;

pub fn silence(ms: u32, sample_rate: u32) -> Vec<f32> {
    vec![0.0; (u64::from(ms) * u64::from(sample_rate) / 1000) as usize]
}

/// 16-bit PCM mono RIFF WAV bytes.
pub fn wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

/// MP3 bitrates (kbps) [`mp3_bytes`] supports.
pub const BITRATES: [u32; 3] = [64, 96, 128];

/// CBR MP3 via LAME, raw MPEG frames only: no ID3, no Xing/Info frame (so files concatenate cleanly).
pub fn mp3_bytes(samples: &[f32], sample_rate: u32, kbps: u32) -> anyhow::Result<Vec<u8>> {
    let brate = match kbps {
        64 => Bitrate::Kbps64,
        96 => Bitrate::Kbps96,
        128 => Bitrate::Kbps128,
        _ => bail!("unsupported MP3 bitrate {kbps} kbps (use one of {BITRATES:?})"),
    };
    let lame = |e| anyhow!("LAME setup: {e}");
    let mut b = Builder::new().ok_or_else(|| anyhow!("LAME init failed"))?;
    b.set_num_channels(1).map_err(lame)?;
    b.set_sample_rate(sample_rate).map_err(lame)?;
    // LAME would otherwise downsample at low bitrates; keep all chunks at the input rate.
    b.set_output_sample_rate(NonZeroU32::new(sample_rate))
        .map_err(lame)?;
    b.set_vbr_mode(VbrMode::Off).map_err(lame)?;
    b.set_brate(brate).map_err(lame)?;
    b.set_quality(Quality::Good).map_err(lame)?;
    b.set_to_write_vbr_tag(false).map_err(lame)?;
    let mut enc = b.build().map_err(lame)?;

    let mut out = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(samples.len()));
    enc.encode_to_vec(MonoPcm(samples), &mut out)
        .map_err(|e| anyhow!("LAME encode: {e}"))?;
    out.reserve(7200);
    enc.flush_to_vec::<FlushGap>(&mut out)
        .map_err(|e| anyhow!("LAME flush: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merge::mp3_duration_ms;

    #[test]
    fn wav_header_and_samples() {
        let w = wav_bytes(&[0.0, 1.0, -2.0, 0.5], 44100);
        assert_eq!(w.len(), 44 + 8);
        assert_eq!(&w[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()), 36 + 8);
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([w[22], w[23]]), 1);
        assert_eq!(u32::from_le_bytes(w[24..28].try_into().unwrap()), 44100);
        assert_eq!(u32::from_le_bytes(w[28..32].try_into().unwrap()), 88200);
        assert_eq!(u16::from_le_bytes([w[34], w[35]]), 16);
        assert_eq!(&w[36..40], b"data");
        assert_eq!(u32::from_le_bytes(w[40..44].try_into().unwrap()), 8);
        let pcm: Vec<i16> = w[44..]
            .chunks(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(pcm, [0, 32767, -32767, 16384]);
    }

    #[test]
    fn silence_len() {
        assert_eq!(silence(500, 44100).len(), 22050);
    }

    #[test]
    fn mp3_raw_frames_duration() {
        let sine: Vec<f32> = (0..44100)
            .map(|i| (i as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin() * 0.5)
            .collect();
        let mp3 = mp3_bytes(&sine, 44100, 96).unwrap();
        assert_eq!(mp3[0], 0xFF);
        assert_eq!(mp3[1] & 0xE0, 0xE0);
        let first_frame = &mp3[..300]; // 96 kbps @ 44.1 kHz frame = 313 bytes
        assert!(!first_frame.windows(4).any(|w| w == b"Xing" || w == b"Info"));
        assert!(!mp3[mp3.len() - 128..].starts_with(b"TAG"));
        let ms = mp3_duration_ms(&mp3);
        assert!((940..=1060).contains(&ms), "duration {ms}");
    }

    #[test]
    fn mp3_rejects_bitrate() {
        assert!(mp3_bytes(&[0.0; 100], 44100, 192).is_err());
    }
}
