//! Typed errors for EPUB container, OPF, TOC, and chapter loading.

use thiserror::Error;

/// Errors returned by `kruthi-epub`.
#[derive(Debug, Error)]
pub enum EpubError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("this book is copy protected (DRM) and can only be read in the app or device it was bought for")]
    DrmProtected,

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

    #[error("archive entry '{path}' exceeds maximum allowed size ({limit} bytes)")]
    EntryTooLarge { path: String, limit: u64 },

    #[error("too large to open safely: {0}")]
    LimitExceeded(&'static str),

    #[error("internal mutex poisoned")]
    LockPoisoned,
}
