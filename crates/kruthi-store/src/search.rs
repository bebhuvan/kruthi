use std::borrow::Borrow;

use rusqlite::{params, OptionalExtension, TransactionBehavior};

use crate::error::{Result, StoreError};
use crate::library::{active_book_exists_tx, clear_book_chunks_tx};
use crate::models::{Locator, SearchDocument, SearchHit};
use crate::schema::{from_search_form, to_search_form};
use crate::Store;

/// Target word count per FTS5 search chunk (~750 words keeps `snippet()` sub-millisecond).
pub const DEFAULT_CHUNK_TARGET_WORDS: usize = 750;

/// Secondary character cap to bound unspaced CJK text or adversarial single tokens.
pub const MAX_CHUNK_CHARS: usize = 6_000;

/// A single Unicode-safe text chunk with its exact 0-based `char` offset into chapter `plain_text`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextChunk<'a> {
    pub chunk_index: u32,
    /// Exact 0-based Unicode scalar (`char`) offset into `plain_text` (not UTF-8 byte offset).
    pub char_offset: u32,
    pub body: &'a str,
}

const SEARCH_SQL: &str = r#"
WITH top_hits AS MATERIALIZED (
    SELECT
        chapters_fts.rowid AS rowid,
        c.book_id,
        c.chapter_index,
        c.char_offset,
        c.title,
        bm25(chapters_fts, 2.0, 1.0, 0.0, 0.0) AS rank
    FROM chapters_fts
    JOIN chapter_chunks AS c ON c.rowid = chapters_fts.rowid
    JOIN books AS b ON b.id = c.book_id
    WHERE chapters_fts MATCH ?1
      AND b.deleted_at IS NULL
      AND (?2 IS NULL OR c.book_id = ?2)
      AND (?3 IS NULL OR c.chapter_index <= ?3)
    ORDER BY rank ASC
    LIMIT ?4
)
SELECT
    t.book_id,
    t.chapter_index,
    t.char_offset,
    t.title,
    snippet(chapters_fts, -1, '[', ']', '...', 24) AS snippet,
    t.rank
FROM top_hits AS t
CROSS JOIN chapters_fts ON chapters_fts.rowid = t.rowid
WHERE chapters_fts MATCH ?1
ORDER BY t.rank ASC
"#;

/// Split chapter `plain_text` into ~`target_words`-word chunks on paragraph/whitespace boundaries
/// with a secondary [`MAX_CHUNK_CHARS`] cap and exact 0-based Unicode `char` offsets.
pub fn chunk_plain_text(plain_text: &str, target_words: usize) -> Vec<TextChunk<'_>> {
    let target_words = target_words.max(1);
    let para_soft_threshold = (target_words / 5) * 4 + ((target_words % 5) * 4) / 5;

    let mut chunks = Vec::new();
    let mut chunk_start_byte: Option<usize> = None;
    let mut chunk_start_char: usize = 0;
    let mut last_non_ws_end_byte: usize = 0;
    let mut words_in_chunk: usize = 0;
    let mut in_word = false;

    for (char_pos, (byte_idx, ch)) in plain_text.char_indices().enumerate() {
        if ch.is_whitespace() {
            if in_word {
                in_word = false;
                last_non_ws_end_byte = byte_idx;

                let at_word_limit = words_in_chunk >= target_words;
                let at_para_boundary = ch == '\n' && words_in_chunk >= para_soft_threshold;

                if at_word_limit || at_para_boundary {
                    if let Some(start_byte) = chunk_start_byte.take() {
                        chunks.push(TextChunk {
                            chunk_index: chunks.len() as u32,
                            char_offset: chunk_start_char as u32,
                            body: &plain_text[start_byte..last_non_ws_end_byte],
                        });
                    }
                    words_in_chunk = 0;
                }
            }
        } else {
            if let Some(start_byte) = chunk_start_byte {
                if char_pos - chunk_start_char >= MAX_CHUNK_CHARS {
                    let end_byte = if in_word {
                        byte_idx
                    } else {
                        last_non_ws_end_byte
                    };
                    if start_byte < end_byte {
                        chunks.push(TextChunk {
                            chunk_index: chunks.len() as u32,
                            char_offset: chunk_start_char as u32,
                            body: &plain_text[start_byte..end_byte],
                        });
                    }
                    chunk_start_byte = Some(byte_idx);
                    chunk_start_char = char_pos;
                    last_non_ws_end_byte = byte_idx + ch.len_utf8();
                    words_in_chunk = 1;
                    in_word = true;
                    continue;
                }
            }

            if chunk_start_byte.is_none() {
                chunk_start_byte = Some(byte_idx);
                chunk_start_char = char_pos;
            }
            if !in_word {
                words_in_chunk += 1;
                in_word = true;
            }
            last_non_ws_end_byte = byte_idx + ch.len_utf8();
        }
    }

    if let Some(start_byte) = chunk_start_byte {
        let end_byte = if in_word {
            plain_text.len()
        } else {
            last_non_ws_end_byte
        };
        if start_byte < end_byte {
            chunks.push(TextChunk {
                chunk_index: chunks.len() as u32,
                char_offset: chunk_start_char as u32,
                body: &plain_text[start_byte..end_byte],
            });
        }
    }

    chunks
}

