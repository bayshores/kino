//! `kino-audio-plan`: pure audio planning (ducking, beat cues, music fit, voice lines, song cuts).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AudioPlanError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("audio plan error: {0}")]
    Plan(String),
}
