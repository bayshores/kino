//! Real-time lock-free audio transport, master playback clock, and optional `cpal` hardware
//! output stream (`LiveAudioEngine`).
//!
//! Hardware output is strictly opt-in via [`LiveAudioEngine::start_hardware_output`]. Creating
//! an engine with [`LiveAudioEngine::new`] or [`LiveAudioEngine::new_headless`] NEVER opens an
//! audio output device or emits sound, enabling deterministic silent unit tests and headless runs.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::AudioError;
use crate::dsp::AudioMixer;

/// Lock-free atomic transport state shared between the UI thread and the real-time audio callback.
#[derive(Debug)]
pub struct TransportState {
    playing: AtomicBool,
    muted: AtomicBool,
    loop_enabled: AtomicBool,
    sample_rate: AtomicU32,
    volume_bits: AtomicU32,
    sample_position: AtomicU64,
    duration_samples: AtomicU64,
    loop_start_sample: AtomicU64,
    loop_end_sample: AtomicU64,
    seek_generation: AtomicU64,
    callbacks_completed: AtomicU64,
    underruns: AtomicU64,
}

impl TransportState {
    fn new(sample_rate: u32, duration_seconds: f64) -> Self {
        let sr = sample_rate.max(1);
        let dur_samples = (duration_seconds.max(0.0) * sr as f64).round() as u64;
        Self {
            playing: AtomicBool::new(false),
            muted: AtomicBool::new(false),
            loop_enabled: AtomicBool::new(false),
            sample_rate: AtomicU32::new(sr),
            volume_bits: AtomicU32::new(1.0_f32.to_bits()),
            sample_position: AtomicU64::new(0),
            duration_samples: AtomicU64::new(dur_samples),
            loop_start_sample: AtomicU64::new(0),
            loop_end_sample: AtomicU64::new(dur_samples),
            seek_generation: AtomicU64::new(0),
            callbacks_completed: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
        }
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate.load(Ordering::Relaxed).max(1)
    }

    #[inline]
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Acquire)
    }

    #[inline]
    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Acquire)
    }

    #[inline]
    pub fn master_volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn current_sample(&self) -> u64 {
        self.sample_position.load(Ordering::Acquire)
    }

    /// Current master audio clock position in seconds.
    #[inline]
    pub fn current_time_seconds(&self) -> f64 {
        self.current_sample() as f64 / self.sample_rate() as f64
    }

    #[inline]
    pub fn duration_seconds(&self) -> f64 {
        self.duration_samples.load(Ordering::Acquire) as f64 / self.sample_rate() as f64
    }

    #[inline]
    pub fn callbacks_completed(&self) -> u64 {
        self.callbacks_completed.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }
}

/// Snapshot of transport telemetry for UI overlays and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransportSnapshot {
    pub playing: bool,
    pub muted: bool,
    pub master_volume: f32,
    pub current_time_seconds: f64,
    pub duration_seconds: f64,
    pub sample_rate: u32,
    pub hardware_active: bool,
    pub callbacks_completed: u64,
    pub underruns: u64,
}

const DECLICK_FRAMES: usize = 384; // 8ms at 48 kHz
const RAPID_SEEK_THRESHOLD_FRAMES: u64 = 3_360; // 70ms at 48 kHz
const SCRUB_HOLD_FRAMES: usize = 3_120; // 65ms hold after last rapid seek
const SCRUB_DUCK_STEP: f32 = 1.0 / 384.0; // smooth ramp down to 0.0 over 8ms
const SCRUB_RECOVER_STEP: f32 = 1.0 / 576.0; // smooth ramp up to 1.0 over 12ms

/// Per-sample de-click crossfade and rapid-scrub ducking state, kept separate from `mixer` so
/// the real-time callback can hold the mixer lock while smoothing output samples.
struct ScrubSmoother {
    last_out_l: f32,
    last_out_r: f32,
    declick_from_l: f32,
    declick_from_r: f32,
    declick_remaining: usize,
    declick_total: usize,
    frames_since_seek: u64,
    scrub_hold_remaining: usize,
    scrub_gain: f32,
}

