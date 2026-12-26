use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior};

use crate::error::{Result, StoreError};

/// Current SQLite schema version stored in `PRAGMA user_version`.
pub const CURRENT_SCHEMA_VERSION: i32 = 5;

const PRAGMAS_SQL: &str = r#"
PRAGMA busy_timeout = 5000;
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA temp_store = MEMORY;
PRAGMA cache_size = -8000;
"#;

const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS store_meta (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS books (
    id             TEXT PRIMARY KEY NOT NULL,
    title          TEXT NOT NULL,
    authors        TEXT NOT NULL DEFAULT '[]',
    language       TEXT,
    publisher      TEXT,
    identifier     TEXT,
    format         TEXT NOT NULL DEFAULT 'epub',
    file_path      TEXT,
    file_hash      TEXT,
    chapter_count  INTEGER NOT NULL DEFAULT 0,
    word_count     INTEGER NOT NULL DEFAULT 0,
    added_at       INTEGER NOT NULL,
    last_opened_at INTEGER,
    updated_at     INTEGER NOT NULL,
    deleted_at     INTEGER
);

CREATE INDEX IF NOT EXISTS idx_books_active_opened
    ON books(last_opened_at DESC, added_at DESC)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_books_file_hash
    ON books(file_hash)
    WHERE file_hash IS NOT NULL AND deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_books_identifier
    ON books(identifier)
    WHERE identifier IS NOT NULL;

CREATE TABLE IF NOT EXISTS chapter_chunks (
    rowid         INTEGER PRIMARY KEY,
    book_id       TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    chapter_index INTEGER NOT NULL,
    chunk_index   INTEGER NOT NULL,
    char_offset   INTEGER NOT NULL,
    title         TEXT NOT NULL DEFAULT '',
    body          TEXT NOT NULL,
    UNIQUE(book_id, chapter_index, chunk_index)
);

CREATE INDEX IF NOT EXISTS idx_chapter_chunks_book_chapter
    ON chapter_chunks(book_id, chapter_index);

CREATE VIRTUAL TABLE IF NOT EXISTS chapters_fts USING fts5(
    title,
    body,
    book_id UNINDEXED,
    chapter_index UNINDEXED,
    content='chapter_chunks',
    content_rowid='rowid',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TRIGGER IF NOT EXISTS chapter_chunks_ai
AFTER INSERT ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(rowid, title, body, book_id, chapter_index)
    VALUES (new.rowid, new.title, new.body, new.book_id, new.chapter_index);
END;

CREATE TRIGGER IF NOT EXISTS chapter_chunks_ad
AFTER DELETE ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(chapters_fts, rowid, title, body, book_id, chapter_index)
    VALUES ('delete', old.rowid, old.title, old.body, old.book_id, old.chapter_index);
END;

CREATE TRIGGER IF NOT EXISTS chapter_chunks_au
AFTER UPDATE ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(chapters_fts, rowid, title, body, book_id, chapter_index)
    VALUES ('delete', old.rowid, old.title, old.body, old.book_id, old.chapter_index);
    INSERT INTO chapters_fts(rowid, title, body, book_id, chapter_index)
    VALUES (new.rowid, new.title, new.body, new.book_id, new.chapter_index);
END;

CREATE TABLE IF NOT EXISTS reading_progress (
    book_id       TEXT PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,
    chapter_index INTEGER NOT NULL,
    char_offset   INTEGER NOT NULL,
    cfi           TEXT,
    percentage    REAL NOT NULL,
    updated_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS highlights (
    id                  TEXT PRIMARY KEY NOT NULL,
    book_id             TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    start_chapter_index INTEGER NOT NULL,
    start_char_offset   INTEGER NOT NULL,
    start_cfi           TEXT,
    end_chapter_index   INTEGER NOT NULL,
    end_char_offset     INTEGER NOT NULL,
    end_cfi             TEXT,
    prefix              TEXT NOT NULL,
    exact               TEXT NOT NULL,
    suffix              TEXT NOT NULL,
    color               TEXT NOT NULL,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    deleted_at          INTEGER
);

CREATE INDEX IF NOT EXISTS idx_highlights_book
    ON highlights (book_id, start_chapter_index, start_char_offset)
    WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS notes (
    id            TEXT PRIMARY KEY NOT NULL,
    book_id       TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    highlight_id  TEXT,
    chapter_index INTEGER,
    char_offset   INTEGER,
    cfi           TEXT,
    body          TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    updated_at    INTEGER NOT NULL,
    deleted_at    INTEGER
);

CREATE INDEX IF NOT EXISTS idx_notes_book
    ON notes (book_id, created_at)
    WHERE deleted_at IS NULL;

CREATE INDEX IF NOT EXISTS idx_notes_highlight
    ON notes (highlight_id)
    WHERE highlight_id IS NOT NULL AND deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS sync_ops (
    op_id       TEXT PRIMARY KEY NOT NULL,
    hlc_ts      TEXT NOT NULL,
    device_id   TEXT NOT NULL,
    entity_type TEXT NOT NULL,
    entity_id   TEXT NOT NULL,
    book_id     TEXT NOT NULL,
    op_kind     TEXT NOT NULL,
    payload     TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_sync_ops_hlc
    ON sync_ops (hlc_ts ASC, op_id ASC);

CREATE INDEX IF NOT EXISTS idx_sync_ops_entity
    ON sync_ops (entity_type, entity_id, hlc_ts DESC, op_id DESC);

CREATE INDEX IF NOT EXISTS idx_sync_ops_book
    ON sync_ops (book_id, hlc_ts ASC, op_id ASC);
"#;

/// Text positions only make sense in the edition they were taken from. A device can
/// hold a different edition from the one synced in `books.file_hash`.
const MIGRATION_V2_SQL: &str = r#"
-- Fingerprint of the file last opened on this device, which the search index
-- belongs to. Never synced.
ALTER TABLE books ADD COLUMN opened_edition TEXT;
-- Fingerprint of the file that the position refers to.
ALTER TABLE reading_progress ADD COLUMN edition TEXT;
"#;

/// How a person arranged their books. Kept apart from `books`, whose rows are rewritten from
/// the file and from other devices.
const MIGRATION_V4_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS shelves (
    id       TEXT PRIMARY KEY NOT NULL,
    name     TEXT NOT NULL,
    position INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS book_cards (
    book_id  TEXT PRIMARY KEY NOT NULL REFERENCES books(id) ON DELETE CASCADE,
    shelf_id TEXT REFERENCES shelves(id) ON DELETE SET NULL,
    title    TEXT,
    author   TEXT,
    cover    TEXT,
    opening  TEXT
);
"#;

/// Some text around the reading position, to find it again in a corrected file.
const MIGRATION_V5_SQL: &str = r#"
ALTER TABLE reading_progress ADD COLUMN text_before TEXT NOT NULL DEFAULT '';
ALTER TABLE reading_progress ADD COLUMN text_after TEXT NOT NULL DEFAULT '';
"#;

/// By default the search index splits words at vowel signs, which are most of the marks in
/// Kannada and other Indic scripts, so that ಕೂತು was found in ಕೃತಿ. Count marks as letters.
///
/// The index reads the text through a view, which writes each word in one way (see
/// [`SEARCH_FORMS`]). The text itself, and so every position in it, stays as it was.
fn migration_v3_sql() -> String {
    let form = |column: &str| {
        SEARCH_FORMS.iter().fold(column.to_string(), |sql, (from, to)| {
            format!("replace({sql}, '{from}', '{to}')")
        })
    };
    format!(
        r#"
DROP TRIGGER IF EXISTS chapter_chunks_ai;
DROP TRIGGER IF EXISTS chapter_chunks_ad;
DROP TRIGGER IF EXISTS chapter_chunks_au;
DROP TRIGGER IF EXISTS chapter_chunks_bd;
DROP TRIGGER IF EXISTS chapter_chunks_bu;
DROP TABLE IF EXISTS chapters_fts;
DROP VIEW IF EXISTS search_text;

CREATE VIEW search_text AS
SELECT rowid, {title} AS title, {body} AS body, book_id, chapter_index FROM chapter_chunks;

CREATE VIRTUAL TABLE chapters_fts USING fts5(
    title,
    body,
    book_id UNINDEXED,
    chapter_index UNINDEXED,
    content='search_text',
    content_rowid='rowid',
    tokenize="unicode61 remove_diacritics 2 categories 'L* N* Co Mn Mc'"
);

CREATE TRIGGER chapter_chunks_ai AFTER INSERT ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(rowid, title, body, book_id, chapter_index)
    SELECT rowid, title, body, book_id, chapter_index FROM search_text WHERE rowid = new.rowid;
END;

-- The index must be told what the row held, so this runs while it is still there.
CREATE TRIGGER chapter_chunks_bd BEFORE DELETE ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(chapters_fts, rowid, title, body, book_id, chapter_index)
    SELECT 'delete', rowid, title, body, book_id, chapter_index
    FROM search_text WHERE rowid = old.rowid;
END;

CREATE TRIGGER chapter_chunks_bu BEFORE UPDATE ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(chapters_fts, rowid, title, body, book_id, chapter_index)
    SELECT 'delete', rowid, title, body, book_id, chapter_index
    FROM search_text WHERE rowid = old.rowid;
END;

CREATE TRIGGER chapter_chunks_au AFTER UPDATE ON chapter_chunks BEGIN
    INSERT INTO chapters_fts(rowid, title, body, book_id, chapter_index)
    SELECT rowid, title, body, book_id, chapter_index FROM search_text WHERE rowid = new.rowid;
END;

INSERT INTO chapters_fts(chapters_fts) VALUES ('rebuild');
"#,
        title = form("title"),
        body = form("body"),
    )
}

/// Stand for joiners in the index. They are accents, which the index leaves out of words,
/// whereas it would split a word at a joiner. Hardly any text uses these two.
const ZWNJ_MARK: char = '\u{032E}';
const ZWJ_MARK: char = '\u{032D}';

/// Replacements, in order, that give words that look the same the same form for searching.
///
/// Libraries keep the version they were made with, so a change needs a new schema version.
const SEARCH_FORMS: &[(&str, &str)] = &[
    // Soft hyphen, word joiner and byte order mark.
    ("\u{00AD}", ""),
    ("\u{2060}", ""),
    ("\u{FEFF}", ""),
    ("\u{200C}", "\u{032E}"),
    ("\u{200D}", "\u{032D}"),
    // Kannada vowel signs that can also be typed in parts.
    ("\u{0CC6}\u{0CC2}", "\u{0CCA}"),
    ("\u{0CCA}\u{0CD5}", "\u{0CCB}"),
    ("\u{0CC6}\u{0CD5}", "\u{0CC7}"),
    ("\u{0CC6}\u{0CD6}", "\u{0CC8}"),
    ("\u{0CBF}\u{0CD5}", "\u{0CC0}"),
];

/// Write a search query as the index writes its words.
pub(crate) fn to_search_form(query: &str) -> String {
    if query.is_ascii() {
        return query.to_string();
    }
    SEARCH_FORMS.iter().fold(query.to_string(), |text, (from, to)| text.replace(from, to))
}

/// Put joiners back in text from the index, so that it is drawn correctly.
pub(crate) fn from_search_form(text: String) -> String {
    if text.contains([ZWNJ_MARK, ZWJ_MARK]) {
        text.replace(ZWNJ_MARK, "\u{200C}").replace(ZWJ_MARK, "\u{200D}")
    } else {
        text
    }
}

/// How long to wait for another process that is changing the library to this version.
const MAX_MIGRATION_WAIT: Duration = Duration::from_secs(120);

/// Apply connection-level SQLite pragmas outside any transaction.
pub(crate) fn apply_pragmas(conn: &Connection) -> Result<()> {
    // SQLite does not wait for `busy_timeout` when several connections turn on WAL mode in
    // a new database at once, so wait here.
    let mut tries_left = 100;
    loop {
        match conn.execute_batch(PRAGMAS_SQL) {
            Err(err)
                if tries_left > 0
                    && err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) =>
            {
                tries_left -= 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            result => return Ok(result?),
        }
    }
}

/// Query current `PRAGMA user_version`.
pub(crate) fn read_schema_version(conn: &Connection) -> Result<i32> {
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok(version)
}

/// Run transactional `PRAGMA user_version` migrations up to [`CURRENT_SCHEMA_VERSION`].
///
/// Fails closed with [`StoreError::UnsupportedSchemaVersion`] if the database was created
/// by a newer schema version.
pub(crate) fn migrate(conn: &mut Connection) -> Result<i32> {
    let version = read_schema_version(conn)?;
    if version > CURRENT_SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchemaVersion {
            found: version,
            supported: CURRENT_SCHEMA_VERSION,
        });
    }
    if version == CURRENT_SCHEMA_VERSION {
        return Ok(version);
    }

    // Another process may be rebuilding the search index, which can take longer than
    // `busy_timeout` in a large library.
    let started = Instant::now();
    let tx = loop {
        match Transaction::new_unchecked(conn, TransactionBehavior::Immediate) {
            Err(err)
                if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && started.elapsed() < MAX_MIGRATION_WAIT => {}
            result => break result?,
        }
    };
    // Another process may have migrated while this one waited for the lock.
    let version = read_schema_version(&tx)?;
    if version >= CURRENT_SCHEMA_VERSION {
        drop(tx);
        return migrate(conn);
    }
    if version < 1 {
        tx.execute_batch(MIGRATION_V1_SQL)?;
    }
    if version < 2 {
        tx.execute_batch(MIGRATION_V2_SQL)?;
    }
    if version < 3 {
        tx.execute_batch(&migration_v3_sql())?;
    }
    if version < 4 {
        tx.execute_batch(MIGRATION_V4_SQL)?;
    }
    if version < 5 {
        tx.execute_batch(MIGRATION_V5_SQL)?;
    }
    tx.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(CURRENT_SCHEMA_VERSION)
}
