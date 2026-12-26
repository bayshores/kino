//! Error types and stable error codes for `kino-store`, matching kino's JS backend error surface.

use thiserror::Error;

use crate::store::ProjectEntry;

/// Errors returned by persistence, locking, sharing, media, piece, and state operations.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("ops error: {0}")]
    Ops(#[from] kino_ops::OpsError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("The project changed since it was loaded.")]
    Conflict { current: Box<ProjectEntry> },

    #[error("{message}")]
    Coded {
        code: &'static str,
        status: u16,
        message: String,
    },
}

impl StoreError {
    /// Create a coded error with an explicit HTTP-compatible status code.
    pub fn coded(code: &'static str, status: u16, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            status,
            message: message.into(),
        }
    }

    pub fn store_io(message: impl Into<String>) -> Self {
        Self::coded("ERR_STORE_IO", 500, message)
    }

    pub fn corrupt_store(message: impl Into<String>) -> Self {
        Self::coded("ERR_CORRUPT_STORE", 500, message)
    }

    pub fn invalid_id(label: &str) -> Self {
        Self::coded(
            "ERR_INVALID_ID",
            400,
            format!("{label} must contain 1 to 128 letters, numbers, underscores, or hyphens."),
        )
    }

    pub fn invalid_name(label: &str, max_len: usize) -> Self {
        Self::coded(
            "ERR_INVALID_NAME",
            400,
            format!(
                "{label} must be 1 to {max_len} characters and cannot contain slashes or control characters."
            ),
        )
    }

    pub fn invalid_document(message: impl Into<String>) -> Self {
        Self::coded("ERR_INVALID_DOCUMENT", 400, message)
    }

    pub fn invalid_revision(message: impl Into<String>) -> Self {
        Self::coded("ERR_INVALID_REVISION", 400, message)
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::coded("ERR_INVALID_REQUEST", 400, message)
    }

    pub fn request_id_reuse() -> Self {
        Self::coded(
            "ERR_REQUEST_ID_REUSE",
            409,
            "This request ID was already used for different operations.",
        )
    }

    pub fn project_not_found() -> Self {
        Self::coded("ERR_PROJECT_NOT_FOUND", 404, "Project does not exist.")
    }

    /// The project is in the file but does not read; the others are not touched by it.
    pub fn project_unreadable(name: &str, reason: &str) -> Self {
        let reason = reason.trim_end_matches('.');
        Self::coded(
            "ERR_PROJECT_UNREADABLE",
            422,
            format!(
                "The project \"{name}\" does not read: {reason}. It stays in the file as it is, and the other projects work."
            ),
        )
    }

    pub fn project_trashed(message: impl Into<String>) -> Self {
        Self::coded("ERR_PROJECT_TRASHED", 409, message)
    }

    pub fn project_not_trashed(message: impl Into<String>) -> Self {
        Self::coded("ERR_PROJECT_NOT_TRASHED", 409, message)
    }

    pub fn duplicate_project(id: &str) -> Self {
        Self::coded(
            "ERR_DUPLICATE_PROJECT",
            409,
            format!("Project \"{id}\" already exists."),
        )
    }

    pub fn folder_not_found(message: impl Into<String>) -> Self {
        Self::coded("ERR_FOLDER_NOT_FOUND", 404, message)
    }

    pub fn invalid_comment(message: impl Into<String>) -> Self {
        Self::coded("ERR_INVALID_COMMENT", 400, message)
    }

    pub fn comment_forbidden(message: impl Into<String>) -> Self {
        Self::coded("ERR_COMMENT_FORBIDDEN", 403, message)
    }

    pub fn comment_not_found(message: impl Into<String>) -> Self {
        Self::coded("ERR_COMMENT_NOT_FOUND", 404, message)
    }

    pub fn comment_limit(max: usize) -> Self {
        Self::coded(
            "ERR_COMMENT_LIMIT",
            400,
            format!(
                "A project can hold at most {max} comments and replies. Delete some before adding more."
            ),
        )
    }

    pub fn share(message: impl Into<String>) -> Self {
        Self::coded("ERR_SHARE", 400, message)
    }

    pub fn piece(message: impl Into<String>) -> Self {
        Self::coded("ERR_PIECE", 400, message)
    }

    pub fn media(message: impl Into<String>) -> Self {
        Self::coded("ERR_MEDIA", 400, message)
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::coded("ERR_FORBIDDEN", 403, message)
    }

    pub fn history(message: impl Into<String>) -> Self {
        Self::coded("ERR_HISTORY", 500, message)
    }

    pub fn dashboard(status: u16, message: impl Into<String>) -> Self {
        Self::coded("ERR_DASHBOARD", status, message)
    }

    pub fn conflict(current: ProjectEntry) -> Self {
        Self::Conflict {
            current: Box::new(current),
        }
    }

    /// Stable machine-readable error code matching kino JS `error.code`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Schema(_) => "ERR_SCHEMA",
            Self::Ops(_) => "ERR_OPS",
            Self::Io(_) => "ERR_STORE_IO",
            Self::Json(_) => "ERR_CORRUPT_STORE",
            Self::Conflict { .. } => "ERR_REVISION_CONFLICT",
            Self::Coded { code, .. } => code,
        }
    }

    /// HTTP-compatible status code matching kino JS route handlers.
    pub fn status(&self) -> u16 {
        match self {
            Self::Schema(_) => 400,
            Self::Ops(_) => 400,
            Self::Io(_) => 500,
            Self::Json(_) => 500,
            Self::Conflict { .. } => 409,
            Self::Coded { status, .. } => *status,
        }
    }
}

pub type StoreResult<T> = Result<T, StoreError>;