impl ScrubSmoother {
    fn new() -> Self {
        Self {
            last_out_l: 0.0,
            last_out_r: 0.0,
            declick_from_l: 0.0,
            declick_from_r: 0.0,
            declick_remaining: 0,
            declick_total: DECLICK_FRAMES,
            frames_since_seek: 48_000,
            scrub_hold_remaining: 0,
            scrub_gain: 1.0,
        }
    }

    #[inline]
    fn clear_output(&mut self) {
        self.last_out_l = 0.0;
        self.last_out_r = 0.0;
        self.declick_remaining = 0;
    }

    #[inline]
    fn arm_declick(&mut self) {
        self.declick_from_l = self.last_out_l;
        self.declick_from_r = self.last_out_r;
        self.declick_remaining = self.declick_total;
    }

    #[inline]
    fn apply(&mut self, slice: &mut [f32], volume: f32) {
        let frames = slice.len() / 2;
        for i in 0..frames {
            let mut l = slice[i * 2] * volume;
            let mut r = slice[i * 2 + 1] * volume;

            if self.scrub_hold_remaining > 0 {
                self.scrub_hold_remaining -= 1;
                self.scrub_gain = (self.scrub_gain - SCRUB_DUCK_STEP).max(0.0);
            } else if self.scrub_gain < 1.0 {
                self.scrub_gain = (self.scrub_gain + SCRUB_RECOVER_STEP).min(1.0);
            }
            if self.scrub_gain < 1.0 {
                l *= self.scrub_gain;
                r *= self.scrub_gain;
            }

            if self.declick_remaining > 0 {
                let elapsed = self.declick_total.saturating_sub(self.declick_remaining);
                let progress = elapsed as f32 / self.declick_total.max(1) as f32;
                let fade_in = 0.5 * (1.0 - (std::f32::consts::PI * progress).cos());
                let fade_out = 1.0 - fade_in;
                l = self.declick_from_l * fade_out + l * fade_in;
                r = self.declick_from_r * fade_out + r * fade_in;
                self.declick_remaining -= 1;
            }

            slice[i * 2] = l;
            slice[i * 2 + 1] = r;
            self.last_out_l = l;
            self.last_out_r = r;
        }
    }
}

/// Shared audio callback state invoked by either `cpal` or headless tests.
struct AudioCallbackState {
    transport: Arc<TransportState>,
    mixer: Arc<Mutex<AudioMixer>>,
    last_seek_gen: u64,
    smoother: ScrubSmoother,
    scratch: Vec<f32>,
}

impl AudioCallbackState {
    fn new(transport: Arc<TransportState>, mixer: Arc<Mutex<AudioMixer>>) -> Self {
        Self {
            transport,
            mixer,
            last_seek_gen: 0,
            smoother: ScrubSmoother::new(),
            scratch: vec![0.0; 4096 * 2],
        }
    }

