//! Multi-format audio decoding (`symphonia`), high-quality resampling (`rubato`),
//! metadata probing, and a byte-bounded LRU cache for instant timeline scrubbing.

use std::collections::HashMap;
use std::fs::File;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use rubato::audioadapter_buffers::direct::SequentialSliceOfSlices;
use rubato::{
    Async, Fft, FixedAsync, FixedSync, Resampler, SincInterpolationParameters,
    SincInterpolationType, WindowFunction,
};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet;
use symphonia::core::units::{Time, TimeBase};

use crate::{AudioError, DEFAULT_CACHE_BYTES, OUTPUT_SAMPLE_RATE};

/// Decoded planar stereo `f32` audio buffer.
#[derive(Debug, Clone, PartialEq)]
pub struct StereoAudio {
    /// Left channel samples in `[-1.0, 1.0]` (may exceed unity for floating-point sources).
    pub left: Vec<f32>,
    /// Right channel samples. Always the same length as `left`.
    pub right: Vec<f32>,
    /// Sample rate of `left` and `right` in Hz (typically 48,000 Hz after resampling).
    pub sample_rate: u32,
    /// Original sample rate of the encoded source stream before resampling.
    pub source_sample_rate: u32,
    /// Original channel count of the encoded source stream before stereo conversion.
    pub source_channels: usize,
}

impl StereoAudio {
    /// Creates a new `StereoAudio` buffer, trimming or zero-padding `right` if lengths differ.
    pub fn new(
        left: Vec<f32>,
        mut right: Vec<f32>,
        sample_rate: u32,
        source_sample_rate: u32,
        source_channels: usize,
    ) -> Self {
        right.resize(left.len(), 0.0);
        Self {
            left,
            right,
            sample_rate,
            source_sample_rate,
            source_channels,
        }
    }

    /// Creates a silent stereo buffer of `frames` frames at `sample_rate`.
    pub fn silence(frames: usize, sample_rate: u32) -> Self {
        Self {
            left: vec![0.0; frames],
            right: vec![0.0; frames],
            sample_rate,
            source_sample_rate: sample_rate,
            source_channels: 2,
        }
    }

    /// Number of stereo frames in the buffer.
    #[inline]
    pub fn len(&self) -> usize {
        self.left.len()
    }

    /// True if there are zero audio frames.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.left.is_empty()
    }

    /// Duration in seconds.
    #[inline]
    pub fn duration_seconds(&self) -> f64 {
        if self.sample_rate == 0 {
            0.0
        } else {
            self.left.len() as f64 / self.sample_rate as f64
        }
    }

    /// Approximate heap memory usage in bytes (planar `f32` L + R).
    #[inline]
    pub fn byte_size(&self) -> usize {
        (self.left.len() + self.right.len()) * std::mem::size_of::<f32>()
    }

    /// Converts planar stereo samples to interleaved `[L0, R0, L1, R1, ...]`.
    pub fn to_interleaved(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.left.len() * 2);
        for (&l, &r) in self.left.iter().zip(self.right.iter()) {
            out.push(l);
            out.push(r);
        }
        out
    }

    /// Downmixes stereo to mono by averaging left and right channels.
    pub fn to_mono(&self) -> Vec<f32> {
        self.left
            .iter()
            .zip(self.right.iter())
            .map(|(&l, &r)| 0.5 * (l + r))
            .collect()
    }

    /// Samples the stereo buffer at fractional frame position `frame_pos` using cubic Hermite
    /// interpolation. Returns `(0.0, 0.0)` outside `[0, len)`.
    #[inline]
    pub fn sample_cubic(&self, frame_pos: f64) -> (f32, f32) {
        let len = self.left.len();
        if len == 0 || !frame_pos.is_finite() || frame_pos < 0.0 || frame_pos >= len as f64 {
            return (0.0, 0.0);
        }
        let idx = frame_pos.floor() as usize;
        let frac = (frame_pos - idx as f64) as f32;
        if frac == 0.0 {
            return (self.left[idx], self.right[idx]);
        }
        let i0 = idx.saturating_sub(1);
        let i1 = idx;
        let i2 = (idx + 1).min(len - 1);
        let i3 = (idx + 2).min(len - 1);
        let l = hermite4(
            self.left[i0],
            self.left[i1],
            self.left[i2],
            self.left[i3],
            frac,
        );
        let r = hermite4(
            self.right[i0],
            self.right[i1],
            self.right[i2],
            self.right[i3],
            frac,
        );
        (l, r)
    }
}

