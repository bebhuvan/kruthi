use std::cmp::Ordering;

use rusqlite::{params, OptionalExtension, Row, Transaction, TransactionBehavior};
use uuid::Uuid;

use crate::error::{Result, StoreError};
use crate::library::active_book_exists_tx;
use crate::models::{
    EntityType, HighlightAnchor, HighlightRecord, Locator, NoteRecord, OpKind, ReadingProgress,
};
use crate::sync::{has_delete_op_tx, now_epoch_ms, record_local_op_tx, DeletePayload};
use crate::Store;

impl Store {
    /// Upsert reading progress for a book and atomically append a sync operation.
    pub fn set_reading_progress(&mut self, progress: &ReadingProgress) -> Result<()> {
        validate_reading_progress(progress)?;

        let mut next_clock = self.clock.clone();
        let payload = serde_json::to_string(progress)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active_book_exists_tx(&tx, &progress.book_id)? {
            return Err(StoreError::NotFound {
                entity: "book",
                id: progress.book_id.clone(),
            });
        }

        upsert_reading_progress_row(&tx, progress)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::ReadingProgress,
            &progress.book_id,
            &progress.book_id,
            OpKind::Upsert,
            &payload,
            created_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(())
    }

    /// Retrieve current reading progress for a book.
    pub fn get_reading_progress(&self, book_id: &str) -> Result<Option<ReadingProgress>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT book_id, chapter_index, char_offset, cfi, percentage, updated_at, edition,
                    text_before, text_after
             FROM reading_progress
             WHERE book_id = ?1",
        )?;
        stmt.query_row(params![book_id], row_to_reading_progress)
            .optional()
            .map_err(StoreError::from)
    }

    /// Create a new highlight and atomically append a sync operation.
    ///
    /// If `highlight.id` is empty, a time-ordered UUIDv7 ID is generated.
    pub fn create_highlight(&mut self, highlight: &HighlightRecord) -> Result<HighlightRecord> {
        if highlight.deleted_at.is_some() {
            return Err(StoreError::InvalidInput(
                "cannot create a soft-deleted highlight; use delete_highlight instead".into(),
            ));
        }
        let explicit_id = !highlight.id.trim().is_empty();
        let mut record = highlight.clone();
        if !explicit_id {
            record.id = Uuid::now_v7().to_string();
        }
        validate_highlight_record(&record)?;

        let mut next_clock = self.clock.clone();
        let payload = serde_json::to_string(&record)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active_book_exists_tx(&tx, &record.book_id)? {
            return Err(StoreError::NotFound {
                entity: "book",
                id: record.book_id.clone(),
            });
        }
        if explicit_id {
            let row_is_deleted: bool = tx
                .prepare_cached(
                    "SELECT 1 FROM highlights WHERE id = ?1 AND deleted_at IS NOT NULL",
                )?
                .query_row(params![record.id], |row| row.get::<_, i32>(0))
                .optional()?
                .is_some();
            if row_is_deleted || has_delete_op_tx(&tx, EntityType::Highlight, &record.id)? {
                return Err(StoreError::InvalidInput(format!(
                    "cannot resurrect deleted highlight '{}'",
                    record.id
                )));
            }
        }

        upsert_highlight_row(&tx, &record)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Highlight,
            &record.id,
            &record.book_id,
            OpKind::Upsert,
            &payload,
            created_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(record)
    }

    /// Update an existing active highlight and atomically append a sync operation.
    pub fn update_highlight(&mut self, highlight: &HighlightRecord) -> Result<HighlightRecord> {
        let mut record = highlight.clone();
        record.deleted_at = None;
        validate_highlight_record(&record)?;

        let mut next_clock = self.clock.clone();
        let payload = serde_json::to_string(&record)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing_book_id: Option<String> = tx
            .prepare_cached("SELECT book_id FROM highlights WHERE id = ?1 AND deleted_at IS NULL")?
            .query_row(params![record.id], |row| row.get(0))
            .optional()?;
        let Some(existing_book_id) = existing_book_id else {
            return Err(StoreError::NotFound {
                entity: "highlight",
                id: record.id.clone(),
            });
        };
        if existing_book_id != record.book_id {
            return Err(StoreError::InvalidInput(
                "cannot move highlight to a different book_id".into(),
            ));
        }

        upsert_highlight_row(&tx, &record)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Highlight,
            &record.id,
            &record.book_id,
            OpKind::Upsert,
            &payload,
            created_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(record)
    }

    /// Fetch an active (non-deleted) highlight by ID.
    pub fn get_highlight(&self, id: &str) -> Result<Option<HighlightRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, book_id,
                    start_chapter_index, start_char_offset, start_cfi,
                    end_chapter_index, end_char_offset, end_cfi,
                    prefix, exact, suffix, color,
                    created_at, updated_at, deleted_at
             FROM highlights
             WHERE id = ?1 AND deleted_at IS NULL",
        )?;
        stmt.query_row(params![id], row_to_highlight)
            .optional()
            .map_err(StoreError::from)
    }

    /// List all active (non-deleted) highlights for a book in reading order.
    pub fn list_highlights(&self, book_id: &str) -> Result<Vec<HighlightRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, book_id,
                    start_chapter_index, start_char_offset, start_cfi,
                    end_chapter_index, end_char_offset, end_cfi,
                    prefix, exact, suffix, color,
                    created_at, updated_at, deleted_at
             FROM highlights
             WHERE book_id = ?1 AND deleted_at IS NULL
             ORDER BY start_chapter_index ASC, start_char_offset ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![book_id], row_to_highlight)?;
        let mut highlights = Vec::new();
        for row in rows {
            highlights.push(row?);
        }
        Ok(highlights)
    }

    /// Soft-delete a highlight (tombstone) and atomically append a delete sync operation.
    pub fn delete_highlight(&mut self, id: &str) -> Result<bool> {
        let mut next_clock = self.clock.clone();
        let deleted_at = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let book_id: Option<String> = tx
            .prepare_cached("SELECT book_id FROM highlights WHERE id = ?1 AND deleted_at IS NULL")?
            .query_row(params![id], |row| row.get(0))
            .optional()?;
        let Some(book_id) = book_id else {
            tx.commit()?;
            return Ok(false);
        };

        tx.execute(
            "UPDATE highlights
             SET deleted_at = ?1, updated_at = MAX(updated_at, ?1)
             WHERE id = ?2",
            params![deleted_at, id],
        )?;

        let payload = serde_json::to_string(&DeletePayload { deleted_at })?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Highlight,
            id,
            &book_id,
            OpKind::Delete,
            &payload,
            deleted_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(true)
    }

    /// Create a new note (attached to a highlight or standalone) and atomically append a sync op.
    ///
    /// If `note.id` is empty, a time-ordered UUIDv7 ID is generated.
    pub fn create_note(&mut self, note: &NoteRecord) -> Result<NoteRecord> {
        if note.deleted_at.is_some() {
            return Err(StoreError::InvalidInput(
                "cannot create a soft-deleted note; use delete_note instead".into(),
            ));
        }
        let explicit_id = !note.id.trim().is_empty();
        let mut record = note.clone();
        if !explicit_id {
            record.id = Uuid::now_v7().to_string();
        }
        validate_note_record(&record)?;

        let mut next_clock = self.clock.clone();
        let payload = serde_json::to_string(&record)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active_book_exists_tx(&tx, &record.book_id)? {
            return Err(StoreError::NotFound {
                entity: "book",
                id: record.book_id.clone(),
            });
        }
        if explicit_id {
            let row_is_deleted: bool = tx
                .prepare_cached("SELECT 1 FROM notes WHERE id = ?1 AND deleted_at IS NOT NULL")?
                .query_row(params![record.id], |row| row.get::<_, i32>(0))
                .optional()?
                .is_some();
            if row_is_deleted || has_delete_op_tx(&tx, EntityType::Note, &record.id)? {
                return Err(StoreError::InvalidInput(format!(
                    "cannot resurrect deleted note '{}'",
                    record.id
                )));
            }
        }

        upsert_note_row(&tx, &record)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Note,
            &record.id,
            &record.book_id,
            OpKind::Upsert,
            &payload,
            created_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(record)
    }

    /// Update an existing active note and atomically append a sync operation.
    pub fn update_note(&mut self, note: &NoteRecord) -> Result<NoteRecord> {
        let mut record = note.clone();
        record.deleted_at = None;
        validate_note_record(&record)?;

        let mut next_clock = self.clock.clone();
        let payload = serde_json::to_string(&record)?;
        let created_at = now_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing_book_id: Option<String> = tx
            .prepare_cached("SELECT book_id FROM notes WHERE id = ?1 AND deleted_at IS NULL")?
            .query_row(params![record.id], |row| row.get(0))
            .optional()?;
        let Some(existing_book_id) = existing_book_id else {
            return Err(StoreError::NotFound {
                entity: "note",
                id: record.id.clone(),
            });
        };
        if existing_book_id != record.book_id {
            return Err(StoreError::InvalidInput(
                "cannot move note to a different book_id".into(),
            ));
        }

        upsert_note_row(&tx, &record)?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Note,
            &record.id,
            &record.book_id,
            OpKind::Upsert,
            &payload,
            created_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(record)
    }

    /// Fetch an active (non-deleted) note by ID.
    pub fn get_note(&self, id: &str) -> Result<Option<NoteRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, book_id, highlight_id, chapter_index, char_offset, cfi,
                    body, created_at, updated_at, deleted_at
             FROM notes
             WHERE id = ?1 AND deleted_at IS NULL",
        )?;
        stmt.query_row(params![id], row_to_note)
            .optional()
            .map_err(StoreError::from)
    }

    /// List all active (non-deleted) notes for a book ordered by creation time.
    pub fn list_notes(&self, book_id: &str) -> Result<Vec<NoteRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, book_id, highlight_id, chapter_index, char_offset, cfi,
                    body, created_at, updated_at, deleted_at
             FROM notes
             WHERE book_id = ?1 AND deleted_at IS NULL
             ORDER BY created_at ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![book_id], row_to_note)?;
        let mut notes = Vec::new();
        for row in rows {
            notes.push(row?);
        }
        Ok(notes)
    }

    /// Soft-delete a note (tombstone) and atomically append a delete sync operation.
    pub fn delete_note(&mut self, id: &str) -> Result<bool> {
        let mut next_clock = self.clock.clone();
        let deleted_at = now_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        let book_id: Option<String> = tx
            .prepare_cached("SELECT book_id FROM notes WHERE id = ?1 AND deleted_at IS NULL")?
            .query_row(params![id], |row| row.get(0))
            .optional()?;
        let Some(book_id) = book_id else {
            tx.commit()?;
            return Ok(false);
        };

        tx.execute(
            "UPDATE notes
             SET deleted_at = ?1, updated_at = MAX(updated_at, ?1)
             WHERE id = ?2",
            params![deleted_at, id],
        )?;

        let payload = serde_json::to_string(&DeletePayload { deleted_at })?;
        record_local_op_tx(
            &tx,
            &mut next_clock,
            EntityType::Note,
            id,
            &book_id,
            OpKind::Delete,
            &payload,
            deleted_at,
        )?;
        tx.commit()?;

        self.clock = next_clock;
        Ok(true)
    }
}

