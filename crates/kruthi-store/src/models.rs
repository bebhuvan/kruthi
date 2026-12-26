use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::error::{Result, StoreError};

/// Format-agnostic library catalog record for a book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookRecord {
    pub id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub identifier: Option<String>,
    pub format: String,
    /// Where the file is on this device. Never synced.
    pub file_path: Option<String>,
    /// Fingerprint of the contents, used to recognise the book in another file.
    pub file_hash: Option<String>,
    pub chapter_count: u32,
    pub word_count: u64,
    pub added_at: i64,
    pub last_opened_at: Option<i64>,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl BookRecord {
    /// Create a minimal active `BookRecord` with sensible defaults.
    pub fn new(id: impl Into<String>, title: impl Into<String>, now_ms: i64) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            authors: Vec::new(),
            language: None,
            publisher: None,
            identifier: None,
            format: "epub".to_string(),
            file_path: None,
            file_hash: None,
            chapter_count: 0,
            word_count: 0,
            added_at: now_ms,
            last_opened_at: None,
            updated_at: now_ms,
            deleted_at: None,
        }
    }
}

/// Plain-text chapter document submitted for FTS5 indexing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDocument {
    pub chapter_index: u32,
    pub title: Option<String>,
    pub plain_text: String,
}

/// Ranked full-text search hit with snippet and chunk character offset.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub book_id: String,
    pub chapter_index: u32,
    pub char_offset: u32,
    pub title: String,
    pub snippet: String,
    pub rank: f64,
}

/// Format-agnostic reading position within a book.
///
/// Field ordering `(chapter_index, char_offset, cfi)` guarantees derived `Ord`
/// is consistent with `Eq`, while [`Locator::cmp_position`] compares strictly
/// by `(chapter_index, char_offset)`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Locator {
    pub chapter_index: u32,
    pub char_offset: u32,
    pub cfi: Option<String>,
}

impl Locator {
    /// Construct a new `Locator`.
    pub fn new(chapter_index: u32, char_offset: u32, cfi: Option<String>) -> Self {
        Self {
            chapter_index,
            char_offset,
            cfi,
        }
    }

    /// Position tuple ignoring `cfi` (for spoiler boundaries & range validation).
    #[inline]
    pub fn position_key(&self) -> (u32, u32) {
        (self.chapter_index, self.char_offset)
    }

    /// Compare reading position strictly by `(chapter_index, char_offset)`, ignoring `cfi`.
    #[inline]
    pub fn cmp_position(&self, other: &Self) -> Ordering {
        self.position_key().cmp(&other.position_key())
    }
}

/// Resilient highlight anchor combining canonical locators with W3C text-quote context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightAnchor {
    pub start: Locator,
    pub end: Locator,
    pub prefix: String,
    pub exact: String,
    pub suffix: String,
}

/// Current reading position and completion percentage (`0.0..=1.0`) for a book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadingProgress {
    pub book_id: String,
    pub locator: Locator,
    pub percentage: f64,
    pub updated_at: i64,
    /// Fingerprint of the edition that `locator` refers to, if known.
    #[serde(default)]
    pub edition: Option<String>,
    /// Some text on each side of `locator`, to find it again in another edition. Empty if it
    /// was saved without.
    #[serde(default)]
    pub before: String,
    #[serde(default)]
    pub after: String,
}

/// User highlight record with resilient anchor and soft-delete tombstone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightRecord {
    pub id: String,
    pub book_id: String,
    pub anchor: HighlightAnchor,
    pub color: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

/// User note record (either attached to a highlight or standalone at an optional locator).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteRecord {
    pub id: String,
    pub book_id: String,
    pub highlight_id: Option<String>,
    pub locator: Option<Locator>,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

/// Entity kind tracked in the append-only sync op-log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntityType {
    Book,
    ReadingProgress,
    Highlight,
    Note,
}

impl EntityType {
    /// Canonical database string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Book => "book",
            Self::ReadingProgress => "reading_progress",
            Self::Highlight => "highlight",
            Self::Note => "note",
        }
    }

    /// Parse from canonical database string representation.
    pub fn parse_str(s: &str) -> Result<Self> {
        match s {
            "book" => Ok(Self::Book),
            "reading_progress" => Ok(Self::ReadingProgress),
            "highlight" => Ok(Self::Highlight),
            "note" => Ok(Self::Note),
            other => Err(StoreError::InvalidSyncOp(format!(
                "unknown entity_type '{other}'"
            ))),
        }
    }
}

/// Operation kind in the append-only sync op-log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Upsert,
    Delete,
    /// Undo an earlier deletion of a book. Carries the full record, like `Upsert`.
    Restore,
}

impl OpKind {
    /// Canonical database string representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "upsert",
            Self::Delete => "delete",
            Self::Restore => "restore",
        }
    }

    /// Parse from canonical database string representation.
    pub fn parse_str(s: &str) -> Result<Self> {
        match s {
            "upsert" => Ok(Self::Upsert),
            "delete" => Ok(Self::Delete),
            "restore" => Ok(Self::Restore),
            other => Err(StoreError::InvalidSyncOp(format!(
                "unknown op_kind '{other}'"
            ))),
        }
    }
}

/// Append-only HLC-ordered sync operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncOp {
    pub op_id: String,
    pub hlc_ts: String,
    pub device_id: String,
    pub entity_type: EntityType,
    pub entity_id: String,
    pub book_id: String,
    pub op_kind: OpKind,
    pub payload: String,
    pub created_at: i64,
}

/// Summary report returned by [`crate::Store::merge_sync_ops`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MergeReport {
    pub total_received: u32,
    pub inserted_ops: u32,
    pub duplicate_ops: u32,
    pub applied_entities: u32,
    pub superseded_ops: u32,
    pub deferred_missing_book: u32,
    pub replayed_deferred: u32,
}
