//! Font loading, Unicode segmentation/bidi, shaping, and text layout for kino.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum TextError {
    #[error("font error: {0}")]
    Font(String),

    #[error("geometry error: {0}")]
    Geom(#[from] kino_geom::GeomError),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),
}
