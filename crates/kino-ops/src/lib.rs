//! `kino-ops`: transactional document operations, clipboard, alignment, retiming, and editing engine.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum OpsError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("operation error: {0}")]
    Operation(String),
}
