//! `kino-audio`: native in-process audio decoding, resampling, EBU R128 loudness & peak
//! analysis, real-time & offline multi-track DSP mixing, lock-free live playback clock,
//! and zero-temp-file streaming export.

use thiserror::Error;

pub mod analyze;
pub mod decode;
pub mod dsp;
pub mod export;
pub mod fx;
pub mod live;
pub mod music;

#[cfg(test)]
mod tests;

/// Standard internal mixing and export sample rate (48 kHz).
pub const OUTPUT_SAMPLE_RATE: u32 = 48_000;
/// Standard output channel count (stereo).
pub const OUTPUT_CHANNELS: usize = 2;
/// Default LRU decoded-clip memory budget (128 MiB).
pub const DEFAULT_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// Standard true-peak brickwall ceiling in dBTP (`-1.0 dBTP`).
pub const TRUE_PEAK_TARGET_DBTP: f64 = -1.0;
/// Lossy AAC export limiter ceiling in dBTP (`-1.6 dBTP`) to leave 0.6 dB inter-sample headroom
/// so encoded MP4/AAC stays at or below `-1.0 dBTP`.
pub const LOSSY_AAC_LIMITER_CEILING_DB: f64 = -1.6;
/// The master limiter's ceiling a render limits at: the true-peak ceiling (`-1.0`), which
/// [`dsp::MixerConfig`]'s default uses.
pub const LIMITER_CEILING_DB: f64 = TRUE_PEAK_TARGET_DBTP;
/// Platform loudness target for web / social video (`-14.0 LUFS`).
pub const LOUDNESS_WEB: f64 = -14.0;
/// Platform loudness target for podcast / speech (`-16.0 LUFS`).
pub const LOUDNESS_PODCAST: f64 = -16.0;
/// Platform loudness target for broadcast (`-23.0 LUFS`).
pub const LOUDNESS_BROADCAST: f64 = -23.0;

/// Unified error type for decoding, resampling, DSP, analysis, live playback, and export.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio error: {0}")]
    Audio(String),
}

// Primary crate re-exports.
pub use analyze::{
    AUDIO_LEVELS_VERSION, AUDIO_PEAK_VERSION, AUDIO_PEAKS_PER_SECOND, AudioBands,
    AudioPeaksEnvelope, AudioPeaksSidecar, BandHits, LEVELS_PER_SECOND, LoudnessGainPlan,
    LoudnessPoint, LoudnessReport, LoudnessTarget, MAX_AUDIO_PEAKS, analyze_loudness, band_edges,
    extract_audio_bands, extract_audio_bands_mono, extract_waveform_peaks,
    extract_waveform_peaks_default, hits_of, plan_loudness_gain,
};
pub use decode::{
    AudioProbeInfo, ClipCacheKey, ClipCacheStats, ClipSound, DecodedClipCache, StereoAudio,
    decode_bytes, decode_file, decode_media_sound, decode_media_sound_part, decode_source,
    probe_audio_file, probe_audio_source, resample_planar_stereo,
};
pub use dsp::{
    AudioMixer, BiquadCoeffs, BiquadMode, BusCompressor, BusCompressorConfig,
    CUT_MICRO_FADE_SECONDS, DRUM_DROPOUT_FADE_SECONDS, ExternalStemBuffers, LevelLine, MixerConfig,
    MixerTrack, SmoothedBiquad, StereoBiquad, TruePeakLimiter, VoiceCleanupChain,
    apply_true_peak_guard, db_to_linear, drum_dropout_envelope, equal_power_fade_in,
    equal_power_fade_out, hold_encoded_peaks, linear_to_db, pan_gains,
};
pub use export::{
    ExportAudioCodec, ExportStats, FfmpegAudioExportOptions, WavSampleFormat,
    build_ffmpeg_pipe_args, encode_wav_bytes, stream_export_to_ffmpeg, stream_mixer_f32le,
    stream_mixer_to_wav, write_wav_file, write_wav_to_writer,
};
pub use fx::{
    FdnReverb, ParametricEq4Processor, SaturationProcessor, SidechainDucker, StereoDelay,
    StereoWidthProcessor, TrackFxRack, TransientShaper, WsolaTimeStretch, time_stretch_wsola,
};
pub use live::{LiveAudioEngine, TransportSnapshot, TransportState};
