//! Vector geometry, transforms, color math, and SVG path operations for kino.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum GeomError {
    #[error("invalid SVG path data: {0}")]
    InvalidPath(String),

    #[error("invalid XML document: {0}")]
    Xml(#[from] roxmltree::Error),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),
}
