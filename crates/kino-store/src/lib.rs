//! `kino-store`: persisted workspace store, atomic saves, revision history, comments, shares, and bundles.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("store error: {0}")]
    Store(String),
}
