//! `kino-ml`: local ML inference via ONNX Runtime (`ort` dynamic loading with CoreML EP),
//! RNNoise speech denoising (`nnnoiseless`), HuggingFace tokenization (`tokenizers`), and
//! speech transcription behind a backend-agnostic `Transcriber` trait.
//!
//! Speech transcription defaults to wrapping the local `whisper-cli` binary (Homebrew
//! `whisper.cpp` with native Apple Silicon Metal acceleration) behind `Transcriber` rather
//! than compiling `whisper-rs-sys` via CMake on every clean Rust build, keeping builds fast
//! and immune to CMake 4.x `cmake_minimum_required` incompatibilities.

use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MlError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ml error: {0}")]
    Ml(String),
}

/// Request parameters for speech transcription.
#[derive(Debug, Clone)]
pub struct TranscribeRequest {
    pub audio_path: PathBuf,
    pub model_path: Option<PathBuf>,
    pub language: Option<String>,
    pub threads: Option<usize>,
}

/// Word- or segment-level timestamp returned by a transcription backend.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TranscriptWord {
    pub text: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub confidence: Option<f32>,
}

/// Full transcription output from a `Transcriber` implementation.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TranscriptResult {
    pub language: Option<String>,
    pub text: String,
    pub words: Vec<TranscriptWord>,
}

/// Backend-agnostic speech transcription interface.
///
/// Implementations may wrap `whisper-cli`, an ONNX/CoreML pipeline, or an in-process decoder.
pub trait Transcriber: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn transcribe(&self, request: &TranscribeRequest) -> Result<TranscriptResult, MlError>;
}

/// Configuration for the default `whisper-cli` transcription backend.
#[derive(Debug, Clone)]
pub struct WhisperCliConfig {
    pub binary_path: PathBuf,
    pub default_model_path: Option<PathBuf>,
}

impl Default for WhisperCliConfig {
    fn default() -> Self {
        Self {
            binary_path: PathBuf::from("whisper-cli"),
            default_model_path: None,
        }
    }
}

impl WhisperCliConfig {
    pub fn binary_exists(&self) -> bool {
        Path::new(&self.binary_path).exists()
    }
}
