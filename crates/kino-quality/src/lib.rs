//! `kino-quality`: parallel document and frame quality checks (typography, layout, pacing, motion, audio).

use thiserror::Error;

#[derive(Debug, Error)]
pub enum QualityError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("quality check error: {0}")]
    Check(String),
}
