//! `kino-blocks`: building blocks, recipes, moves, templates, formats, and compose pipelines.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum BlocksError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("ops error: {0}")]
    Ops(#[from] kino_ops::OpsError),

    #[error("blocks error: {0}")]
    Block(String),
}