#[inline]
fn hermite4(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

/// Metadata extracted from an audio or video container's first audio stream without decoding all packets.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioProbeInfo {
    pub sample_rate: u32,
    pub channels: usize,
    pub duration_seconds: Option<f64>,
    pub format_name: String,
}

/// Probes an audio file's header metadata using `symphonia` without decoding all frames.
pub fn probe_audio_file(path: &Path) -> Result<AudioProbeInfo, AudioError> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    probe_audio_source(Box::new(file), ext)
}

/// Probes an in-memory or file `MediaSource` for audio stream metadata.
pub fn probe_audio_source(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
) -> Result<AudioProbeInfo, AudioError> {
    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }
    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Audio(format!("probe failed: {e}")))?;

    let format_name = format.format_info().short_name.to_string();
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| AudioError::Audio("no audio track found".to_string()))?;

    let params = match &track.codec_params {
        Some(CodecParameters::Audio(p)) => p,
        _ => {
            return Err(AudioError::Audio(
                "audio track missing codec parameters".to_string(),
            ));
        }
    };

    let sample_rate = params.sample_rate.unwrap_or(OUTPUT_SAMPLE_RATE);
    let channels = params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(2)
        .max(1);

    let duration_seconds = track.time_base.and_then(|tb| {
        track.duration.map(|dur| {
            let t = tb.calc_duration_saturating(dur);
            t.as_secs_f64()
        })
    });

    Ok(AudioProbeInfo {
        sample_rate,
        channels,
        duration_seconds,
        format_name,
    })
}

/// Decodes an audio file from disk into planar stereo `f32` at `target_sample_rate`
/// (defaults to 48,000 Hz when `Some(OUTPUT_SAMPLE_RATE)` is passed, or keeps source rate on `None`).
pub fn decode_file(
    path: &Path,
    target_sample_rate: Option<u32>,
) -> Result<StereoAudio, AudioError> {
    let file = File::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    decode_source(Box::new(file), ext, target_sample_rate)
}

/// The sound of any video or audio file, or `None` when the file has none.
///
/// FFmpeg reads what the built-in decoder cannot (Opus in WebM, for example).
pub fn decode_media_sound(
    path: &Path,
    sample_rate: u32,
) -> Result<Option<StereoAudio>, AudioError> {
    if let Ok(sound) = decode_file(path, Some(sample_rate))
        && !sound.left.is_empty()
    {
        return Ok(Some(sound));
    }
    ffmpeg_sound(path, sample_rate, None)
}

/// Seconds decoded before a part and dropped, so the codec has settled where the part starts.
const PART_LEAD_SECONDS: f64 = 0.5;

/// The sound of a file from `from` to `to` seconds only, or `None` when the file has none. Its
/// first sample is the file's sample at `from`, the same one a whole decode gives.
pub fn decode_media_sound_part(
    path: &Path,
    sample_rate: u32,
    (from, to): (f64, f64),
) -> Result<Option<StereoAudio>, AudioError> {
    let from = from.max(0.0);
    let frames = ((to - from).max(0.0) * f64::from(sample_rate)).round() as usize;
    let lead = PART_LEAD_SECONDS.min(from);
    let ext = path.extension().and_then(|e| e.to_str());
    let read = File::open(path).map_err(AudioError::from).and_then(|file| {
        decode_span(
            Box::new(file),
            ext,
            Some(sample_rate),
            Some((from - lead, to + PART_LEAD_SECONDS)),
        )
    });
    let mut sound = match read {
        Ok(sound) if !sound.left.is_empty() => sound,
        _ => match ffmpeg_sound(path, sample_rate, Some((from - lead, to - from + lead)))? {
            Some(sound) => sound,
            None => return Ok(None),
        },
    };
    let skip = ((lead * f64::from(sample_rate)).round() as usize).min(sound.left.len());
    for side in [&mut sound.left, &mut sound.right] {
        side.drain(..skip);
        side.truncate(frames);
    }
    Ok(Some(sound))
}

