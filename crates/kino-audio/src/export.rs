//! The WAV writer: the mix is written block by block, never held whole.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use crate::AudioError;
use crate::decode::StereoAudio;
use crate::dsp::{AudioMixer, linear_to_db};

/// Sample encoding for standalone WAV output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavSampleFormat {
    /// 16-bit signed integer PCM (`WAVE_FORMAT_PCM = 1`).
    Pcm16,
    /// 32-bit IEEE little-endian floating point (`WAVE_FORMAT_IEEE_FLOAT = 3`).
    Float32,
}

/// Telemetry returned by streaming export and WAV write operations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExportStats {
    pub frames_written: usize,
    pub bytes_written: usize,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub peak_linear: f32,
    pub peak_dbfs: f64,
}

/// Writes a RIFF/WAVE header for stereo PCM or IEEE float audio of `total_frames` frames.
fn write_wav_header<W: Write>(
    writer: &mut W,
    sample_rate: u32,
    channels: u16,
    total_frames: usize,
    format: WavSampleFormat,
) -> Result<usize, AudioError> {
    let (audio_format, bits_per_sample): (u16, u16) = match format {
        WavSampleFormat::Pcm16 => (1, 16),
        WavSampleFormat::Float32 => (3, 32),
    };
    let bytes_per_sample = (bits_per_sample / 8) as usize;
    let block_align = channels * (bits_per_sample / 8);
    let byte_rate = sample_rate * block_align as u32;
    let data_bytes = total_frames
        .checked_mul(channels as usize * bytes_per_sample)
        .ok_or_else(|| AudioError::Audio("WAV size overflow".to_string()))?;
    let data_size = u32::try_from(data_bytes)
        .map_err(|_| AudioError::Audio("WAV data chunk exceeds 4 GiB RIFF limit".to_string()))?;
    let riff_size = data_size
        .checked_add(36)
        .ok_or_else(|| AudioError::Audio("WAV RIFF chunk exceeds 4 GiB limit".to_string()))?;

    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&audio_format.to_le_bytes());
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&bits_per_sample.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_size.to_le_bytes());
    writer.write_all(&header)?;
    Ok(header.len())
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    (clamped * 32767.0).round() as i16
}

/// Writes a planar [`StereoAudio`] buffer to any `Write` destination as a standard WAV stream.
pub fn write_wav_to_writer<W: Write>(
    writer: &mut W,
    audio: &StereoAudio,
    format: WavSampleFormat,
) -> Result<usize, AudioError> {
    let frames = audio.len();
    let mut written = write_wav_header(writer, audio.sample_rate, 2, frames, format)?;
    let mut chunk = Vec::with_capacity(4096 * 8);

    for i in 0..frames {
        let l = audio.left[i];
        let r = audio.right[i];
        match format {
            WavSampleFormat::Pcm16 => {
                chunk.extend_from_slice(&f32_to_i16(l).to_le_bytes());
                chunk.extend_from_slice(&f32_to_i16(r).to_le_bytes());
            }
            WavSampleFormat::Float32 => {
                chunk.extend_from_slice(&l.to_le_bytes());
                chunk.extend_from_slice(&r.to_le_bytes());
            }
        }
        if chunk.len() >= 16384 {
            writer.write_all(&chunk)?;
            written += chunk.len();
            chunk.clear();
        }
    }

    if !chunk.is_empty() {
        writer.write_all(&chunk)?;
        written += chunk.len();
    }
    writer.flush()?;
    Ok(written)
}

/// Encodes a [`StereoAudio`] buffer directly into an in-memory WAV `Vec<u8>`.
pub fn encode_wav_bytes(
    audio: &StereoAudio,
    format: WavSampleFormat,
) -> Result<Vec<u8>, AudioError> {
    let bytes_per_frame = match format {
        WavSampleFormat::Pcm16 => 4,
        WavSampleFormat::Float32 => 8,
    };
    let mut out = Vec::with_capacity(44 + audio.len() * bytes_per_frame);
    write_wav_to_writer(&mut out, audio, format)?;
    Ok(out)
}

/// Writes a [`StereoAudio`] buffer to `path` as a standalone WAV file.
pub fn write_wav_file(
    path: &Path,
    audio: &StereoAudio,
    format: WavSampleFormat,
) -> Result<usize, AudioError> {
    let file = File::create(path)?;
    let mut writer = BufWriter::new(file);
    write_wav_to_writer(&mut writer, audio, format)
}

/// Streams latency-compensated audio from `mixer` directly into a WAV `Write` sink in blocks
/// without buffering the entire timeline in RAM.
pub fn stream_mixer_to_wav<W: Write>(
    mixer: &mut AudioMixer,
    duration_seconds: f64,
    format: WavSampleFormat,
    writer: &mut W,
) -> Result<ExportStats, AudioError> {
    let sr = mixer.sample_rate().max(1);
    let total_frames = (duration_seconds.max(0.0) * sr as f64).round() as usize;
    let mut bytes_written = write_wav_header(writer, sr, 2, total_frames, format)?;

    mixer.reset();
    let latency = mixer.latency_frames();
    let render_frames = total_frames + latency;
    let block_size = 4096usize;
    let mut block = vec![0.0_f32; block_size * 2];
    let mut byte_buf = Vec::with_capacity(block_size * 8);

    let mut raw_pos = 0usize;
    let mut frames_written = 0usize;
    let mut peak_linear = 0.0_f32;

    while raw_pos < render_frames {
        let chunk = (render_frames - raw_pos).min(block_size);
        mixer.render_block(raw_pos as u64, chunk, &mut block[..chunk * 2]);

        byte_buf.clear();
        for i in 0..chunk {
            let global = raw_pos + i;
            if global >= latency && frames_written < total_frames {
                let l = block[i * 2];
                let r = block[i * 2 + 1];
                peak_linear = peak_linear.max(l.abs()).max(r.abs());
                match format {
                    WavSampleFormat::Pcm16 => {
                        byte_buf.extend_from_slice(&f32_to_i16(l).to_le_bytes());
                        byte_buf.extend_from_slice(&f32_to_i16(r).to_le_bytes());
                    }
                    WavSampleFormat::Float32 => {
                        byte_buf.extend_from_slice(&l.to_le_bytes());
                        byte_buf.extend_from_slice(&r.to_le_bytes());
                    }
                }
                frames_written += 1;
            }
        }
        if !byte_buf.is_empty() {
            writer.write_all(&byte_buf)?;
            bytes_written += byte_buf.len();
        }
        raw_pos += chunk;
    }

    writer.flush()?;

    Ok(ExportStats {
        frames_written,
        bytes_written,
        duration_seconds: frames_written as f64 / sr as f64,
        sample_rate: sr,
        peak_linear,
        peak_dbfs: linear_to_db(peak_linear as f64),
    })
}