    /// Pulls `num_frames` stereo `f32` samples from the live mixer without blocking.
    ///
    /// - If paused, fills with silence and leaves the clock untouched.
    /// - If playing and muted, advances the clock accurately while outputting silence.
    /// - If the UI thread currently holds the mixer lock (e.g. during a live edit hot-swap),
    ///   increments `underruns` and outputs silence rather than blocking the audio thread.
    fn pull_stereo_f32(&mut self, out_lr: &mut [f32]) {
        let frames = out_lr.len() / 2;
        if frames == 0 {
            return;
        }
        out_lr.fill(0.0);
        self.transport
            .callbacks_completed
            .fetch_add(1, Ordering::Relaxed);

        if !self.transport.is_playing() {
            self.smoother.clear_output();
            return;
        }

        let muted = self.transport.is_muted();
        let volume = self.transport.master_volume().clamp(0.0, 2.0);
        let loop_enabled = self.transport.loop_enabled.load(Ordering::Acquire);
        let duration = self.transport.duration_samples.load(Ordering::Acquire);
        let loop_start = self.transport.loop_start_sample.load(Ordering::Acquire);
        let loop_end = self.transport.loop_end_sample.load(Ordering::Acquire);
        let seek_gen = self.transport.seek_generation.load(Ordering::Acquire);

        let mut pos = self.transport.sample_position.load(Ordering::Acquire);
        let mut cursor = 0usize;

        let mut mixer_guard = match self.mixer.try_lock() {
            Ok(g) => g,
            Err(_) => {
                self.transport.underruns.fetch_add(1, Ordering::Relaxed);
                self.smoother.clear_output();
                return;
            }
        };

        if seek_gen != self.last_seek_gen {
            mixer_guard.reset();
            self.last_seek_gen = seek_gen;
            if !muted && volume > 0.0 {
                self.smoother.arm_declick();
            } else {
                self.smoother.declick_remaining = 0;
            }
            if self.smoother.frames_since_seek < RAPID_SEEK_THRESHOLD_FRAMES {
                self.smoother.scrub_hold_remaining = SCRUB_HOLD_FRAMES;
            }
            self.smoother.frames_since_seek = 0;
        }

        while cursor < frames {
            let remaining = frames - cursor;

            if loop_enabled && loop_end > loop_start {
                if pos >= loop_end || pos < loop_start {
                    pos = loop_start;
                    mixer_guard.reset();
                    if !muted && volume > 0.0 {
                        self.smoother.arm_declick();
                    }
                }
                let until_wrap = (loop_end - pos) as usize;
                let chunk = remaining.min(until_wrap).max(1);
                if !muted && volume > 0.0 {
                    let slice = &mut out_lr[cursor * 2..(cursor + chunk) * 2];
                    mixer_guard.render_block(pos, chunk, slice);
                    self.smoother.apply(slice, volume);
                } else {
                    self.smoother.clear_output();
                }
                self.smoother.frames_since_seek =
                    self.smoother.frames_since_seek.saturating_add(chunk as u64);
                pos += chunk as u64;
                if pos >= loop_end {
                    pos = loop_start;
                    mixer_guard.reset();
                    if !muted && volume > 0.0 {
                        self.smoother.arm_declick();
                    }
                }
                cursor += chunk;
            } else {
                let chunk = if duration > 0 {
                    if pos >= duration {
                        self.transport.playing.store(false, Ordering::Release);
                        break;
                    }
                    remaining.min((duration - pos) as usize)
                } else {
                    remaining
                };

                if !muted && volume > 0.0 {
                    let slice = &mut out_lr[cursor * 2..(cursor + chunk) * 2];
                    mixer_guard.render_block(pos, chunk, slice);
                    self.smoother.apply(slice, volume);
                } else {
                    self.smoother.clear_output();
                }
                self.smoother.frames_since_seek =
                    self.smoother.frames_since_seek.saturating_add(chunk as u64);
                pos += chunk as u64;
                cursor += chunk;
                if duration > 0 && pos >= duration {
                    self.transport.playing.store(false, Ordering::Release);
                    break;
                }
            }
        }

        // Only commit our advanced sample position if the UI thread did not seek concurrently.
        if self.transport.seek_generation.load(Ordering::Acquire) == seek_gen {
            self.transport.sample_position.store(pos, Ordering::Release);
        }
    }

    /// Writes audio into a `cpal` output buffer of any channel count and sample format `T`.
    fn fill_device_buffer<T: SizedSample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        channels: usize,
    ) {
        let ch = channels.max(1);
        let frames = output.len() / ch;
        if frames == 0 {
            return;
        }
        let needed = frames * 2;
        if self.scratch.len() < needed {
            self.scratch.resize(needed, 0.0);
        }
        let mut stereo = std::mem::take(&mut self.scratch);
        self.pull_stereo_f32(&mut stereo[..needed]);

        for frame in 0..frames {
            let l = stereo[frame * 2];
            let r = stereo[frame * 2 + 1];
            let base = frame * ch;
            if ch == 1 {
                output[base] = T::from_sample(0.5 * (l + r));
            } else {
                output[base] = T::from_sample(l);
                output[base + 1] = T::from_sample(r);
                for extra in 2..ch {
                    output[base + extra] = T::from_sample(0.0_f32);
                }
            }
        }
        self.scratch = stereo;
    }
}