pub(crate) fn validate_reading_progress(progress: &ReadingProgress) -> Result<()> {
    if progress.book_id.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "reading progress book_id cannot be empty".into(),
        ));
    }
    if !progress.percentage.is_finite() || !(0.0..=1.0).contains(&progress.percentage) {
        return Err(StoreError::InvalidInput(format!(
            "reading progress percentage must be finite and within 0.0..=1.0, got {}",
            progress.percentage
        )));
    }
    Ok(())
}

pub(crate) fn validate_highlight_anchor(anchor: &HighlightAnchor) -> Result<()> {
    if anchor.start.cmp_position(&anchor.end) == Ordering::Greater {
        return Err(StoreError::InvalidInput(
            "highlight anchor start position cannot be after end position".into(),
        ));
    }
    Ok(())
}

pub(crate) fn validate_highlight_record(highlight: &HighlightRecord) -> Result<()> {
    if highlight.id.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "highlight id cannot be empty".into(),
        ));
    }
    if highlight.book_id.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "highlight book_id cannot be empty".into(),
        ));
    }
    if highlight.color.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "highlight color cannot be empty".into(),
        ));
    }
    validate_highlight_anchor(&highlight.anchor)
}

pub(crate) fn validate_note_record(note: &NoteRecord) -> Result<()> {
    if note.id.trim().is_empty() {
        return Err(StoreError::InvalidInput("note id cannot be empty".into()));
    }
    if note.book_id.trim().is_empty() {
        return Err(StoreError::InvalidInput(
            "note book_id cannot be empty".into(),
        ));
    }
    Ok(())
}