/// A file's sound read by FFmpeg: all of it, or `(from, seconds)`.
fn ffmpeg_sound(
    path: &Path,
    sample_rate: u32,
    part: Option<(f64, f64)>,
) -> Result<Option<StereoAudio>, AudioError> {
    let mut command = Command::new(kino_schema::tools::media_tool("ffmpeg"));
    command.args(["-nostdin", "-v", "error"]);
    if let Some((from, seconds)) = part {
        command.args(["-ss", &format!("{from:.6}"), "-t", &format!("{seconds:.6}")]);
    }
    let output = command
        .arg("-i")
        .arg(path)
        .args(["-map", "0:a:0", "-f", "f32le", "-ac", "2", "-ar"])
        .arg(sample_rate.to_string())
        .arg("-")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        if said.contains("matches no streams") {
            return Ok(None);
        }
        let last = said.lines().last().unwrap_or("FFmpeg failed").to_string();
        return Err(AudioError::Audio(last));
    }
    let (pairs, _) = output.stdout.as_chunks::<8>();
    let channel = |at: usize| -> Vec<f32> {
        pairs
            .iter()
            .map(|p| f32::from_le_bytes([p[at], p[at + 1], p[at + 2], p[at + 3]]))
            .collect()
    };
    Ok(Some(StereoAudio {
        left: channel(0),
        right: channel(4),
        sample_rate,
        source_sample_rate: sample_rate,
        source_channels: 2,
    }))
}

/// Decodes an in-memory encoded audio byte buffer (WAV, MP3, FLAC, OGG, MP4/M4A, AAC, MKV)
/// into planar stereo `f32`.
pub fn decode_bytes(
    bytes: Vec<u8>,
    extension_hint: Option<&str>,
    target_sample_rate: Option<u32>,
) -> Result<StereoAudio, AudioError> {
    decode_source(
        Box::new(Cursor::new(bytes)),
        extension_hint,
        target_sample_rate,
    )
}

/// Decodes any `symphonia` `MediaSource` into planar stereo `f32`, optionally resampling to
/// `target_sample_rate` with `rubato`.
pub fn decode_source(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
    target_sample_rate: Option<u32>,
) -> Result<StereoAudio, AudioError> {
    decode_span(source, extension_hint, target_sample_rate, None)
}

/// The second of a packet's first sample that is kept: the encoder's delay is trimmed off.
fn heard_from(packet: &Packet, time_base: TimeBase) -> f64 {
    let at = time_base.calc_time_saturating(packet.pts).as_secs_f64();
    let trimmed = time_base.calc_duration_saturating(packet.trim_start);
    at + trimmed.as_secs_f64()
}

