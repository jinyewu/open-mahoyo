//! Ogg Vorbis decoding (lewton) and conversion to the mixer's stereo sample rate.

use crate::MediaError;
use crate::mixer::ClipData;
use lewton::inside_ogg::OggStreamReader;
use std::io::Cursor;

#[derive(Debug, Clone, PartialEq)]
pub struct DecodedAudio {
    pub sample_rate: u32,
    pub channels: u16,
    /// Interleaved samples in `[-1, 1]`.
    pub samples: Vec<f32>,
}

pub fn decode_ogg(bytes: &[u8]) -> Result<DecodedAudio, MediaError> {
    let err = |e: lewton::VorbisError| MediaError::Decode(e.to_string());
    let mut reader = OggStreamReader::new(Cursor::new(bytes)).map_err(err)?;
    let sample_rate = reader.ident_hdr.audio_sample_rate;
    let channels = reader.ident_hdr.audio_channels as u16;
    let mut samples = Vec::new();
    while let Some(packet) = reader.read_dec_packet_itl().map_err(err)? {
        samples.extend(packet.iter().map(|&s| s as f32 / 32768.0));
    }
    if channels == 0 || sample_rate == 0 {
        return Err(MediaError::Decode("invalid vorbis header".into()));
    }
    Ok(DecodedAudio {
        sample_rate,
        channels,
        samples,
    })
}

/// Down/up-mixes interleaved audio to stereo (mono is duplicated, extra channels dropped).
pub fn to_stereo(samples: &[f32], channels: u16) -> Vec<f32> {
    match channels {
        2 => samples.to_vec(),
        0 => Vec::new(),
        1 => samples.iter().flat_map(|&s| [s, s]).collect(),
        n => samples
            .chunks_exact(n as usize)
            .flat_map(|f| [f[0], f[1]])
            .collect(),
    }
}

/// Linear-interpolation resampler for interleaved stereo.
pub fn resample_stereo(samples: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || from == 0 || to == 0 || samples.len() < 4 {
        return samples.to_vec();
    }
    let in_frames = samples.len() / 2;
    let out_frames = (in_frames as u64 * to as u64 / from as u64) as usize;
    let ratio = from as f64 / to as f64;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = i as f64 * ratio;
        let i0 = (pos as usize).min(in_frames - 1);
        let i1 = (i0 + 1).min(in_frames - 1);
        let t = (pos - i0 as f64) as f32;
        for ch in 0..2 {
            let a = samples[i0 * 2 + ch];
            let b = samples[i1 * 2 + ch];
            out.push(a + (b - a) * t);
        }
    }
    out
}

/// Full pipeline: Ogg bytes → stereo clip at `out_rate`.
pub fn prepare_clip(bytes: &[u8], out_rate: u32) -> Result<ClipData, MediaError> {
    let audio = decode_ogg(bytes)?;
    let stereo = to_stereo(&audio.samples, audio.channels);
    Ok(resample_stereo(&stereo, audio.sample_rate, out_rate).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_bytes_fail_to_decode() {
        assert!(matches!(
            decode_ogg(b"not an ogg file"),
            Err(MediaError::Decode(_))
        ));
        assert!(prepare_clip(&[], 48_000).is_err());
    }

    #[test]
    fn channel_conversion() {
        assert_eq!(to_stereo(&[0.1, 0.2], 1), vec![0.1, 0.1, 0.2, 0.2]);
        assert_eq!(
            to_stereo(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0], 3),
            vec![1.0, 2.0, 4.0, 5.0]
        );
        assert_eq!(to_stereo(&[1.0, 2.0], 2), vec![1.0, 2.0]);
    }

    #[test]
    fn resampling_changes_length_and_interpolates() {
        let ramp: Vec<f32> = (0..100).flat_map(|i| [i as f32, -(i as f32)]).collect();
        let up = resample_stereo(&ramp, 22_050, 44_100);
        assert_eq!(up.len(), 400);
        assert!(
            (up[2] - 0.5).abs() < 1e-4,
            "midpoint interpolated: {}",
            up[2]
        );
        assert!((up[3] + 0.5).abs() < 1e-4);
        let down = resample_stereo(&ramp, 48_000, 24_000);
        assert_eq!(down.len(), 100);
        assert_eq!(resample_stereo(&ramp, 44_100, 44_100), ramp);
    }
}