pub(crate) fn upsert_reading_progress_row(
    tx: &Transaction<'_>,
    progress: &ReadingProgress,
) -> Result<()> {
    let mut stmt = tx.prepare_cached(
        "INSERT INTO reading_progress (
            book_id, chapter_index, char_offset, cfi, percentage, updated_at, edition,
            text_before, text_after
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
        ON CONFLICT(book_id) DO UPDATE SET
            chapter_index = excluded.chapter_index,
            char_offset = excluded.char_offset,
            cfi = excluded.cfi,
            percentage = excluded.percentage,
            updated_at = excluded.updated_at,
            edition = excluded.edition,
            text_before = excluded.text_before,
            text_after = excluded.text_after",
    )?;
    stmt.execute(params![
        progress.book_id,
        i64::from(progress.locator.chapter_index),
        i64::from(progress.locator.char_offset),
        progress.locator.cfi,
        progress.percentage,
        progress.updated_at,
        progress.edition,
        progress.before,
        progress.after,
    ])?;
    Ok(())
}

pub(crate) fn upsert_highlight_row(tx: &Transaction<'_>, highlight: &HighlightRecord) -> Result<()> {
    let mut stmt = tx.prepare_cached(
        "INSERT INTO highlights (
            id, book_id,
            start_chapter_index, start_char_offset, start_cfi,
            end_chapter_index, end_char_offset, end_cfi,
            prefix, exact, suffix, color,
            created_at, updated_at, deleted_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
        ON CONFLICT(id) DO UPDATE SET
            book_id = excluded.book_id,
            start_chapter_index = excluded.start_chapter_index,
            start_char_offset = excluded.start_char_offset,
            start_cfi = excluded.start_cfi,
            end_chapter_index = excluded.end_chapter_index,
            end_char_offset = excluded.end_char_offset,
            end_cfi = excluded.end_cfi,
            prefix = excluded.prefix,
            exact = excluded.exact,
            suffix = excluded.suffix,
            color = excluded.color,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at,
            deleted_at = excluded.deleted_at",
    )?;
    stmt.execute(params![
        highlight.id,
        highlight.book_id,
        i64::from(highlight.anchor.start.chapter_index),
        i64::from(highlight.anchor.start.char_offset),
        highlight.anchor.start.cfi,
        i64::from(highlight.anchor.end.chapter_index),
        i64::from(highlight.anchor.end.char_offset),
        highlight.anchor.end.cfi,
        highlight.anchor.prefix,
        highlight.anchor.exact,
        highlight.anchor.suffix,
        highlight.color,
        highlight.created_at,
        highlight.updated_at,
        highlight.deleted_at,
    ])?;
    Ok(())
}

