//! Zero-temp-file streaming audio export pipe (to `ffmpeg` stdin) and standalone WAV writer.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::decode::StereoAudio;
use crate::dsp::{AudioMixer, linear_to_db};
use crate::{AudioError, OUTPUT_CHANNELS};

/// Sample encoding for standalone WAV output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WavSampleFormat {
    /// 16-bit signed integer PCM (`WAVE_FORMAT_PCM = 1`).
    Pcm16,
    /// 32-bit IEEE little-endian floating point (`WAVE_FORMAT_IEEE_FLOAT = 3`).
    Float32,
}

/// Target codec when streaming mixed 48 kHz stereo `f32le` PCM into `ffmpeg` stdin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportAudioCodec {
    /// AAC in MP4/M4A container (default `192` kbps).
    Aac { bitrate_kbps: u32 },
    /// Opus in WebM/OGG container (default `160` kbps).
    Opus { bitrate_kbps: u32 },
    /// Lossless FLAC.
    Flac,
    /// Uncompressed 16-bit PCM WAV.
    WavPcm16,
    /// Uncompressed 32-bit float WAV.
    WavFloat32,
}

impl Default for ExportAudioCodec {
    fn default() -> Self {
        Self::Aac { bitrate_kbps: 192 }
    }
}

/// Configuration for streaming mixed PCM directly into `ffmpeg` stdin without creating temp WAV files.
#[derive(Debug, Clone, PartialEq)]
pub struct FfmpegAudioExportOptions {
    /// Path to `ffmpeg` executable (defaults to `KINO_FFMPEG` env or `"ffmpeg"`).
    pub ffmpeg_bin: PathBuf,
    /// Audio encoder configuration.
    pub codec: ExportAudioCodec,
    /// Optional rendered video file to mux alongside the audio stream with `-c:v copy`.
    pub video_input: Option<PathBuf>,
    /// Destination audio or muxed video output file.
    pub output_path: PathBuf,
    /// Duration to stream in seconds.
    pub duration_seconds: f64,
    /// Block size in stereo frames per write (defaults to `4096`).
    pub block_frames: usize,
}

impl FfmpegAudioExportOptions {
    /// Creates export options for `output_path` with `codec` and `duration_seconds`.
    pub fn new(
        output_path: impl Into<PathBuf>,
        codec: ExportAudioCodec,
        duration_seconds: f64,
    ) -> Self {
        let ffmpeg_bin = std::env::var_os("KINO_FFMPEG")
            .or_else(|| std::env::var_os("OPEN_MOTION_FFMPEG"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("ffmpeg"));
        Self {
            ffmpeg_bin,
            codec,
            video_input: None,
            output_path: output_path.into(),
            duration_seconds,
            block_frames: 4096,
        }
    }

    /// Attaches a video file to mux (`-c:v copy`) alongside the streamed audio.
    pub fn with_video_input(mut self, video_path: impl Into<PathBuf>) -> Self {
        self.video_input = Some(video_path.into());
        self
    }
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

/// Builds the `ffmpeg` command-line arguments to read raw 48 kHz stereo `f32le` PCM from `pipe:0`
/// and encode or mux directly to `opts.output_path` with zero intermediate WAV files.
pub fn build_ffmpeg_pipe_args(opts: &FfmpegAudioExportOptions, sample_rate: u32) -> Vec<String> {
    let mut args = vec![
        "-hide_banner".to_string(),
        "-loglevel".to_string(),
        "error".to_string(),
        "-y".to_string(),
        "-f".to_string(),
        "f32le".to_string(),
        "-ar".to_string(),
        sample_rate.to_string(),
        "-ac".to_string(),
        OUTPUT_CHANNELS.to_string(),
        "-i".to_string(),
        "pipe:0".to_string(),
    ];

    if let Some(video) = &opts.video_input {
        args.push("-i".to_string());
        args.push(video.to_string_lossy().into_owned());
        args.push("-map".to_string());
        args.push("1:v:0".to_string());
        args.push("-map".to_string());
        args.push("0:a:0".to_string());
        args.push("-c:v".to_string());
        args.push("copy".to_string());
    } else {
        args.push("-map".to_string());
        args.push("0:a:0".to_string());
    }

    match opts.codec {
        ExportAudioCodec::Aac { bitrate_kbps } => {
            args.extend([
                "-c:a".to_string(),
                "aac".to_string(),
                "-b:a".to_string(),
                format!("{}k", bitrate_kbps.max(32)),
            ]);
            if opts.video_input.is_some()
                || opts
                    .output_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("m4a"))
            {
                args.extend(["-movflags".to_string(), "+faststart".to_string()]);
            }
        }
        ExportAudioCodec::Opus { bitrate_kbps } => {
            args.extend([
                "-c:a".to_string(),
                "libopus".to_string(),
                "-b:a".to_string(),
                format!("{}k", bitrate_kbps.max(24)),
            ]);
        }
        ExportAudioCodec::Flac => {
            args.extend(["-c:a".to_string(), "flac".to_string()]);
        }
        ExportAudioCodec::WavPcm16 => {
            args.extend([
                "-c:a".to_string(),
                "pcm_s16le".to_string(),
                "-f".to_string(),
                "wav".to_string(),
            ]);
        }
        ExportAudioCodec::WavFloat32 => {
            args.extend([
                "-c:a".to_string(),
                "pcm_f32le".to_string(),
                "-f".to_string(),
                "wav".to_string(),
            ]);
        }
    }

    args.push(opts.output_path.to_string_lossy().into_owned());
    args
}

/// Streams latency-compensated stereo `f32le` PCM frames from `mixer` into any `Write` sink.
pub fn stream_mixer_f32le<W: Write>(
    mixer: &mut AudioMixer,
    duration_seconds: f64,
    block_frames: usize,
    writer: &mut W,
) -> Result<ExportStats, AudioError> {
    let sr = mixer.sample_rate().max(1);
    let total_frames = (duration_seconds.max(0.0) * sr as f64).round() as usize;
    let block_size = block_frames.max(256);

    mixer.reset();
    let latency = mixer.latency_frames();
    let render_frames = total_frames + latency;

    let mut block = vec![0.0_f32; block_size * 2];
    let mut byte_buf = Vec::with_capacity(block_size * 8);

    let mut raw_pos = 0usize;
    let mut frames_written = 0usize;
    let mut bytes_written = 0usize;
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
                byte_buf.extend_from_slice(&l.to_le_bytes());
                byte_buf.extend_from_slice(&r.to_le_bytes());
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

/// Streams mixed 48 kHz stereo `f32le` PCM directly to `ffmpeg` stdin with zero temp WAV files.
pub fn stream_export_to_ffmpeg(
    mixer: &mut AudioMixer,
    opts: &FfmpegAudioExportOptions,
) -> Result<ExportStats, AudioError> {
    let args = build_ffmpeg_pipe_args(opts, mixer.sample_rate());
    let mut child = Command::new(&opts.ffmpeg_bin)
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            AudioError::Audio(format!(
                "failed to launch ffmpeg ({}): {e}",
                opts.ffmpeg_bin.display()
            ))
        })?;

    let stats = {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AudioError::Audio("ffmpeg stdin pipe unavailable".to_string()))?;
        let mut buffered = BufWriter::new(stdin);
        stream_mixer_f32le(
            mixer,
            opts.duration_seconds,
            opts.block_frames,
            &mut buffered,
        )?
    }; // Drop stdin to signal EOF to ffmpeg.

    let output = child.wait_with_output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AudioError::Audio(format!(
            "ffmpeg audio export failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }

    Ok(stats)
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