/// [`decode_source`], or only its `(from, to)` seconds: silence stands in when the file starts
/// after `from`.
fn decode_span(
    source: Box<dyn MediaSource>,
    extension_hint: Option<&str>,
    target_sample_rate: Option<u32>,
    span: Option<(f64, f64)>,
) -> Result<StereoAudio, AudioError> {
    let mut hint = Hint::new();
    if let Some(ext) = extension_hint {
        hint.with_extension(ext);
    }

    let mss = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| AudioError::Audio(format!("failed to probe audio container: {e}")))?;

    let (track_id, time_base, audio_params) = {
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| AudioError::Audio("media contains no audio track".to_string()))?;
        let params = match &track.codec_params {
            Some(CodecParameters::Audio(p)) => p.clone(),
            _ => {
                return Err(AudioError::Audio(
                    "selected track has no audio codec parameters".to_string(),
                ));
            }
        };
        (track.id, track.time_base, params)
    };
    // A whole decode starts at the file's first packet, so a part counts its seconds from there.
    let mut first_seconds = 0.0;
    if let Some((from, _)) = span {
        let time_base =
            time_base.ok_or_else(|| AudioError::Audio("the sound has no clock".to_string()))?;
        while let Ok(Some(packet)) = format.next_packet() {
            if packet.track_id == track_id {
                first_seconds = heard_from(&packet, time_base);
                break;
            }
        }
        let wanted = first_seconds + (from - PART_LEAD_SECONDS).max(0.0);
        let time = Time::try_from_secs_f64(wanted.max(0.0))
            .ok_or_else(|| AudioError::Audio(format!("no second {wanted} in a sound")))?;
        format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time,
                    track_id: Some(track_id),
                },
            )
            .map_err(|e| AudioError::Audio(format!("could not seek the sound: {e}")))?;
    }

    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&audio_params, &AudioDecoderOptions::default())
        .map_err(|e| AudioError::Audio(format!("failed to create audio decoder: {e}")))?;

    let mut source_rate = audio_params.sample_rate.unwrap_or(OUTPUT_SAMPLE_RATE);
    let mut source_channels = audio_params
        .channels
        .as_ref()
        .map(|c| c.count())
        .unwrap_or(0);

    let mut left: Vec<f32> = Vec::new();
    let mut right: Vec<f32> = Vec::new();
    let mut planar_scratch: Vec<Vec<f32>> = Vec::new();
    // Where the first decoded packet of a part starts, in seconds.
    let mut part_starts: Option<f64> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(e) => {
                return Err(AudioError::Audio(format!(
                    "error reading audio packet: {e}"
                )));
            }
        };

        if packet.track_id != track_id {
            continue;
        }
        let at = span
            .zip(time_base)
            .map(|((_, to), time_base)| (heard_from(&packet, time_base) - first_seconds, to));
        if at.is_some_and(|(at, to)| at >= to) {
            break;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(_)) => continue,
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => {
                return Err(AudioError::Audio(format!("audio decode failed: {e}")));
            }
        };

        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }

        let spec = decoded.spec();
        if spec.rate() > 0 {
            source_rate = spec.rate();
        }
        let num_planes = decoded.num_planes();
        if source_channels == 0 {
            source_channels = num_planes;
        }

        if part_starts.is_none() {
            part_starts = at.map(|(at, _)| at);
        }
        decoded.copy_to_vecs_planar::<f32>(&mut planar_scratch);
        append_planes_as_stereo(&planar_scratch, frames, &mut left, &mut right);
    }

    if source_channels == 0 {
        source_channels = 2;
    }

    if let (Some((from, _)), Some(starts)) = (span, part_starts) {
        let shift = ((from - starts) * f64::from(source_rate)).round();
        for side in [&mut left, &mut right] {
            if shift >= 0.0 {
                side.drain(..(shift as usize).min(side.len()));
            } else {
                side.splice(0..0, std::iter::repeat_n(0.0, -shift as usize));
            }
        }
    }

    let final_rate = target_sample_rate.unwrap_or(source_rate);
    if !left.is_empty() && final_rate != source_rate && source_rate > 0 && final_rate > 0 {
        let (res_l, res_r) = resample_planar_stereo(&left, &right, source_rate, final_rate)?;
        Ok(StereoAudio::new(
            res_l,
            res_r,
            final_rate,
            source_rate,
            source_channels,
        ))
    } else {
        Ok(StereoAudio::new(
            left,
            right,
            source_rate,
            source_rate,
            source_channels,
        ))
    }
}

/// Mixes 1, 2, or N planar channels into stereo `(left, right)` buffers.
fn append_planes_as_stereo(
    planes: &[Vec<f32>],
    frames: usize,
    left: &mut Vec<f32>,
    right: &mut Vec<f32>,
) {
    match planes.len() {
        0 => {}
        1 => {
            let mono = &planes[0][..frames];
            left.extend_from_slice(mono);
            right.extend_from_slice(mono);
        }
        2 => {
            left.extend_from_slice(&planes[0][..frames]);
            right.extend_from_slice(&planes[1][..frames]);
        }
        n => {
            // Standard ITU-R / SMPTE downmix: L + 0.707*C + 0.707*Ls, R + 0.707*C + 0.707*Rs.
            // Skip channel 3 (LFE) for 5.1+ layouts.
            const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;
            left.reserve(frames);
            right.reserve(frames);
            for i in 0..frames {
                let mut l = planes[0][i];
                let mut r = planes[1][i];
                if n >= 3 {
                    let c = planes[2][i] * INV_SQRT2;
                    l += c;
                    r += c;
                }
                if n >= 6 {
                    l += planes[4][i] * INV_SQRT2;
                    r += planes[5][i] * INV_SQRT2;
                } else if n == 4 {
                    l += planes[2][i] * INV_SQRT2;
                    r += planes[3][i] * INV_SQRT2;
                }
                left.push(l);
                right.push(r);
            }
        }
    }
}