pub(crate) fn upsert_note_row(tx: &Transaction<'_>, note: &NoteRecord) -> Result<()> {
    let (chapter_index, char_offset, cfi) = match &note.locator {
        Some(loc) => (
            Some(i64::from(loc.chapter_index)),
            Some(i64::from(loc.char_offset)),
            loc.cfi.as_deref(),
        ),
        None => (None, None, None),
    };

    let mut stmt = tx.prepare_cached(
        "INSERT INTO notes (
            id, book_id, highlight_id, chapter_index, char_offset, cfi,
            body, created_at, updated_at, deleted_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
        ON CONFLICT(id) DO UPDATE SET
            book_id = excluded.book_id,
            highlight_id = excluded.highlight_id,
            chapter_index = excluded.chapter_index,
            char_offset = excluded.char_offset,
            cfi = excluded.cfi,
            body = excluded.body,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at,
            deleted_at = excluded.deleted_at",
    )?;
    stmt.execute(params![
        note.id,
        note.book_id,
        note.highlight_id,
        chapter_index,
        char_offset,
        cfi,
        note.body,
        note.created_at,
        note.updated_at,
        note.deleted_at,
    ])?;
    Ok(())
}

fn row_to_reading_progress(row: &Row<'_>) -> rusqlite::Result<ReadingProgress> {
    let chapter_index_raw: i64 = row.get(1)?;
    let char_offset_raw: i64 = row.get(2)?;
    Ok(ReadingProgress {
        book_id: row.get(0)?,
        locator: Locator {
            chapter_index: u32::try_from(chapter_index_raw).unwrap_or(0),
            char_offset: u32::try_from(char_offset_raw).unwrap_or(0),
            cfi: row.get(3)?,
        },
        percentage: row.get(4)?,
        updated_at: row.get(5)?,
        edition: row.get(6)?,
        before: row.get(7)?,
        after: row.get(8)?,
    })
}

