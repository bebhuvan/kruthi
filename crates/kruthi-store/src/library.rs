use rusqlite::{params, OptionalExtension, Row, Transaction, TransactionBehavior};

use crate::error::{Result, StoreError};
use crate::models::{BookRecord, EntityType, OpKind};
use crate::sync::{
    book_is_deleted_tx, now_epoch_ms, record_local_op_tx, replay_ops_for_book_tx, DeletePayload,
};
use crate::Store;

/// Columns in the order that [`row_to_book`] reads them.
pub(crate) const BOOK_COLUMNS: &str = "id, title, authors, language, publisher, identifier, \
     format, file_path, file_hash, chapter_count, word_count, \
     added_at, last_opened_at, updated_at, deleted_at";

impl Store {
    /// Insert or update a book in the library catalog.
    ///
    /// Atomically records a [`crate::SyncOp`] and replays any previously deferred
    /// remote sync operations targeting this `book.id`. A deleted book is refused, so
    /// a routine update can never undo a deletion; see [`Store::restore_book`].
    pub fn upsert_book(&mut self, book: &BookRecord) -> Result<()> {
        self.write_book(book, OpKind::Upsert)
    }

    /// Bring a deleted book back together with its highlights, notes, and position.
    ///
    /// Call this only when the person adds the book again. The restore is synced and
    /// wins over every deletion that this device knew about.
    pub fn restore_book(&mut self, book: &BookRecord) -> Result<()> {
        self.write_book(book, OpKind::Restore)
    }

    fn write_book(&mut self, book: &BookRecord, op_kind: OpKind) -> Result<()> {
        if book.deleted_at.is_some() {
            return Err(StoreError::InvalidInput(
                "cannot save a book that is marked as deleted; use delete_book instead".into(),
            ));
        }
        validate_book_record(book)?;

        let mut next_clock = self.clock.clone();
        let payload = book_payload(book)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if op_kind == OpKind::Upsert && book_is_deleted_tx(&tx, &book.id)? {
            return Err(StoreError::InvalidInput(format!(
                "cannot resurrect deleted book '{}'",
                book.id
            )));
        }

        upsert_book_row(&tx, book)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Book,
            &book.id,
            &book.id,
            op_kind,
            &payload,
            created_at,
        )?;
        replay_ops_for_book_tx(&tx, &book.id, None)?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(())
    }

    /// Fetch an active (non-deleted) book by ID.
    pub fn get_book(&self, book_id: &str) -> Result<Option<BookRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {BOOK_COLUMNS} FROM books WHERE id = ?1 AND deleted_at IS NULL"
        ))?;
        stmt.query_row(params![book_id], row_to_book)
            .optional()
            .map_err(StoreError::from)
    }

    /// List all active (non-deleted) books ordered by most recently opened, then added.
    pub fn list_books(&self) -> Result<Vec<BookRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {BOOK_COLUMNS} FROM books
             WHERE deleted_at IS NULL
             ORDER BY COALESCE(last_opened_at, 0) DESC, added_at DESC, id ASC"
        ))?;
        let rows = stmt.query_map([], row_to_book)?;
        let mut books = Vec::new();
        for row in rows {
            books.push(row?);
        }
        Ok(books)
    }

    /// Update `last_opened_at` for an active book and record a sync operation.
    pub fn touch_book_opened(&mut self, book_id: &str, opened_at: i64) -> Result<()> {
        let mut next_clock = self.clock.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let mut book = get_active_book_tx(&tx, book_id)?.ok_or_else(|| StoreError::NotFound {
            entity: "book",
            id: book_id.to_string(),
        })?;

        book.last_opened_at = Some(opened_at);
        book.updated_at = book.updated_at.max(opened_at);

        upsert_book_row(&tx, &book)?;
        let payload = book_payload(&book)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Book,
            &book.id,
            &book.id,
            OpKind::Upsert,
            &payload,
            opened_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(())
    }

    /// Soft-delete a book (tombstone) and remove its FTS5 chunks so it vanishes from search.
    ///
    /// Returns `Ok(true)` if an active book was deleted, or `Ok(false)` if not found / already deleted.
    pub fn delete_book(&mut self, book_id: &str) -> Result<bool> {
        let mut next_clock = self.clock.clone();
        let deleted_at = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let changed = tx.execute(
            "UPDATE books
             SET deleted_at = ?1, updated_at = MAX(updated_at, ?1)
             WHERE id = ?2 AND deleted_at IS NULL",
            params![deleted_at, book_id],
        )?;
        if changed == 0 {
            tx.commit()?;
            return Ok(false);
        }

        clear_book_chunks_tx(&tx, book_id)?;
        let payload = serde_json::to_string(&DeletePayload { deleted_at })?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Book,
            book_id,
            book_id,
            OpKind::Delete,
            &payload,
            deleted_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(true)
    }
}

