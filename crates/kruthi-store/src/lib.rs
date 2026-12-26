//! Kruthi local-first SQLite + FTS5 library store, highlights, notes, and sync op-log.

pub mod annotations;
pub mod dictionary;
pub mod error;
pub mod identity;
pub mod library;
pub mod models;
pub mod schema;
pub mod search;
pub mod shelves;
pub mod sync;

use std::path::Path;

use rusqlite::Connection;

pub use dictionary::{is_dictionary, Dictionaries, DictionaryInfo, Meaning, WordEntry};
pub use error::{Result, StoreError};
pub use identity::BookIdentity;
pub use models::{
    BookRecord, EntityType, HighlightAnchor, HighlightRecord, Locator, MergeReport, NoteRecord,
    OpKind, ReadingProgress, SearchDocument, SearchHit, SyncOp,
};
pub use schema::CURRENT_SCHEMA_VERSION;
pub use search::{
    chunk_plain_text, escape_fts5_query, TextChunk, DEFAULT_CHUNK_TARGET_WORDS, MAX_CHUNK_CHARS,
    MAX_FTS5_QUERY_TERMS,
};
pub use shelves::{BookCard, Shelf};
pub use sync::{HlcClock, HlcTimestamp};

/// Local-first SQLite + FTS5 store for Kruthi.
///
/// Implements `Send` (via `rusqlite::Connection`), uses WAL mode + `PRAGMA cache_size = -8000`
/// for low memory footprint, and records every local mutation in an append-only HLC-ordered
/// `sync_ops` log.
pub struct Store {
    pub(crate) conn: Connection,
    pub(crate) clock: HlcClock,
}

impl Store {
    /// Open (or create) a file-backed store at `path`, applying pragmas and migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn, None)
    }

    /// Open an ephemeral in-memory store (ideal for tests and transient CLI commands).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn, None)
    }

    /// Open (or create) a file-backed store with an explicit `device_id`.
    pub fn open_with_device_id(
        path: impl AsRef<Path>,
        device_id: impl Into<String>,
    ) -> Result<Self> {
        let conn = Connection::open(path)?;
        Self::from_connection(conn, Some(device_id.into()))
    }

    /// Open an ephemeral in-memory store with an explicit `device_id`.
    pub fn open_in_memory_with_device_id(device_id: impl Into<String>) -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn, Some(device_id.into()))
    }

    fn from_connection(mut conn: Connection, device_id: Option<String>) -> Result<Self> {
        schema::apply_pragmas(&conn)?;
        schema::migrate(&mut conn)?;
        let clock = sync::load_or_init_clock(&mut conn, device_id)?;
        Ok(Self { conn, clock })
    }

    /// Persistent device identifier used for HLC sync operations.
    pub fn device_id(&self) -> &str {
        self.clock.device_id()
    }

    /// Current SQLite `PRAGMA user_version` schema version.
    pub fn schema_version(&self) -> Result<i32> {
        schema::read_schema_version(&self.conn)
    }

    /// Run SQLite FTS5 `integrity-check` to verify `chapters_fts` matches `chapter_chunks`.
    pub fn fts_integrity_check(&self) -> Result<()> {
        self.conn.execute(
            "INSERT INTO chapters_fts(chapters_fts) VALUES('integrity-check')",
            [],
        )?;
        Ok(())
    }
}
