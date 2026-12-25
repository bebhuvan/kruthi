use thiserror::Error;

/// Error type for all `kruthi-store` operations.
#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("record not found: {entity} '{id}'")]
    NotFound { entity: &'static str, id: String },

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("invalid search query: {0}")]
    InvalidSearchQuery(String),

    #[error("invalid sync operation: {0}")]
    InvalidSyncOp(String),

    #[error("unsupported schema version {found} (max supported: {supported})")]
    UnsupportedSchemaVersion { found: i32, supported: i32 },
}

/// Crate-local `Result` alias.
pub type Result<T> = std::result::Result<T, StoreError>;