/// Maximum number of unique terms emitted by [`escape_fts5_query`].
///
/// Bounding term count and deduplicating repeated tokens prevents quadratic FTS5
/// query planning/execution DoS on adversarial inputs while preserving all
/// legitimate user searches.
pub const MAX_FTS5_QUERY_TERMS: usize = 64;

/// Convert arbitrary user text into a guaranteed-valid FTS5 `MATCH` expression.
///
/// Supports safe trailing `*` prefix matching (e.g. `archipel*` -> `"archipel"*`),
/// quotes reserved FTS5 operators (`AND`, `OR`, `NOT`, `NEAR`) and punctuation,
/// deduplicates repeated terms preserving first-seen order, caps the query at
/// [`MAX_FTS5_QUERY_TERMS`] unique terms, and returns `None` when no searchable
/// alphanumeric terms exist.
pub fn escape_fts5_query(raw: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    for part in raw.split(|c: char| c.is_whitespace() || c == '"' || c == '\0') {
        if part.is_empty() {
            continue;
        }
        let (core, is_prefix) = match part.strip_suffix('*') {
            Some(prefix) if prefix.chars().any(char::is_alphanumeric) => (prefix, true),
            _ => (part, false),
        };
        if !core.chars().any(char::is_alphanumeric) {
            continue;
        }
        let formatted = if is_prefix {
            format!("\"{core}\"*")
        } else {
            format!("\"{core}\"")
        };
        if !terms.contains(&formatted) {
            terms.push(formatted);
            if terms.len() >= MAX_FTS5_QUERY_TERMS {
                break;
            }
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
}

impl Store {
    /// Up to `max_chars` of indexed text on each side of a position, as `(before, after)`.
    ///
    /// Returns `None` if the chapter is not indexed. The text can be shorter than
    /// asked for, because it comes from a single search chunk.
    pub fn indexed_text_around(
        &self,
        book_id: &str,
        position: &Locator,
        max_chars: usize,
    ) -> Result<Option<(String, String)>> {
        let chunk: Option<(u32, String)> = self
            .conn
            .prepare_cached(
                "SELECT char_offset, body FROM chapter_chunks
                 WHERE book_id = ?1 AND chapter_index = ?2 AND char_offset <= MAX(?3, (
                     -- Whitespace at the start of a chapter is not stored.
                     SELECT MIN(char_offset) FROM chapter_chunks
                     WHERE book_id = ?1 AND chapter_index = ?2))
                 ORDER BY char_offset DESC LIMIT 1",
            )?
            .query_row(
                params![book_id, position.chapter_index, position.char_offset],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(chunk.map(|(chunk_start, body)| {
            let at = position.char_offset.saturating_sub(chunk_start) as usize;
            // Whitespace between chunks is not stored, so a position there is clamped.
            let split = body.char_indices().nth(at).map_or(body.len(), |(byte, _)| byte);
            let (before, after) = body.split_at(split);
            let skipped = before.chars().count().saturating_sub(max_chars);
            (
                before.chars().skip(skipped).collect(),
                after.chars().take(max_chars).collect(),
            )
        }))
    }

    /// Whether this device has a search index for the book.
    pub fn is_indexed(&self, book_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .prepare_cached("SELECT EXISTS (SELECT 1 FROM chapter_chunks WHERE book_id = ?1)")?
            .query_row(params![book_id], |row| row.get(0))?)
    }

    /// Remove a book from the search index.
    pub fn clear_index(&mut self, book_id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        clear_book_chunks_tx(&tx, book_id)?;
        tx.commit()?;
        Ok(())
    }

    /// Index (or re-index) all chapters of a book into `chapter_chunks` and `chapters_fts`.
    ///
    /// Runs in a single `BEGIN IMMEDIATE` transaction, clears previous chunks via explicit
    /// `DELETE`, inserts ~750-word chunks, and runs `chapters_fts` `optimize` at the end.
    /// Returns the total number of indexed chunks.
    pub fn index_book_chapters(&mut self, book_id: &str, docs: &[SearchDocument]) -> Result<u32> {
        self.index_book_chapters_iter(book_id, docs.iter())
    }

    /// Streaming variant of [`Store::index_book_chapters`] that avoids buffering all
    /// chapter plain-text documents in memory simultaneously.
    pub fn index_book_chapters_iter<I, D>(&mut self, book_id: &str, docs: I) -> Result<u32>
    where
        I: IntoIterator<Item = D>,
        D: Borrow<SearchDocument>,
    {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;

        if !active_book_exists_tx(&tx, book_id)? {
            return Err(StoreError::NotFound {
                entity: "book",
                id: book_id.to_string(),
            });
        }

        clear_book_chunks_tx(&tx, book_id)?;

        let mut inserted: u32 = 0;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO chapter_chunks (
                    book_id, chapter_index, chunk_index, char_offset, title, body
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;

            for item in docs {
                let doc = item.borrow();
                let title = doc.title.as_deref().unwrap_or("");
                let chunks = chunk_plain_text(&doc.plain_text, DEFAULT_CHUNK_TARGET_WORDS);

                if chunks.is_empty() {
                    if !title.trim().is_empty() {
                        stmt.execute(params![
                            book_id,
                            i64::from(doc.chapter_index),
                            0_i64,
                            0_i64,
                            title,
                            "",
                        ])?;
                        inserted = inserted.saturating_add(1);
                    }
                } else {
                    for chunk in chunks {
                        stmt.execute(params![
                            book_id,
                            i64::from(doc.chapter_index),
                            i64::from(chunk.chunk_index),
                            i64::from(chunk.char_offset),
                            title,
                            chunk.body,
                        ])?;
                        inserted = inserted.saturating_add(1);
                    }
                }
            }
        }

        tx.execute("INSERT INTO chapters_fts(chapters_fts) VALUES('optimize')", [])?;
        tx.commit()?;
        Ok(inserted)
    }

    /// Full-text search across indexed books using safe FTS5 query escaping.
    ///
    /// - `book_id`: optionally restrict results to a single book.
    /// - `max_chapter`: optional inclusive spoiler boundary (`chapter_index <= max_chapter`).
    /// - `limit`: maximum number of ranked hits to return (`0` returns empty immediately).
    pub fn search(
        &self,
        query: &str,
        book_id: Option<&str>,
        max_chapter: Option<u32>,
        limit: u32,
    ) -> Result<Vec<SearchHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(escaped) = escape_fts5_query(&to_search_form(query)) else {
            return Ok(Vec::new());
        };
        self.execute_fts_search(&escaped, book_id, max_chapter, limit, false)
    }

    /// Full-text search passing `raw_query` directly to FTS5 `MATCH` for advanced queries
    /// (boolean `AND`/`OR`/`NOT`, `NEAR(...)`, phrase queries, column filters).
    ///
    /// Returns [`StoreError::InvalidSearchQuery`] if FTS5 rejects the query syntax.
    pub fn search_raw_fts(
        &self,
        raw_query: &str,
        book_id: Option<&str>,
        max_chapter: Option<u32>,
        limit: u32,
    ) -> Result<Vec<SearchHit>> {
        if limit == 0 || raw_query.trim().is_empty() {
            return Ok(Vec::new());
        }
        self.execute_fts_search(&to_search_form(raw_query), book_id, max_chapter, limit, true)
    }

    fn execute_fts_search(
        &self,
        fts_query: &str,
        book_id: Option<&str>,
        max_chapter: Option<u32>,
        limit: u32,
        map_syntax_errors: bool,
    ) -> Result<Vec<SearchHit>> {
        let mut stmt = self.conn.prepare_cached(SEARCH_SQL)?;
        let max_chapter_i64 = max_chapter.map(i64::from);
        let limit_i64 = i64::from(limit);

        let rows_result = stmt.query_map(
            params![fts_query, book_id, max_chapter_i64, limit_i64],
            |row| {
                let chapter_index_raw: i64 = row.get(1)?;
                let char_offset_raw: i64 = row.get(2)?;
                Ok(SearchHit {
                    book_id: row.get(0)?,
                    chapter_index: u32::try_from(chapter_index_raw).unwrap_or(0),
                    char_offset: u32::try_from(char_offset_raw).unwrap_or(0),
                    title: row.get(3)?,
                    snippet: from_search_form(row.get(4)?),
                    rank: row.get(5)?,
                })
            },
        );

        let rows = match rows_result {
            Ok(rows) => rows,
            Err(err) => return Err(classify_fts_error(err, map_syntax_errors)),
        };

        let mut hits = Vec::new();
        for row in rows {
            match row {
                Ok(hit) => hits.push(hit),
                Err(err) => return Err(classify_fts_error(err, map_syntax_errors)),
            }
        }
        Ok(hits)
    }
}

fn classify_fts_error(err: rusqlite::Error, map_syntax_errors: bool) -> StoreError {
    if map_syntax_errors {
        let msg = err.to_string();
        if msg.contains("fts5:")
            || msg.contains("syntax error")
            || msg.contains("unterminated string")
            || msg.contains("no such column")
            || msg.contains("malformed MATCH")
        {
            return StoreError::InvalidSearchQuery(msg);
        }
    }
    StoreError::Sqlite(err)
}