/// Resamples planar stereo `f32` audio from `from_rate` Hz to `to_rate` Hz using `rubato`.
///
/// Uses `rubato::Fft` for standard integer-ratio sample rates (such as 44.1 kHz, 22.05 kHz,
/// 48 kHz, 96 kHz) and falls back to `rubato::Async` sinc interpolation if the FFT block size
/// is impractical for an unusual rate pair.
pub fn resample_planar_stereo(
    left: &[f32],
    right: &[f32],
    from_rate: u32,
    to_rate: u32,
) -> Result<(Vec<f32>, Vec<f32>), AudioError> {
    if from_rate == 0 || to_rate == 0 {
        return Err(AudioError::Audio(format!(
            "invalid resample rate: {from_rate} -> {to_rate}"
        )));
    }
    let frames = left.len().min(right.len());
    if frames == 0 {
        return Ok((Vec::new(), Vec::new()));
    }
    if from_rate == to_rate {
        return Ok((left[..frames].to_vec(), right[..frames].to_vec()));
    }

    let planes: [&[f32]; 2] = [&left[..frames], &right[..frames]];
    let adapter = SequentialSliceOfSlices::new(&planes, 2, frames)
        .map_err(|e| AudioError::Audio(format!("resampler input adapter error: {e}")))?;

    // Check if the rational step ratio is compact enough for the fast synchronous FFT resampler.
    let g = gcd_u32(from_rate, to_rate);
    let min_fft_in = (from_rate / g) as usize;
    let min_fft_out = (to_rate / g) as usize;

    let interleaved = if min_fft_in <= 2048 && min_fft_out <= 2048 {
        let mut resampler = Fft::<f32>::new(
            from_rate as usize,
            to_rate as usize,
            1024,
            2,
            FixedSync::Input,
        )
        .map_err(|e| AudioError::Audio(format!("failed to construct FFT resampler: {e}")))?;

        resampler
            .process_all(&adapter, frames, None)
            .map_err(|e| AudioError::Audio(format!("FFT resampling failed: {e}")))?
    } else {
        let params = SincInterpolationParameters {
            sinc_len: 128,
            f_cutoff: Some(0.95),
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let ratio = to_rate as f64 / from_rate as f64;
        let mut resampler =
            Async::<f32>::new_sinc(ratio, 1.05, &params, 1024, 2, FixedAsync::Input).map_err(
                |e| AudioError::Audio(format!("failed to construct sinc resampler: {e}")),
            )?;

        resampler
            .process_all(&adapter, frames, None)
            .map_err(|e| AudioError::Audio(format!("sinc resampling failed: {e}")))?
    };

    let data = interleaved.take_data();
    let out_frames = data.len() / 2;
    let mut out_l = Vec::with_capacity(out_frames);
    let mut out_r = Vec::with_capacity(out_frames);
    for pair in data.as_chunks::<2>().0 {
        out_l.push(pair[0]);
        out_r.push(pair[1]);
    }

    Ok((out_l, out_r))
}

fn gcd_u32(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.max(1)
}

/// The length of a file symphonia cannot read.
fn ffprobe_seconds(path: &Path) -> Option<f64> {
    let output = Command::new(kino_schema::tools::media_tool("ffprobe"))
        .args(["-v", "error", "-show_entries", "format=duration"])
        .args(["-of", "default=nw=1:nk=1"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout).trim().parse().ok()
}

/// Cache key identifying a media file revision by `(path, size, mtime)`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClipCacheKey {
    pub path: PathBuf,
    pub size: u64,
    pub mtime_nanos: u128,
}

impl ClipCacheKey {
    /// Builds a cache key from the file's current filesystem metadata.
    pub fn from_path(path: &Path) -> Result<Self, AudioError> {
        let meta = std::fs::metadata(path)?;
        let mtime_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Ok(Self {
            path: path.to_path_buf(),
            size: meta.len(),
            mtime_nanos,
        })
    }
}

/// Runtime telemetry for [`DecodedClipCache`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipCacheStats {
    pub entries: usize,
    pub current_bytes: usize,
    pub max_bytes: usize,
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
}