fn row_to_highlight(row: &Row<'_>) -> rusqlite::Result<HighlightRecord> {
    let start_ch: i64 = row.get(2)?;
    let start_off: i64 = row.get(3)?;
    let end_ch: i64 = row.get(5)?;
    let end_off: i64 = row.get(6)?;

    Ok(HighlightRecord {
        id: row.get(0)?,
        book_id: row.get(1)?,
        anchor: HighlightAnchor {
            start: Locator {
                chapter_index: u32::try_from(start_ch).unwrap_or(0),
                char_offset: u32::try_from(start_off).unwrap_or(0),
                cfi: row.get(4)?,
            },
            end: Locator {
                chapter_index: u32::try_from(end_ch).unwrap_or(0),
                char_offset: u32::try_from(end_off).unwrap_or(0),
                cfi: row.get(7)?,
            },
            prefix: row.get(8)?,
            exact: row.get(9)?,
            suffix: row.get(10)?,
        },
        color: row.get(11)?,
        created_at: row.get(12)?,
        updated_at: row.get(13)?,
        deleted_at: row.get(14)?,
    })
}

fn row_to_note(row: &Row<'_>) -> rusqlite::Result<NoteRecord> {
    let chapter_index: Option<i64> = row.get(3)?;
    let char_offset: Option<i64> = row.get(4)?;
    let cfi: Option<String> = row.get(5)?;
    let locator = match (chapter_index, char_offset) {
        (Some(ch), Some(off)) => Some(Locator {
            chapter_index: u32::try_from(ch).unwrap_or(0),
            char_offset: u32::try_from(off).unwrap_or(0),
            cfi,
        }),
        _ => None,
    };

    Ok(NoteRecord {
        id: row.get(0)?,
        book_id: row.get(1)?,
        highlight_id: row.get(2)?,
        locator,
        body: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
        deleted_at: row.get(9)?,
    })
}
