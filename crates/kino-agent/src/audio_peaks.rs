//! Waveform peaks kept beside a media file with sound (`<file>.peaks`), as the original server
//! wrote them (`backend/audio-peaks.mjs`), so a file from either app reads the same:
//!   1. FFmpeg decodes the first audio track only (no picture) to 32-bit float stereo WAV at the
//!      file's own rate, one decode at a time, at low priority.
//!   2. Each peak is the loudest sample of either channel over 1/100 s; at 120,000 peaks pairs
//!      merge (and a peak covers twice the time). The peaks are scaled against the loudest.
//!   3. The file is `{data: {version, available, reason?, duration, secondsPerPeak, peaks},
//!      retryAt}`. A failed decode is tried again after a minute; a file without sound is kept
//!      as `no-audio` without decoding.
//!
//! A kept file counts while it is at least as new as the media file, so a file is decoded once.
//! The cut list, the timeline and the level checks read it.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kino_audio::{
    AUDIO_PEAK_VERSION, AUDIO_PEAKS_PER_SECOND, AudioPeaksEnvelope, AudioPeaksSidecar,
    MAX_AUDIO_PEAKS,
};

use crate::audio_measure::{keep, kept};

const SUFFIX: &str = ".peaks";
const CHANNELS: u16 = 2;
const TIMEOUT: Duration = Duration::from_secs(120);
/// A missing tool or failed decode can recover; immediate repeats still read the kept file.
const RETRY_MS: u64 = 60_000;
/// Metadata is stripped by the command; a header past this is malformed.
const MAX_HEADER: usize = 4096;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The peaks kept beside `file`, decoding its sound only when no current ones are kept. With
/// `has_audio` false (the media record says the file has no sound) `no-audio` is kept without
/// decoding. Blocking: call it off the UI thread.
pub(crate) fn keep_peaks(ffmpeg: &Path, file: &Path, has_audio: bool) -> AudioPeaksSidecar {
    if let Some(saved) = current(file) {
        return saved;
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(saved) = current(file) {
        return saved;
    }
    let data = match has_audio {
        true => extract(ffmpeg, file),
        false => AudioPeaksSidecar::unavailable("no-audio"),
    };
    let data = match data.is_valid() {
        true => data,
        false => AudioPeaksSidecar::unavailable("decode-failed"),
    };
    let retry_at = match data.available || data.reason.as_deref() == Some("no-audio") {
        true => 0,
        false => now_ms() + RETRY_MS,
    };
    let envelope = AudioPeaksEnvelope {
        data: data.clone(),
        retry_at,
    };
    if let Ok(value) = serde_json::to_value(&envelope) {
        keep(file, SUFFIX, &value);
    }
    data
}

/// The kept peaks when they are valid, at least as new as the file and not due for a retry.
fn current(file: &Path) -> Option<AudioPeaksSidecar> {
    let saved: AudioPeaksEnvelope = serde_json::from_value(kept(file, SUFFIX)?).ok()?;
    let due = saved.retry_at != 0 && saved.retry_at <= now_ms();
    (saved.data.is_valid() && !due).then_some(saved.data)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// The peaks of the file's first audio track, decoded by FFmpeg exactly as the original did.
fn extract(ffmpeg: &Path, file: &Path) -> AudioPeaksSidecar {
    let mut command = Command::new(ffmpeg);
    command
        // Rebase the container origin, not the audio track's first packet, to media time zero.
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-threads",
            "1",
        ])
        .args(["-copyts", "-start_at_zero", "-i"])
        .arg(file)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-sn",
            "-dn",
            "-ac",
            "2",
            "-map_metadata",
            "-1",
        ])
        // Fill gaps and trim negative encoder preroll while keeping the native bandwidth.
        .args(["-af", "aresample=async=1:first_pts=0:min_hard_comp=0.001"])
        .args(["-threads", "1", "-c:a", "pcm_f32le", "-f", "wav", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    lower_priority(&mut command);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return AudioPeaksSidecar::unavailable("missing-tool");
        }
        Err(_) => return AudioPeaksSidecar::unavailable("decode-failed"),
    };
    let (Some(mut stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return AudioPeaksSidecar::unavailable("decode-failed");
    };
    let said = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let child = Arc::new(Mutex::new(child));
    let (finished, waiting) = mpsc::channel::<()>();
    let watchdog = {
        let child = Arc::clone(&child);
        std::thread::spawn(move || {
            let late = waiting.recv_timeout(TIMEOUT) == Err(mpsc::RecvTimeoutError::Timeout);
            if late {
                let _ = child.lock().unwrap_or_else(PoisonError::into_inner).kill();
            }
            late
        })
    };
    let mut wav = WavPeaks::default();
    let mut chunk = vec![0u8; 64 * 1024];
    while let Ok(read) = stdout.read(&mut chunk) {
        if read == 0 {
            break;
        }
        wav.write(&chunk[..read]);
    }
    let _ = finished.send(());
    let timed_out = watchdog.join().unwrap_or(true);
    let status = child.lock().unwrap_or_else(PoisonError::into_inner).wait();
    let said = said.join().unwrap_or_default();
    match status {
        Ok(status) if status.success() && !timed_out => wav.finish(),
        _ if no_stream(&said) => AudioPeaksSidecar::unavailable("no-audio"),
        _ => AudioPeaksSidecar::unavailable("decode-failed"),
    }
}