/// Real-time audio playback engine and master clock backed by [`AudioMixer`] and optional `cpal`.
///
/// Scrubbing is instantaneous with zero WAV pre-render cache: seeking atomically updates
/// `sample_position` and increments `seek_generation`, causing the next rendered block to
/// evaluate straight from the in-memory decoded clip cache.
pub struct LiveAudioEngine {
    transport: Arc<TransportState>,
    mixer: Arc<Mutex<AudioMixer>>,
    headless_state: AudioCallbackState,
    stream: Option<Stream>,
}

impl LiveAudioEngine {
    /// Creates a silent headless engine wrapping `mixer` without opening any hardware audio device.
    ///
    /// Safe to use in unit tests, CI, and background workers (`no-sound` compliant).
    pub fn new(mixer: AudioMixer) -> Self {
        let sr = mixer.sample_rate();
        let duration = mixer.total_duration_seconds();
        let transport = Arc::new(TransportState::new(sr, duration));
        let mixer_arc = Arc::new(Mutex::new(mixer));
        let headless_state =
            AudioCallbackState::new(Arc::clone(&transport), Arc::clone(&mixer_arc));
        Self {
            transport,
            mixer: mixer_arc,
            headless_state,
            stream: None,
        }
    }

    /// Explicit alias for [`LiveAudioEngine::new`] emphasizing zero hardware audio I/O.
    pub fn new_headless(mixer: AudioMixer) -> Self {
        Self::new(mixer)
    }

    /// Starts playback from the current clock position.
    pub fn play(&self) {
        self.transport.playing.store(true, Ordering::Release);
    }

    /// Pauses playback while preserving the current clock position.
    pub fn pause(&self) {
        self.transport.playing.store(false, Ordering::Release);
    }

    /// Stops playback and resets the clock to `0.0` seconds.
    pub fn stop(&self) {
        self.transport.playing.store(false, Ordering::Release);
        self.seek(0.0);
    }