/// A file's sound, or the seconds of it a scene plays.
#[derive(Debug, Clone)]
pub struct ClipSound {
    pub audio: Arc<StereoAudio>,
    /// The file second `audio` starts at.
    pub from: f64,
    /// The whole file's length in seconds.
    pub file_seconds: f64,
}

impl ClipSound {
    /// `audio` as the whole of its file.
    pub fn whole(audio: Arc<StereoAudio>) -> Self {
        let file_seconds = audio.duration_seconds();
        Self {
            audio,
            from: 0.0,
            file_seconds,
        }
    }
}

/// Parts start and end on this grid (s), so layers near each other in a film share one.
const PART_GRID_SECONDS: f64 = 5.0;
/// File lengths a cache remembers; past it they are read again.
const LENGTHS_KEPT: usize = 256;

/// The grid steps a kept part covers; `WHOLE` is the whole file.
type Part = (u32, u32);
const WHOLE: Part = (0, u32::MAX);

struct CacheEntry {
    audio: Arc<StereoAudio>,
    bytes: usize,
    last_used: u64,
}

struct CacheInner {
    map: HashMap<(ClipCacheKey, Part), CacheEntry>,
    lengths: HashMap<ClipCacheKey, Option<f64>>,
    current_bytes: usize,
    max_bytes: usize,
    clock: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl CacheInner {
    fn touch(&mut self, key: &(ClipCacheKey, Part)) -> Option<Arc<StereoAudio>> {
        if let Some(entry) = self.map.get_mut(key) {
            self.clock = self.clock.wrapping_add(1);
            entry.last_used = self.clock;
            self.hits += 1;
            Some(Arc::clone(&entry.audio))
        } else {
            self.misses += 1;
            None
        }
    }

    fn insert(&mut self, key: (ClipCacheKey, Part), audio: Arc<StereoAudio>) {
        let bytes = audio.byte_size();
        if bytes > self.max_bytes {
            // Do not evict the entire cache for a single clip larger than the cache budget.
            return;
        }
        if let Some(prev) = self.map.remove(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(prev.bytes);
        }
        while self.current_bytes + bytes > self.max_bytes && !self.map.is_empty() {
            if let Some(lru_key) = self
                .map
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(k, _)| k.clone())
            {
                if let Some(removed) = self.map.remove(&lru_key) {
                    self.current_bytes = self.current_bytes.saturating_sub(removed.bytes);
                    self.evictions += 1;
                }
            } else {
                break;
            }
        }
        self.clock = self.clock.wrapping_add(1);
        self.current_bytes += bytes;
        self.map.insert(
            key,
            CacheEntry {
                audio,
                bytes,
                last_used: self.clock,
            },
        );
    }
}

/// Thread-safe byte-bounded LRU cache of decoded 48 kHz stereo clips keyed by `(path, size, mtime)`.
pub struct DecodedClipCache {
    inner: Mutex<CacheInner>,
    target_sample_rate: u32,
}

