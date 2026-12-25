//! Deciding whether a book being opened is already in the library.

use rusqlite::{params, OptionalExtension};

use crate::error::{Result, StoreError};
use crate::library::{row_to_book, BOOK_COLUMNS};
use crate::models::BookRecord;
use crate::sync::book_is_deleted;
use crate::Store;

/// What is known about a book file before it has a library record.
#[derive(Debug, Clone, Copy)]
pub struct BookIdentity<'a> {
    /// Hash of the book's contents, stored as [`BookRecord::file_hash`].
    pub fingerprint: &'a str,
    /// Publisher identifier. Only a hint: unrelated books often share one.
    pub identifier: Option<&'a str>,
    pub title: &'a str,
    pub authors: &'a [String],
    /// ID that earlier versions gave to a book without an identifier.
    pub legacy_path_id: Option<&'a str>,
}

impl Store {
    /// Find the library record for a book, including one that was deleted.
    ///
    /// 1. The same contents always mean the same book, wherever the file is.
    /// 2. Otherwise the same identifier, title, and authors mean another edition.
    /// 3. Otherwise a record that an earlier version made for this path is reused.
    ///
    /// When in doubt the books are kept apart: a duplicate entry is easy to fix,
    /// while merging two books mixes up their highlights.
    pub fn find_same_book(&self, identity: &BookIdentity<'_>) -> Result<Option<BookRecord>> {
        const PREFER_ACTIVE: &str =
            "ORDER BY deleted_at IS NOT NULL, COALESCE(last_opened_at, 0) DESC, id";

        let by_contents = self
            .conn
            .prepare_cached(&format!(
                "SELECT {BOOK_COLUMNS} FROM books WHERE file_hash = ?1 OR opened_edition = ?1 OR id = ?1
                 {PREFER_ACTIVE} LIMIT 1"
            ))?
            .query_row(params![identity.fingerprint], row_to_book)
            .optional()?;
        if by_contents.is_some() {
            return Ok(by_contents);
        }

        let same_work = |book: &BookRecord| {
            let title = normalize(identity.title);
            let same_title = if title.is_empty() {
                // Earlier versions saved the ID as the title of an untitled book.
                book.file_hash.is_none() && book.title == book.id
            } else {
                normalize(&book.title) == title
            };
            same_title
                && book.authors.len() == identity.authors.len()
                && book
                    .authors
                    .iter()
                    .zip(identity.authors)
                    .all(|(a, b)| normalize(a) == normalize(b))
        };

        if let Some(identifier) = identity.identifier.filter(|id| !id.trim().is_empty()) {
            let mut stmt = self.conn.prepare_cached(&format!(
                "SELECT {BOOK_COLUMNS} FROM books WHERE identifier = ?1 {PREFER_ACTIVE}"
            ))?;
            for book in stmt.query_map(params![identifier], row_to_book)? {
                let book = book?;
                // With neither a title nor an author, a shared identifier proves nothing.
                let is_named = !normalize(identity.title).is_empty() || !book.authors.is_empty();
                if is_named && same_work(&book) {
                    return Ok(Some(book));
                }
            }
        }

        if let Some(path_id) = identity.legacy_path_id {
            let book = self.find_book(path_id)?;
            return Ok(book.filter(|b| b.file_hash.is_none() && same_work(b)));
        }
        Ok(None)
    }

    /// Fetch a book by ID even if it was deleted.
    pub fn find_book(&self, book_id: &str) -> Result<Option<BookRecord>> {
        self.conn
            .prepare_cached(&format!("SELECT {BOOK_COLUMNS} FROM books WHERE id = ?1"))?
            .query_row(params![book_id], row_to_book)
            .optional()
            .map_err(StoreError::from)
    }

    /// Whether a book was deleted, even if only the deletion was synced to this
    /// device and there is no record of the book itself.
    pub fn is_book_deleted(&self, book_id: &str) -> Result<bool> {
        book_is_deleted(&self.conn, book_id)
    }

    /// Fingerprint of the file last opened on this device. Unlike
    /// [`BookRecord::file_hash`] it is never synced.
    pub fn opened_edition(&self, book_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT opened_edition FROM books WHERE id = ?1")?
            .query_row(params![book_id], |row| row.get(0))
            .optional()?
            .flatten())
    }

    /// Record which file was opened, once the search index of any other is cleared.
    pub fn set_opened_edition(&mut self, book_id: &str, edition: Option<&str>) -> Result<()> {
        self.conn
            .prepare_cached("UPDATE books SET opened_edition = ?2 WHERE id = ?1")?
            .execute(params![book_id, edition])?;
        Ok(())
    }
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}