fn no_stream(said: &str) -> bool {
    let said = said.to_ascii_lowercase();
    said.contains("matches no streams") || said.contains("does not contain any stream")
}

/// FFmpeg runs at low priority, so the preview and an export keep the fast cores.
pub(crate) fn lower_priority(command: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setpriority is async-signal-safe and changes only the new child process.
        unsafe {
            command.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS as _, 0, 10);
                Ok(())
            });
        }
    }
}

/// Streams 32-bit float stereo PCM into peaks without keeping the decoded sound
/// (`createPeakAccumulator`). At the cap, pairs of complete peaks merge.
struct PeakAccumulator {
    sample_rate: u32,
    max_peaks: usize,
    frames_per_peak: usize,
    peaks: Vec<f32>,
    tail: Vec<u8>,
    total_frames: u64,
    frames_in_peak: usize,
    peak: f32,
}

impl PeakAccumulator {
    fn new(sample_rate: u32, max_peaks: usize) -> Self {
        let per = (f64::from(sample_rate) / AUDIO_PEAKS_PER_SECOND as f64).round();
        Self {
            sample_rate,
            max_peaks,
            frames_per_peak: per.max(1.0) as usize,
            peaks: Vec::new(),
            tail: Vec::new(),
            total_frames: 0,
            frames_in_peak: 0,
            peak: 0.0,
        }
    }

    fn write(&mut self, bytes: &[u8]) {
        const FRAME: usize = CHANNELS as usize * 4;
        self.tail.extend_from_slice(bytes);
        let end = self.tail.len() - self.tail.len() % FRAME;
        let tail = std::mem::take(&mut self.tail);
        let (frames, _) = tail[..end].as_chunks::<FRAME>();
        for frame in frames {
            let (samples, _) = frame.as_chunks::<4>();
            for sample in samples {
                let sample = f32::from_le_bytes(*sample);
                if sample.is_finite() {
                    self.peak = self.peak.max(sample.abs());
                }
            }
            self.total_frames += 1;
            self.frames_in_peak += 1;
            if self.frames_in_peak == self.frames_per_peak {
                self.peaks.push(self.peak);
                self.frames_in_peak = 0;
                self.peak = 0.0;
                if self.peaks.len() >= self.max_peaks {
                    self.peaks = self
                        .peaks
                        .chunks(2)
                        .map(|pair| pair.iter().copied().fold(0.0, f32::max))
                        .collect();
                    self.frames_per_peak *= 2;
                }
            }
        }
        // Keep only the unfinished frame.
        self.tail = tail[end..].to_vec();
    }

    fn finish(mut self) -> AudioPeaksSidecar {
        if self.total_frames == 0 {
            return AudioPeaksSidecar::unavailable("no-audio");
        }
        if self.frames_in_peak > 0 {
            self.peaks.push(self.peak);
        }
        let largest = self.peaks.iter().copied().fold(0.0, f32::max);
        for peak in &mut self.peaks {
            *peak = if largest > 0.0 { *peak / largest } else { 0.0 };
        }
        let rate = f64::from(self.sample_rate);
        AudioPeaksSidecar {
            version: AUDIO_PEAK_VERSION,
            available: true,
            reason: None,
            duration: self.total_frames as f64 / rate,
            seconds_per_peak: self.frames_per_peak as f64 / rate,
            peaks: self.peaks,
        }
    }
}

