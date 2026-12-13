//! `kino-ml`: unified local ML inference for kino.
//!
//! Modules:
//! - [`onnx`]: dynamic `libonnxruntime` discovery and `ort 2.0` session manager capped at
//!   2 intra-op threads with thread spinning disabled and macOS arm64 CoreML EP fallback.
//! - [`voice`]: unified voice isolation (`Rnnoise` via pure-Rust `nnnoiseless 0.5.2`,
//!   `Dpdfnet` via `ort 2.0` with 30 s overlapping chunk crossfades, and `Apple` via
//!   `AppleVoiceIsolator` trait hook for `kino-platform`).
//! - [`embeddings`]: exact JS-compatible base64 float16 vector codec, CLAP (512-d) and
//!   SigLIP (768-d) preprocessing, and `ort 2.0` + `tokenizers 0.22` inference wrappers.
//! - [`catalogs`]: loader and cosine top-K vector search over all 6 bundled JSON catalogs.
//! - [`transcribe`]: async `Transcriber` trait and `WhisperCliTranscriber` wrapping
//!   `whisper-cli` with Metal acceleration, `--dtw`, silence chunking, onset snapping,
//!   loop marking, and name-hint prompting, returning `kino_audio_plan::speech`-compatible
//!   word-timed transcripts.

pub mod catalogs;
pub mod embeddings;
pub mod onnx;
pub mod transcribe;
pub mod voice;

use thiserror::Error;

/// Unified error type for local ML operations.
#[derive(Debug, Error)]
pub enum MlError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("image error: {0}")]
    Image(#[from] image::ImageError),

    #[error("runtime unavailable: {0}")]
    RuntimeUnavailable(String),

    #[error("model unavailable: {0}")]
    ModelUnavailable(String),

    #[error("tool unavailable: {0}")]
    ToolUnavailable(String),

    #[error("operation cancelled")]
    Cancelled,

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("ml error: {0}")]
    Ml(String),
}

pub use catalogs::{
    AssetCatalogs, FontFace, FontFamily, FontLicense, FoundryFontsCatalog, FoundryInfo,
    MoveBankCatalog, MoveEntry, MoveRef, MusicTrackEntry, ScoredMatch, SoundEffectEntry,
    SoundLibraryCatalog, SoundSource, VectorEntry, VectorIndex, MUSIC_LANES,
};
pub use embeddings::{
    centered_cosine, clap_log_mel_spectrogram, cosine_similarity, decode_vector, dot,
    encode_vector, f16_bits_to_f32, f32_to_f16_bits, l2_normalize, mean_vector,
    preprocess_siglip_image, preprocess_siglip_image_file, resample_linear, same_frames,
    shot_middles, song_windows, ClapEmbedder, ClapModelPaths, SiglipEmbedder, SiglipModelPaths,
    StoredEmbedding, CLAP_DIM, CLAP_MODEL, SIGLIP_DIM, SIGLIP_MODEL,
};
pub use onnx::{
    discover_onnx_dylib, onnx_dylib_candidates, OnnxRuntimeManager, OnnxSessionConfig,
    DEFAULT_INTRA_THREADS,
};
pub use transcribe::{
    better_readings, chunks, dtw_model_name, energy_frames, mark_loops, merge_passes, names_in,
    onsets, pcm16_wav_bytes, said_to_end, segments_from_whisper_json, silence_level, silences,
    snap_words, unsure_sentences, whisper_prompt, with_cuts, with_unclear, without_slips,
    words_from_whisper_json, ChunkConfig, RawWhisperWord, SnappedWord, SoundEnvelope, TimeSpan,
    TranscribeFuture, TranscribeRequest, Transcriber, TranscriptResult, TranscriptWord,
    WhisperCliConfig, WhisperCliTranscriber, WhisperSegment, COARSE_CHUNKS, FINE_CHUNKS,
    SPEECH_SAMPLE_RATE,
};
pub use voice::{
    default_dpdfnet_model_path, isolate_rnnoise, loudest_window, measure_lag, mix_stems,
    run_chunked_crossfade, AppleVoiceIsolator, ChunkCrossfadeConfig, DpdfnetIsolator,
    DpdfnetModelSpec, EngineAvailability, LagMeasurement, RnnoiseOutput, StemKind,
    VoiceIsolationEngine, VoiceIsolationOptions, VoiceIsolationResult, VoiceIsolator,
    DPDFNET_MODEL, RNNOISE_FRAME_SIZE, VOICE_SAMPLE_RATE,
};
