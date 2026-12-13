//! Keyframe interpolation, easing, springs, and animation evaluation for kino.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AnimError {
    #[error("invalid animation parameter: {0}")]
    InvalidParameter(String),

    #[error("geometry error: {0}")]
    Geom(#[from] kino_geom::GeomError),

    #[error("text error: {0}")]
    Text(#[from] kino_text::TextError),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),
}