/// Reads FFmpeg's float WAV header, so peaks use the source rate (`createWavPeakAccumulator`).
#[derive(Default)]
struct WavPeaks {
    header: Vec<u8>,
    peaks: Option<PeakAccumulator>,
    invalid: bool,
}

impl WavPeaks {
    fn write(&mut self, bytes: &[u8]) {
        if self.invalid {
            return;
        }
        if let Some(peaks) = &mut self.peaks {
            return peaks.write(bytes);
        }
        self.header.extend_from_slice(bytes);
        let buffer = &self.header;
        if buffer.len() < 12 {
            return;
        }
        if &buffer[0..4] != b"RIFF" || &buffer[8..12] != b"WAVE" {
            self.invalid = true;
            return;
        }
        let u16_at = |at: usize| u16::from_le_bytes([buffer[at], buffer[at + 1]]);
        let u32_at =
            |at: usize| u32::from_le_bytes(buffer[at..at + 4].try_into().unwrap_or([0; 4]));
        let mut rate = None;
        let mut offset = 12;
        while offset + 8 <= buffer.len() {
            let kind = &buffer[offset..offset + 4];
            let size = u32_at(offset + 4) as usize;
            let start = offset + 8;
            if kind == b"data" {
                let Some(rate) = rate else {
                    self.invalid = true;
                    return;
                };
                let mut peaks = PeakAccumulator::new(rate, MAX_AUDIO_PEAKS);
                peaks.write(&buffer[start..]);
                self.peaks = Some(peaks);
                self.header = Vec::new();
                return;
            }
            if start + size > MAX_HEADER {
                self.invalid = true;
                return;
            }
            if start + size > buffer.len() {
                break;
            }
            if kind == b"fmt " {
                let float = size >= 16
                    && matches!(u16_at(start), 3 | 0xfffe)
                    && u16_at(start + 2) == CHANNELS
                    && u32_at(start + 4) > 0
                    && u16_at(start + 14) == 32;
                if !float {
                    self.invalid = true;
                    return;
                }
                rate = Some(u32_at(start + 4));
            }
            offset = start + size + size % 2;
        }
    }

    fn finish(self) -> AudioPeaksSidecar {
        match self.peaks {
            Some(peaks) => peaks.finish(),
            None => AudioPeaksSidecar::unavailable("decode-failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(values: &[(f32, f32)]) -> Vec<u8> {
        values
            .iter()
            .flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat())
            .collect()
    }

    #[test]
    fn wav_bytes_in_any_split_become_scaled_peaks_that_merge_at_the_cap() {
        // A float stereo WAV header at 400 Hz (4 frames a peak), then 10 frames: the louder
        // channel counts, opposite phase cannot cancel.
        let mut wav = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        wav.extend(16u32.to_le_bytes());
        wav.extend(3u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(400u32.to_le_bytes());
        wav.extend((400u32 * 8).to_le_bytes());
        wav.extend(8u16.to_le_bytes());
        wav.extend(32u16.to_le_bytes());
        wav.extend(b"data\xff\xff\xff\xff");
        let sound = [
            (0.1, -0.2),
            (0.0, 0.0),
            (0.0, 0.0),
            (0.0, 0.0),
            (0.4, -0.4),
            (f32::NAN, 0.0),
            (0.0, 0.0),
            (0.0, 0.0),
            (0.0, 0.1),
            (0.0, 0.0),
        ];
        wav.extend(frames(&sound));
        let mut read = WavPeaks::default();
        for piece in wav.chunks(7) {
            read.write(piece);
        }
        let data = read.finish();
        assert_eq!((data.duration, data.seconds_per_peak), (0.025, 0.01));
        assert_eq!(data.peaks, vec![0.5, 1.0, 0.25]);
        assert!(data.is_valid());
        // At the cap, pairs merge and a peak covers twice the time.
        let mut capped = PeakAccumulator::new(400, 2);
        capped.write(&frames(&sound));
        let data = capped.finish();
        assert_eq!((data.seconds_per_peak, data.peaks), (0.02, vec![1.0, 0.25]));
        // Not a float WAV: nothing is drawn.
        let mut wrong = WavPeaks::default();
        wrong.write(b"RIFF\0\0\0\0AVI LIST");
        assert_eq!(wrong.finish().reason.as_deref(), Some("decode-failed"));
    }
}
