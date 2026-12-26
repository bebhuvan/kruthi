//! Flat, owned, FFI-ready error type for [`crate::KruthiEngine`].

use thiserror::Error;
use kruthi_ai::AiError;
use kruthi_epub::EpubError;
use kruthi_layout::CfiError;
use kruthi_store::StoreError;

/// Unified, flat, owned error type returned by all [`crate::KruthiEngine`] operations.
///
/// Every variant holds only owned primitives or `String` values so it can cross
/// FFI / UniFFI / WASM boundaries without leaking internal crate error types.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum KruthiError {
    #[error("book not open: '{0}'")]
    BookNotOpen(String),

    #[error("chapter index {chapter_index} out of bounds (chapter count: {chapter_count})")]
    ChapterOutOfBounds {
        chapter_index: u32,
        chapter_count: u32,
    },

    #[error("page index {page_index} out of bounds (page count: {page_count})")]
    PageOutOfBounds { page_index: u32, page_count: u32 },

    #[error("not found: {entity} '{id}'")]
    NotFound { entity: String, id: String },

    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    #[error("EPUB error: {0}")]
    Epub(String),

    #[error("this book is copy protected (DRM) and can only be read in the app or device it was bought for")]
    DrmProtected,

    #[error("CFI error: {0}")]
    Cfi(String),

    /// A chapter or the whole book exceeds a safety limit.
    #[error("{0}")]
    TooLarge(String),

    /// The library was changed by a later version, which keeps more in it.
    #[error("this library was made by a newer Kruthi")]
    NewerLibrary,

    #[error("storage error: {0}")]
    Store(String),

    #[error("AI error: {0}")]
    Ai(String),

    #[error("I/O error: {0}")]
    Io(String),
}

impl KruthiError {
    /// Stable machine-readable error code for FFI / JSON callers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BookNotOpen(_) => "BOOK_NOT_OPEN",
            Self::ChapterOutOfBounds { .. } => "CHAPTER_OUT_OF_BOUNDS",
            Self::PageOutOfBounds { .. } => "PAGE_OUT_OF_BOUNDS",
            Self::NotFound { .. } => "NOT_FOUND",
            Self::InvalidArgument(_) => "INVALID_ARGUMENT",
            Self::Epub(_) => "EPUB_ERROR",
            Self::DrmProtected => "DRM_PROTECTED",
            Self::TooLarge(_) => "TOO_LARGE",
            Self::Cfi(_) => "CFI_ERROR",
            Self::NewerLibrary => "NEWER_LIBRARY",
            Self::Store(_) => "STORE_ERROR",
            Self::Ai(_) => "AI_ERROR",
            Self::Io(_) => "IO_ERROR",
        }
    }
}

impl From<EpubError> for KruthiError {
    fn from(err: EpubError) -> Self {
        match err {
            EpubError::SpineIndexOutOfBounds { index, len } => Self::ChapterOutOfBounds {
                chapter_index: u32::try_from(index).unwrap_or(u32::MAX),
                chapter_count: u32::try_from(len).unwrap_or(u32::MAX),
            },
            EpubError::DrmProtected => Self::DrmProtected,
            EpubError::EntryTooLarge { .. } | EpubError::LimitExceeded(_) => {
                Self::TooLarge(err.to_string())
            }
            EpubError::Io(io_err) => Self::Io(io_err.to_string()),
            other => Self::Epub(other.to_string()),
        }
    }
}

impl From<CfiError> for KruthiError {
    fn from(err: CfiError) -> Self {
        Self::Cfi(err.to_string())
    }
}

impl From<StoreError> for KruthiError {
    fn from(err: StoreError) -> Self {
        match err {
            StoreError::NotFound { entity, id } => Self::NotFound {
                entity: entity.to_string(),
                id,
            },
            StoreError::InvalidInput(msg)
            | StoreError::InvalidSearchQuery(msg)
            | StoreError::InvalidSyncOp(msg) => Self::InvalidArgument(msg),
            StoreError::UnsupportedSchemaVersion { .. } => Self::NewerLibrary,
            other => Self::Store(other.to_string()),
        }
    }
}

impl From<AiError> for KruthiError {
    fn from(err: AiError) -> Self {
        match err {
            AiError::InvalidConfig(msg) => Self::InvalidArgument(msg),
            other => Self::Ai(other.to_string()),
        }
    }
}

impl From<std::io::Error> for KruthiError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.to_string())
    }
}