impl DecodedClipCache {
    /// Creates a new cache with an explicit byte budget (e.g. `128 * 1024 * 1024`) and target sample rate.
    pub fn new(max_bytes: usize, target_sample_rate: u32) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                map: HashMap::new(),
                lengths: HashMap::new(),
                current_bytes: 0,
                max_bytes,
                clock: 0,
                hits: 0,
                misses: 0,
                evictions: 0,
            }),
            target_sample_rate,
        }
    }

    /// Creates a cache with the default 128 MB budget at 48 kHz.
    pub fn default_budget() -> Self {
        Self::new(DEFAULT_CACHE_BYTES, OUTPUT_SAMPLE_RATE)
    }

    /// Target sample rate for decoded clips in this cache.
    pub fn target_sample_rate(&self) -> u32 {
        self.target_sample_rate
    }

    /// The sound of `path`, decoded once and kept. A file without sound gives an empty clip.
    pub fn get_or_decode(&self, path: &Path) -> Result<Arc<StereoAudio>, AudioError> {
        self.part_or_decode((ClipCacheKey::from_path(path)?, WHOLE))
    }

    /// How long a file's sound is, from its header; `None` when no reader says.
    pub fn file_seconds(&self, path: &Path) -> Result<Option<f64>, AudioError> {
        let key = ClipCacheKey::from_path(path)?;
        let kept = |inner: &Mutex<CacheInner>| {
            let guard = inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.lengths.get(&key).copied()
        };
        if let Some(known) = kept(&self.inner) {
            return Ok(known);
        }
        let seconds = probe_audio_file(path)
            .ok()
            .and_then(|info| info.duration_seconds)
            .or_else(|| ffprobe_seconds(path))
            .filter(|s| s.is_finite() && *s > 0.0);
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.lengths.len() >= LENGTHS_KEPT {
            guard.lengths.clear();
        }
        guard.lengths.insert(key, seconds);
        Ok(seconds)
    }

    /// The sound of a file `file_seconds` long from `from` to `to` seconds (a little more on both
    /// sides), decoded once and kept; the whole file when that is most of it.
    pub fn get_or_decode_part(
        &self,
        path: &Path,
        file_seconds: f64,
        (from, to): (f64, f64),
    ) -> Result<ClipSound, AudioError> {
        let first = ((from - PART_LEAD_SECONDS).max(0.0) / PART_GRID_SECONDS).floor();
        let last = ((to + PART_LEAD_SECONDS) / PART_GRID_SECONDS).ceil();
        if (last - first) * PART_GRID_SECONDS > file_seconds * 0.6 {
            return self.get_or_decode(path).map(ClipSound::whole);
        }
        let key = (ClipCacheKey::from_path(path)?, (first as u32, last as u32));
        Ok(ClipSound {
            audio: self.part_or_decode(key)?,
            from: first * PART_GRID_SECONDS,
            file_seconds,
        })
    }

    fn part_or_decode(&self, key: (ClipCacheKey, Part)) -> Result<Arc<StereoAudio>, AudioError> {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.touch(&key) {
                return Ok(hit);
            }
        }

        let (path, rate) = (&key.0.path, self.target_sample_rate);
        let sound = if key.1 == WHOLE {
            decode_media_sound(path, rate)?
        } else {
            let second = |step: u32| f64::from(step) * PART_GRID_SECONDS;
            decode_media_sound_part(path, rate, (second(key.1.0), second(key.1.1)))?
        };
        let decoded = Arc::new(sound.unwrap_or_else(|| StereoAudio {
            left: Vec::new(),
            right: Vec::new(),
            sample_rate: self.target_sample_rate,
            source_sample_rate: self.target_sample_rate,
            source_channels: 0,
        }));
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(key, Arc::clone(&decoded));
        }
        Ok(decoded)
    }

    /// Looks up a previously cached entry by key without touching the filesystem.
    pub fn get_by_key(&self, key: &ClipCacheKey) -> Option<Arc<StereoAudio>> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.touch(&(key.clone(), WHOLE))
    }

    /// Inserts a pre-decoded clip directly into the cache under `key`.
    pub fn insert(&self, key: ClipCacheKey, audio: Arc<StereoAudio>) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert((key, WHOLE), audio);
    }

    /// Drops all cached clips and resets byte usage.
    pub fn clear(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.map.clear();
        guard.current_bytes = 0;
    }

    /// Returns current cache occupancy and hit/miss/eviction counters.
    pub fn stats(&self) -> ClipCacheStats {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        ClipCacheStats {
            entries: guard.map.len(),
            current_bytes: guard.current_bytes,
            max_bytes: guard.max_bytes,
            hits: guard.hits,
            misses: guard.misses,
            evictions: guard.evictions,
        }
    }
}

impl Default for DecodedClipCache {
    fn default() -> Self {
        Self::default_budget()
    }
}