    /// Instantly seeks the master clock to `seconds` (clamped to `>= 0.0`).
    pub fn seek(&self, seconds: f64) {
        let sr = self.transport.sample_rate() as f64;
        let sample = (seconds.max(0.0) * sr).round() as u64;
        self.transport
            .sample_position
            .store(sample, Ordering::Release);
        self.transport
            .seek_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Sets mute state (`true` = silent output while the master clock keeps advancing during playback).
    pub fn set_muted(&self, muted: bool) {
        self.transport.muted.store(muted, Ordering::Release);
    }

    /// True if playback is currently muted.
    pub fn is_muted(&self) -> bool {
        self.transport.is_muted()
    }

    /// True if playback is currently running.
    pub fn is_playing(&self) -> bool {
        self.transport.is_playing()
    }

    /// Sets live monitoring master volume (`0.0..=2.0`).
    pub fn set_master_volume(&self, volume: f32) {
        let clamped = if volume.is_finite() {
            volume.clamp(0.0, 2.0)
        } else {
            1.0
        };
        self.transport
            .volume_bits
            .store(clamped.to_bits(), Ordering::Release);
    }

    /// Configures total scene duration in seconds (`0.0` = unbounded).
    pub fn set_duration_seconds(&self, duration_seconds: f64) {
        let sr = self.transport.sample_rate() as f64;
        let samples = (duration_seconds.max(0.0) * sr).round() as u64;
        self.transport
            .duration_samples
            .store(samples, Ordering::Release);
    }

    /// Enables or disables seamless looping over `[start_s, end_s)`.
    pub fn set_loop_range(&self, range: Option<(f64, f64)>) {
        let sr = self.transport.sample_rate() as f64;
        match range {
            Some((start, end)) if end > start && start.is_finite() && end.is_finite() => {
                let s = (start.max(0.0) * sr).round() as u64;
                let e = (end.max(0.0) * sr).round() as u64;
                self.transport.loop_start_sample.store(s, Ordering::Release);
                self.transport.loop_end_sample.store(e, Ordering::Release);
                self.transport.loop_enabled.store(true, Ordering::Release);
            }
            _ => {
                self.transport.loop_enabled.store(false, Ordering::Release);
            }
        }
    }

    /// Current master audio clock position in seconds.
    pub fn current_time_seconds(&self) -> f64 {
        self.transport.current_time_seconds()
    }

    /// Current master audio clock position in samples.
    pub fn current_sample(&self) -> u64 {
        self.transport.current_sample()
    }

    /// Shared read-only handle to the atomic transport state (for UI clock reads from any thread).
    pub fn transport(&self) -> Arc<TransportState> {
        Arc::clone(&self.transport)
    }

    /// Returns a point-in-time telemetry snapshot.
    pub fn snapshot(&self) -> TransportSnapshot {
        TransportSnapshot {
            playing: self.is_playing(),
            muted: self.is_muted(),
            master_volume: self.transport.master_volume(),
            current_time_seconds: self.current_time_seconds(),
            duration_seconds: self.transport.duration_seconds(),
            sample_rate: self.transport.sample_rate(),
            hardware_active: self.stream.is_some(),
            callbacks_completed: self.transport.callbacks_completed(),
            underruns: self.transport.underruns(),
        }
    }

    /// Hot-swaps the underlying [`AudioMixer`] (e.g. after a live timeline edit) without
    /// tearing down the hardware audio stream or losing transport position.
    pub fn replace_mixer(&self, new_mixer: AudioMixer) {
        let sr = new_mixer.sample_rate();
        let dur = new_mixer.total_duration_seconds();
        if let Ok(mut guard) = self.mixer.lock() {
            *guard = new_mixer;
        }
        self.transport.sample_rate.store(sr, Ordering::Release);
        self.set_duration_seconds(dur);
        self.transport
            .seek_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Pulls the next interleaved stereo `f32` block in headless/test mode without touching
    /// hardware audio devices.
    pub fn pull_block(&mut self, out_lr: &mut [f32]) {
        self.headless_state.pull_stereo_f32(out_lr);
    }

    /// True if a `cpal` hardware output stream is currently open.
    pub fn is_hardware_active(&self) -> bool {
        self.stream.is_some()
    }

    /// Explicitly opens the system default `cpal` audio output device and starts streaming.
    ///
    /// Only call this from the interactive desktop application when audio playback is desired.
    /// Never call from headless tests.
    pub fn start_hardware_output(&mut self) -> Result<(), AudioError> {
        if self.stream.is_some() {
            return Ok(());
        }

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| AudioError::Audio("no default audio output device found".to_string()))?;

        let desired_sr = self.transport.sample_rate();
        let supported = device
            .supported_output_configs()
            .ok()
            .and_then(|mut ranges| {
                ranges.find_map(|range| {
                    if range.channels() >= 2
                        && range.min_sample_rate() <= desired_sr
                        && range.max_sample_rate() >= desired_sr
                    {
                        Some(range.with_sample_rate(desired_sr))
                    } else {
                        None
                    }
                })
            })
            .or_else(|| device.default_output_config().ok())
            .ok_or_else(|| {
                AudioError::Audio("could not query supported output stream configs".to_string())
            })?;

        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        let channels = config.channels as usize;

        let mut cb_state =
            AudioCallbackState::new(Arc::clone(&self.transport), Arc::clone(&self.mixer));

        let err_fn = |err: cpal::Error| {
            let _ = err;
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                config,
                move |data: &mut [f32], _| cb_state.fill_device_buffer(data, channels),
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                config,
                move |data: &mut [i16], _| cb_state.fill_device_buffer(data, channels),
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                config,
                move |data: &mut [u16], _| cb_state.fill_device_buffer(data, channels),
                err_fn,
                None,
            ),
            other => {
                return Err(AudioError::Audio(format!(
                    "unsupported hardware sample format: {other:?}"
                )));
            }
        }
        .map_err(|e| AudioError::Audio(format!("failed to build cpal output stream: {e}")))?;

        stream
            .play()
            .map_err(|e| AudioError::Audio(format!("failed to start cpal output stream: {e}")))?;

        self.stream = Some(stream);
        Ok(())
    }

    /// Closes the `cpal` hardware output stream if open.
    pub fn stop_hardware_output(&mut self) {
        self.stream = None;
    }
}
