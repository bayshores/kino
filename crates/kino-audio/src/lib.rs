//! `kino-audio`: audio decoding, resampling, EBU R128 loudness metering, offline mixing,
//! and real-time CoreAudio playback.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio error: {0}")]
    Audio(String),
}
