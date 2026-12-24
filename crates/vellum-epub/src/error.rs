//! Typed errors for EPUB container, OPF, TOC, and chapter loading.

use thiserror::Error;

/// Errors returned by `vellum-epub`.
#[derive(Debug, Error)]
pub enum EpubError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("invalid mimetype: expected 'application/epub+zip', got '{0}'")]
    InvalidMimetype(String),

    #[error("missing required archive entry: {0}")]
    MissingEntry(String),

    #[error("invalid or unsafe archive path: {0}")]
    InvalidPath(String),

    #[error("XML parse error in {path}: {message}")]
    XmlParse { path: String, message: String },

    #[error("invalid OPF package: {0}")]
    InvalidOpf(String),

    #[error("spine index {index} out of bounds (len {len})")]
    SpineIndexOutOfBounds { index: usize, len: usize },

    #[error("manifest item not found: {0}")]
    MissingManifestItem(String),

    #[error("invalid UTF-8 in {path}: {source}")]
    Utf8 {
        path: String,
        #[source]
        source: std::str::Utf8Error,
    },

    #[error("archive entry '{path}' exceeds maximum allowed size ({limit} bytes)")]
    EntryTooLarge { path: String, limit: u64 },

    #[error("internal mutex poisoned")]
    LockPoisoned,
}