/// Serialize a book for the sync log without its path, which only makes sense on
/// this device and can reveal private folder names.
fn book_payload(book: &BookRecord) -> Result<String> {
    let mut shared = book.clone();
    shared.file_path = None;
    Ok(serde_json::to_string(&shared)?)
}

pub(crate) fn validate_book_record(book: &BookRecord) -> Result<()> {
    if book.id.trim().is_empty() {
        return Err(StoreError::InvalidInput("book id cannot be empty".into()));
    }
    if book.title.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "book title cannot be empty".into(),
        ));
    }
    if book.format.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "book format cannot be empty".into(),
        ));
    }
    Ok(())
}

/// Upsert into `books` using `ON CONFLICT DO UPDATE` (NEVER `INSERT OR REPLACE`,
/// which would trigger `ON DELETE CASCADE` on child tables).
pub(crate) fn upsert_book_row(tx: &Transaction<'_>, book: &BookRecord) -> Result<()> {
    let authors_json = serde_json::to_string(&book.authors)?;
    let chapter_count = i64::from(book.chapter_count);
    let word_count = i64::try_from(book.word_count)
        .map_err(|_| StoreError::InvalidInput("word_count exceeds i64::MAX".into()))?;

    let mut stmt = tx.prepare_cached(
        "INSERT INTO books (
            id, title, authors, language, publisher, identifier, format,
            file_path, file_hash, chapter_count, word_count,
            added_at, last_opened_at, updated_at, deleted_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        ON CONFLICT(id) DO UPDATE SET
            title = excluded.title,
            authors = excluded.authors,
            language = excluded.language,
            publisher = excluded.publisher,
            identifier = excluded.identifier,
            format = excluded.format,
            file_path = excluded.file_path,
            file_hash = excluded.file_hash,
            chapter_count = excluded.chapter_count,
            word_count = excluded.word_count,
            added_at = excluded.added_at,
            last_opened_at = excluded.last_opened_at,
            updated_at = excluded.updated_at,
            deleted_at = excluded.deleted_at",
    )?;
    stmt.execute(params![
        book.id,
        book.title,
        authors_json,
        book.language,
        book.publisher,
        book.identifier,
        book.format,
        book.file_path,
        book.file_hash,
        chapter_count,
        word_count,
        book.added_at,
        book.last_opened_at,
        book.updated_at,
        book.deleted_at,
    ])?;
    Ok(())
}

pub(crate) fn clear_book_chunks_tx(tx: &Transaction<'_>, book_id: &str) -> Result<()> {
    let mut stmt = tx.prepare_cached("DELETE FROM chapter_chunks WHERE book_id = ?1")?;
    stmt.execute(params![book_id])?;
    Ok(())
}

/// Check if a book row exists (including soft-deleted tombstones) for FK safety.
pub(crate) fn book_exists_tx(tx: &Transaction<'_>, book_id: &str) -> Result<bool> {
    let mut stmt = tx.prepare_cached("SELECT 1 FROM books WHERE id = ?1")?;
    let found: Option<i32> = stmt.query_row(params![book_id], |row| row.get(0)).optional()?;
    Ok(found.is_some())
}

/// Check if an active (non-deleted) book row exists.
pub(crate) fn active_book_exists_tx(tx: &Transaction<'_>, book_id: &str) -> Result<bool> {
    let mut stmt = tx.prepare_cached("SELECT 1 FROM books WHERE id = ?1 AND deleted_at IS NULL")?;
    let found: Option<i32> = stmt.query_row(params![book_id], |row| row.get(0)).optional()?;
    Ok(found.is_some())
}

fn get_active_book_tx(tx: &Transaction<'_>, book_id: &str) -> Result<Option<BookRecord>> {
    let mut stmt = tx.prepare_cached(&format!(
        "SELECT {BOOK_COLUMNS} FROM books WHERE id = ?1 AND deleted_at IS NULL"
    ))?;
    stmt.query_row(params![book_id], row_to_book)
        .optional()
        .map_err(StoreError::from)
}

pub(crate) fn row_to_book(row: &Row<'_>) -> rusqlite::Result<BookRecord> {
    let authors_json: String = row.get(2)?;
    let authors: Vec<String> = serde_json::from_str(&authors_json).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let chapter_count_raw: i64 = row.get(9)?;
    let word_count_raw: i64 = row.get(10)?;

    Ok(BookRecord {
        id: row.get(0)?,
        title: row.get(1)?,
        authors,
        language: row.get(3)?,
        publisher: row.get(4)?,
        identifier: row.get(5)?,
        format: row.get(6)?,
        file_path: row.get(7)?,
        file_hash: row.get(8)?,
        chapter_count: u32::try_from(chapter_count_raw).unwrap_or(0),
        word_count: u64::try_from(word_count_raw).unwrap_or(0),
        added_at: row.get(11)?,
        last_opened_at: row.get(12)?,
        updated_at: row.get(13)?,
        deleted_at: row.get(14)?,
    })
}
