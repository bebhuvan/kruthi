use std::cmp::Ordering;
use std::path::PathBuf;
use std::time::Instant;

use uuid::Uuid;
use kruthi_store::{
    chunk_plain_text, escape_fts5_query, BookRecord, EntityType, HighlightAnchor, HighlightRecord,
    HlcClock, HlcTimestamp, Locator, NoteRecord, OpKind, ReadingProgress, SearchDocument, Store,
    StoreError, SyncOp, CURRENT_SCHEMA_VERSION, MAX_CHUNK_CHARS,
};

struct TempDb {
    path: PathBuf,
}

impl TempDb {
    fn new(label: &str) -> Self {
        let filename = format!("kruthi_store_test_{label}_{}.db", Uuid::now_v7());
        Self {
            path: std::env::temp_dir().join(filename),
        }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let wal = PathBuf::from(format!("{}-wal", self.path.display()));
        let shm = PathBuf::from(format!("{}-shm", self.path.display()));
        let _ = std::fs::remove_file(wal);
        let _ = std::fs::remove_file(shm);
    }
}

fn sample_book(id: &str, title: &str, now_ms: i64) -> BookRecord {
    let mut b = BookRecord::new(id, title, now_ms);
    b.authors = vec!["Ada Lovelace".into()];
    b.language = Some("en".into());
    b.publisher = Some("Kruthi Press".into());
    b.identifier = Some(format!("urn:isbn:{id}"));
    b.chapter_count = 3;
    b.word_count = 1500;
    b
}

fn sample_highlight(id: &str, book_id: &str, ch: u32, start: u32, end: u32, color: &str) -> HighlightRecord {
    HighlightRecord {
        id: id.to_string(),
        book_id: book_id.to_string(),
        anchor: HighlightAnchor {
            start: Locator::new(ch, start, Some(format!("epubcfi(/6/2!/4/2:{start})"))),
            end: Locator::new(ch, end, Some(format!("epubcfi(/6/2!/4/2:{end})"))),
            prefix: "before ".into(),
            exact: "highlighted text".into(),
            suffix: " after".into(),
        },
        color: color.to_string(),
        created_at: 1_000,
        updated_at: 1_000,
        deleted_at: None,
    }
}

fn sample_note(id: &str, book_id: &str, highlight_id: Option<&str>, body: &str) -> NoteRecord {
    NoteRecord {
        id: id.to_string(),
        book_id: book_id.to_string(),
        highlight_id: highlight_id.map(str::to_string),
        locator: Some(Locator::new(0, 42, None)),
        body: body.to_string(),
        created_at: 2_000,
        updated_at: 2_000,
        deleted_at: None,
    }
}

#[test]
fn store_is_send_and_migrates_with_pragmas() {
    fn assert_send<T: Send>() {}
    assert_send::<Store>();

    let tmp = TempDb::new("pragmas");
    let store = Store::open(&tmp.path).expect("open file-backed store");
    assert_eq!(store.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert!(!store.device_id().is_empty());

    // Verify future schema version fails closed.
    drop(store);
    {
        let raw = rusqlite::Connection::open(&tmp.path).unwrap();
        let journal_mode: String = raw
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!(journal_mode.to_lowercase(), "wal");
        raw.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION + 1)
            .unwrap();
    }
    let err = Store::open(&tmp.path).err().expect("expected version error");
    assert!(matches!(
        err,
        StoreError::UnsupportedSchemaVersion {
            found,
            supported: CURRENT_SCHEMA_VERSION
        } if found == CURRENT_SCHEMA_VERSION + 1
    ));
}

#[test]
fn library_crud_and_soft_delete_hides_from_search() {
    let mut store = Store::open_in_memory_with_device_id("dev-lib").unwrap();

    let b1 = sample_book("book-1", "First Book", 1_000);
    let b2 = sample_book("book-2", "Second Book", 2_000);
    store.upsert_book(&b1).unwrap();
    store.upsert_book(&b2).unwrap();

    // Index both books.
    store
        .index_book_chapters(
            "book-1",
            &[SearchDocument {
                chapter_index: 0,
                title: Some("Ch 1".into()),
                plain_text: "The astrolabe charted the starlight meridian.".into(),
            }],
        )
        .unwrap();
    store
        .index_book_chapters(
            "book-2",
            &[SearchDocument {
                chapter_index: 0,
                title: Some("Ch 1".into()),
                plain_text: "Another astrolabe rested on the oak desk.".into(),
            }],
        )
        .unwrap();
    store.fts_integrity_check().unwrap();

    // Touch book-1 opened so it sorts first in list_books.
    store.touch_book_opened("book-1", 5_000).unwrap();
    let list = store.list_books().unwrap();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "book-1");
    assert_eq!(list[0].last_opened_at, Some(5_000));
    assert_eq!(list[1].id, "book-2");

    // Upserting book-1 again MUST NOT cascade-delete its chunks or highlights.
    let hl = store
        .create_highlight(&sample_highlight("hl-1", "book-1", 0, 4, 13, "yellow"))
        .unwrap();
    let mut b1_updated = store.get_book("book-1").unwrap().unwrap();
    b1_updated.title = "First Book (Revised)".into();
    b1_updated.updated_at = 6_000;
    store.upsert_book(&b1_updated).unwrap();
    assert_eq!(
        store.get_book("book-1").unwrap().unwrap().title,
        "First Book (Revised)"
    );
    assert!(store.get_highlight(&hl.id).unwrap().is_some());
    assert_eq!(
        store.search("astrolabe", Some("book-1"), None, 10).unwrap().len(),
        1
    );

    // Soft-deleting book-1 removes it from catalog and from FTS5 search.
    assert!(store.delete_book("book-1").unwrap());
    assert!(!store.delete_book("book-1").unwrap());
    assert!(store.get_book("book-1").unwrap().is_none());
    assert_eq!(store.list_books().unwrap().len(), 1);

    let hits = store.search("astrolabe", None, None, 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].book_id, "book-2");
    store.fts_integrity_check().unwrap();
}

#[test]
fn unicode_chunking_preserves_exact_char_offsets_and_handles_edge_cases() {
    // Mixed ASCII, accented Latin, em-dash, CJK, and emoji (1..4 UTF-8 bytes per char).
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!(
            "Café—日本語テスト📖 word_{i} alpha beta gamma delta.\n"
        ));
    }

    let chunks = chunk_plain_text(&text, 25);
    assert!(chunks.len() > 2);

    let all_chars: Vec<char> = text.chars().collect();
    for (idx, chunk) in chunks.iter().enumerate() {
        assert_eq!(chunk.chunk_index, idx as u32);
        let start = chunk.char_offset as usize;
        let len = chunk.body.chars().count();
        let reconstructed: String = all_chars[start..start + len].iter().collect();
        assert_eq!(reconstructed, chunk.body);
    }

    // Unspaced CJK exceeding MAX_CHUNK_CHARS splits cleanly on UTF-8 char boundaries.
    let unspaced: String = "漢".repeat(MAX_CHUNK_CHARS + 500);
    let cjk_chunks = chunk_plain_text(&unspaced, 750);
    assert_eq!(cjk_chunks.len(), 2);
    assert_eq!(cjk_chunks[0].char_offset, 0);
    assert_eq!(cjk_chunks[0].body.chars().count(), MAX_CHUNK_CHARS);
    assert_eq!(cjk_chunks[1].char_offset, MAX_CHUNK_CHARS as u32);
    assert_eq!(cjk_chunks[1].body.chars().count(), 500);

    // Whitespace-only input yields no chunks.
    assert!(chunk_plain_text("   \n\t  ", 750).is_empty());
}

#[test]
fn fts5_escaping_raw_mode_title_fallback_and_spoiler_boundary() {
    let mut store = Store::open_in_memory_with_device_id("dev-fts").unwrap();
    store
        .upsert_book(&sample_book("b1", "Searchable Tome", 1_000))
        .unwrap();

    // Streaming iterator indexing including a title-only chapter and accented text.
    let docs = vec![
        SearchDocument {
            chapter_index: 0,
            title: Some("Prologue: Café Meridian".into()),
            plain_text: "   ".into(), // empty body -> title-only fallback chunk
        },
        SearchDocument {
            chapter_index: 1,
            title: Some("Chapter 1".into()),
            plain_text: "The navigator studied the kruthi_quantum_archipelago chart carefully."
                .into(),
        },
        SearchDocument {
            chapter_index: 2,
            title: Some("Chapter 2".into()),
            plain_text: "Secret spoiler revelation: the obsidian_crown belongs to the twin.".into(),
        },
    ];
    let chunk_count = store
        .index_book_chapters_iter("b1", docs)
        .unwrap();
    assert_eq!(chunk_count, 3);
    store.fts_integrity_check().unwrap();

    // Title-only chapter matches with diacritic folding.
    let cafe_hits = store.search("cafe", Some("b1"), None, 10).unwrap();
    assert_eq!(cafe_hits.len(), 1);
    assert_eq!(cafe_hits[0].chapter_index, 0);
    assert!(cafe_hits[0].snippet.contains('['));

    // Safe prefix query.
    let prefix_hits = store.search("navigat*", Some("b1"), None, 10).unwrap();
    assert_eq!(prefix_hits.len(), 1);
    assert_eq!(prefix_hits[0].chapter_index, 1);

    // Underscore sentinel phrase.
    let sentinel_hits = store
        .search("kruthi_quantum_archipelago", Some("b1"), None, 10)
        .unwrap();
    assert_eq!(sentinel_hits.len(), 1);
    assert_eq!(sentinel_hits[0].chapter_index, 1);

    // Spoiler boundary excludes chapter 2 when max_chapter = Some(1).
    assert!(store
        .search("obsidian_crown", Some("b1"), Some(1), 10)
        .unwrap()
        .is_empty());
    let allowed = store
        .search("obsidian_crown", Some("b1"), Some(2), 10)
        .unwrap();
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].chapter_index, 2);

    // Adversarial FTS5 metacharacters never error in safe search().
    for nasty in [
        "",
        "   ",
        "---",
        "\"\"\"",
        "\"unterminated",
        "AND OR NOT NEAR",
        "title:foo^bar+baz-qux(1)*",
        "***",
        "(((())))",
    ] {
        let res = store.search(nasty, None, None, 10);
        assert!(res.is_ok(), "query {nasty:?} failed: {res:?}");
    }
    assert_eq!(escape_fts5_query("--- ???"), None);
    assert_eq!(escape_fts5_query("archipel*"), Some("\"archipel\"*".into()));
    assert_eq!(
        escape_fts5_query("AND OR"),
        Some("\"AND\" \"OR\"".into())
    );

    // limit == 0 short-circuits cleanly.
    assert!(store.search("navigator", None, None, 0).unwrap().is_empty());

    // Raw FTS5 mode supports boolean operators and rejects invalid syntax with InvalidSearchQuery.
    let raw_hits = store
        .search_raw_fts("navigator AND chart", Some("b1"), None, 10)
        .unwrap();
    assert_eq!(raw_hits.len(), 1);

    let bad_raw = store.search_raw_fts("\"unterminated", Some("b1"), None, 10);
    assert!(matches!(bad_raw, Err(StoreError::InvalidSearchQuery(_))));

    // Re-indexing replaces old chunks cleanly without FTS corruption.
    store
        .index_book_chapters(
            "b1",
            &[SearchDocument {
                chapter_index: 0,
                title: Some("Fresh".into()),
                plain_text: "Brand new indexed content.".into(),
            }],
        )
        .unwrap();
    store.fts_integrity_check().unwrap();
    assert!(store.search("navigator", Some("b1"), None, 10).unwrap().is_empty());
    assert_eq!(store.search("Brand", Some("b1"), None, 10).unwrap().len(), 1);
}

#[test]
fn annotations_crud_validation_and_locator_ordering() {
    // Locator Ord/Eq contract + cmp_position ignoring cfi.
    let a = Locator::new(1, 50, None);
    let b = Locator::new(1, 50, Some("epubcfi(/6/2!/4/2:50)".into()));
    assert_ne!(a, b);
    assert!(a < b);
    assert_eq!(a.cmp_position(&b), Ordering::Equal);

    let mut store = Store::open_in_memory_with_device_id("dev-ann").unwrap();
    store.upsert_book(&sample_book("b1", "Book", 1_000)).unwrap();

    // Progress validation.
    for bad_pct in [f64::NAN, f64::INFINITY, -0.01, 1.01] {
        let err = store.set_reading_progress(&ReadingProgress {
            book_id: "b1".into(),
            locator: Locator::new(0, 10, None),
            percentage: bad_pct,
            updated_at: 1_000,
            edition: None,
            before: String::new(),
            after: String::new(),
        });
        assert!(matches!(err, Err(StoreError::InvalidInput(_))));
    }

    let progress = ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(2, 120, Some("epubcfi(/6/6!/4/2:120)".into())),
        percentage: 0.42,
        updated_at: 3_000,
        edition: None,
        before: String::new(),
        after: String::new(),
    };
    store.set_reading_progress(&progress).unwrap();
    assert_eq!(store.get_reading_progress("b1").unwrap(), Some(progress));

    // Inverted highlight anchor rejected.
    let inverted = sample_highlight("hl-bad", "b1", 1, 50, 10, "yellow");
    assert!(matches!(
        store.create_highlight(&inverted),
        Err(StoreError::InvalidInput(_))
    ));

    // Highlight CRUD + auto-ID generation.
    let hl = store
        .create_highlight(&sample_highlight("", "b1", 0, 10, 25, "yellow"))
        .unwrap();
    assert!(!hl.id.is_empty());
    let mut hl_upd = hl.clone();
    hl_upd.color = "blue".into();
    hl_upd.updated_at = 2_000;
    store.update_highlight(&hl_upd).unwrap();
    assert_eq!(store.get_highlight(&hl.id).unwrap().unwrap().color, "blue");
    assert_eq!(store.list_highlights("b1").unwrap().len(), 1);

    // Note CRUD (attached + standalone).
    let n1 = store
        .create_note(&sample_note("", "b1", Some(&hl.id), "First thought"))
        .unwrap();
    let n2 = store
        .create_note(&sample_note("", "b1", None, "Standalone note"))
        .unwrap();
    assert_eq!(store.list_notes("b1").unwrap().len(), 2);

    let mut n1_upd = n1.clone();
    n1_upd.body = "Edited thought".into();
    n1_upd.updated_at = 4_000;
    store.update_note(&n1_upd).unwrap();
    assert_eq!(
        store.get_note(&n1.id).unwrap().unwrap().body,
        "Edited thought"
    );

    // Soft-delete filters out deleted highlights & notes.
    assert!(store.delete_highlight(&hl.id).unwrap());
    assert!(store.get_highlight(&hl.id).unwrap().is_none());
    assert!(store.list_highlights("b1").unwrap().is_empty());

    assert!(store.delete_note(&n2.id).unwrap());
    assert!(store.get_note(&n2.id).unwrap().is_none());
    assert_eq!(store.list_notes("b1").unwrap().len(), 1);
}

// ============================================================================
// Sync Convergence & Edge-Case Matrix (All 9 Scenarios)
// ============================================================================

#[test]
fn sync_1_two_store_bidirectional_convergence() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();

    a.upsert_book(&sample_book("b1", "Dune", 1_000)).unwrap();
    a.set_reading_progress(&ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(1, 200, None),
        percentage: 0.25,
        updated_at: 1_500,
        edition: None,
        before: String::new(),
        after: String::new(),
    })
    .unwrap();
    let hl_a = a
        .create_highlight(&sample_highlight("hl-a", "b1", 1, 10, 40, "yellow"))
        .unwrap();
    a.create_note(&sample_note("note-a", "b1", Some(&hl_a.id), "Note from A"))
        .unwrap();

    b.upsert_book(&sample_book("b2", "Hyperion", 1_100))
        .unwrap();
    let hl_b = b
        .create_highlight(&sample_highlight("hl-b", "b2", 0, 5, 20, "green"))
        .unwrap();
    b.create_note(&sample_note("note-b", "b2", Some(&hl_b.id), "Note from B"))
        .unwrap();

    let ops_a = a.export_sync_ops(None).unwrap();
    let ops_b = b.export_sync_ops(None).unwrap();

    b.merge_sync_ops(&ops_a).unwrap();
    a.merge_sync_ops(&ops_b).unwrap();

    assert_eq!(a.list_books().unwrap(), b.list_books().unwrap());
    assert_eq!(
        a.get_reading_progress("b1").unwrap(),
        b.get_reading_progress("b1").unwrap()
    );
    assert_eq!(
        a.list_highlights("b1").unwrap(),
        b.list_highlights("b1").unwrap()
    );
    assert_eq!(
        a.list_highlights("b2").unwrap(),
        b.list_highlights("b2").unwrap()
    );
    assert_eq!(a.list_notes("b1").unwrap(), b.list_notes("b1").unwrap());
    assert_eq!(a.list_notes("b2").unwrap(), b.list_notes("b2").unwrap());
}

#[test]
fn sync_2_out_of_order_reversed_delivery_converges() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();

    a.upsert_book(&sample_book("b1", "Out Of Order", 1_000))
        .unwrap();
    let mut hl1 = a
        .create_highlight(&sample_highlight("hl-1", "b1", 0, 10, 30, "yellow"))
        .unwrap();
    hl1.color = "pink".into();
    hl1.updated_at = 2_000;
    a.update_highlight(&hl1).unwrap();

    let hl2 = a
        .create_highlight(&sample_highlight("hl-2", "b1", 0, 40, 60, "green"))
        .unwrap();
    a.delete_highlight(&hl2.id).unwrap();

    a.create_note(&sample_note("n-1", "b1", Some(&hl1.id), "Attached note"))
        .unwrap();

    // Reverse the entire op log: Delete arrives before Create, Note before Highlight, Highlight before Book!
    let mut ops = a.export_sync_ops(None).unwrap();
    ops.reverse();

    let report = b.merge_sync_ops(&ops).unwrap();
    assert_eq!(report.deferred_missing_book, 0);
    assert_eq!(a.list_books().unwrap(), b.list_books().unwrap());
    assert_eq!(
        a.list_highlights("b1").unwrap(),
        b.list_highlights("b1").unwrap()
    );
    assert_eq!(b.list_highlights("b1").unwrap().len(), 1);
    assert_eq!(b.list_highlights("b1").unwrap()[0].color, "pink");
    assert_eq!(a.list_notes("b1").unwrap(), b.list_notes("b1").unwrap());
}

#[test]
fn sync_3_duplicate_delivery_is_idempotent() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();

    a.upsert_book(&sample_book("b1", "Idempotent", 1_000))
        .unwrap();
    a.create_highlight(&sample_highlight("hl-1", "b1", 0, 1, 5, "yellow"))
        .unwrap();

    let ops = a.export_sync_ops(None).unwrap();
    let r1 = b.merge_sync_ops(&ops).unwrap();
    assert_eq!(r1.inserted_ops, ops.len() as u32);
    assert_eq!(r1.duplicate_ops, 0);

    let r2 = b.merge_sync_ops(&ops).unwrap();
    assert_eq!(r2.inserted_ops, 0);
    assert_eq!(r2.duplicate_ops, ops.len() as u32);
    assert_eq!(r2.applied_entities, 0);
    assert_eq!(a.list_highlights("b1").unwrap(), b.list_highlights("b1").unwrap());
}

#[test]
fn sync_4_concurrent_edits_lww_and_device_id_tie_breaking() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();

    let book = sample_book("b1", "Tie Break", 1_000);
    a.upsert_book(&book).unwrap();
    b.upsert_book(&book).unwrap();

    // Craft two concurrent ReadingProgress ops with identical (wall_ms, logical)
    // but different device_id: "device-z" > "device-a" lexicographically.
    let p_low = ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(1, 10, None),
        percentage: 0.10,
        updated_at: 5_000,
        edition: None,
        before: String::new(),
        after: String::new(),
    };
    let p_high = ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(4, 99, None),
        percentage: 0.80,
        updated_at: 5_000,
        edition: None,
        before: String::new(),
        after: String::new(),
    };

    let op_low = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000000000-0001-device-a".into(),
        device_id: "device-a".into(),
        entity_type: EntityType::ReadingProgress,
        entity_id: "b1".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Upsert,
        payload: serde_json::to_string(&p_low).unwrap(),
        created_at: 5_000,
    };
    let op_high = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000000000-0001-device-z".into(),
        device_id: "device-z".into(),
        entity_type: EntityType::ReadingProgress,
        entity_id: "b1".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Upsert,
        payload: serde_json::to_string(&p_high).unwrap(),
        created_at: 5_000,
    };

    // Merge in opposite orders into A and B.
    a.merge_sync_ops(&[op_low.clone(), op_high.clone()])
        .unwrap();
    b.merge_sync_ops(&[op_high, op_low]).unwrap();

    assert_eq!(a.get_reading_progress("b1").unwrap(), Some(p_high.clone()));
    assert_eq!(b.get_reading_progress("b1").unwrap(), Some(p_high));
}

#[test]
fn sync_5_delete_vs_update_race_tombstone_non_resurrection() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();

    let book = sample_book("b1", "Tombstone Test", 1_000);
    a.upsert_book(&book).unwrap();
    let hl = a
        .create_highlight(&sample_highlight("hl-race", "b1", 0, 5, 15, "yellow"))
        .unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();

    // Case (b): A deletes at t1, B updates offline at t2 > t1 (higher HLC).
    let op_del_a = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000001000-0000-device-a".into(),
        device_id: "device-a".into(),
        entity_type: EntityType::Highlight,
        entity_id: hl.id.clone(),
        book_id: "b1".into(),
        op_kind: OpKind::Delete,
        payload: r#"{"deleted_at":10000}"#.into(),
        created_at: 10_000,
    };
    let mut hl_edited = hl.clone();
    hl_edited.color = "purple".into();
    hl_edited.updated_at = 20_000;
    let op_upd_b = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000009000-0000-device-b".into(),
        device_id: "device-b".into(),
        entity_type: EntityType::Highlight,
        entity_id: hl.id.clone(),
        book_id: "b1".into(),
        op_kind: OpKind::Upsert,
        payload: serde_json::to_string(&hl_edited).unwrap(),
        created_at: 20_000,
    };

    // Merge Delete first, then newer Update into A -> Update must be superseded!
    a.merge_sync_ops(std::slice::from_ref(&op_del_a)).unwrap();
    let rep_a = a.merge_sync_ops(std::slice::from_ref(&op_upd_b)).unwrap();
    assert!(rep_a.superseded_ops >= 1);
    assert!(a.get_highlight(&hl.id).unwrap().is_none());

    // Merge Update first, then older Delete into B -> still deleted!
    b.merge_sync_ops(&[op_upd_b]).unwrap();
    b.merge_sync_ops(&[op_del_a]).unwrap();
    assert!(b.get_highlight(&hl.id).unwrap().is_none());

    // Case (c): Delete arrives before Create for a brand new highlight.
    let op_early_del = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000002000-0000-device-a".into(),
        device_id: "device-a".into(),
        entity_type: EntityType::Highlight,
        entity_id: "hl-ghost".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Delete,
        payload: r#"{"deleted_at":12000}"#.into(),
        created_at: 12_000,
    };
    let ghost = sample_highlight("hl-ghost", "b1", 0, 1, 2, "red");
    let op_late_create = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000003000-0000-device-b".into(),
        device_id: "device-b".into(),
        entity_type: EntityType::Highlight,
        entity_id: "hl-ghost".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Upsert,
        payload: serde_json::to_string(&ghost).unwrap(),
        created_at: 13_000,
    };
    a.merge_sync_ops(&[op_early_del]).unwrap();
    let rep_ghost = a.merge_sync_ops(&[op_late_create]).unwrap();
    assert!(rep_ghost.superseded_ops >= 1);
    assert!(a.get_highlight("hl-ghost").unwrap().is_none());
}

#[test]
fn sync_6_missing_book_deferral_and_automatic_replay() {
    let mut a = Store::open_in_memory_with_device_id("device-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("device-b").unwrap();
    let mut c = Store::open_in_memory_with_device_id("device-c").unwrap();

    a.upsert_book(&sample_book("book-missing", "Arrives Later", 1_000))
        .unwrap();
    a.set_reading_progress(&ReadingProgress {
        book_id: "book-missing".into(),
        locator: Locator::new(3, 55, None),
        percentage: 0.5,
        updated_at: 2_000,
        edition: None,
        before: String::new(),
        after: String::new(),
    })
    .unwrap();
    a.create_highlight(&sample_highlight(
        "hl-def",
        "book-missing",
        3,
        10,
        20,
        "yellow",
    ))
    .unwrap();
    a.create_note(&sample_note(
        "note-def",
        "book-missing",
        Some("hl-def"),
        "Deferred note",
    ))
    .unwrap();

    let all_ops = a.export_sync_ops(None).unwrap();
    let book_ops: Vec<SyncOp> = all_ops
        .iter()
        .filter(|o| o.entity_type == EntityType::Book)
        .cloned()
        .collect();
    let child_ops: Vec<SyncOp> = all_ops
        .iter()
        .filter(|o| o.entity_type != EntityType::Book)
        .cloned()
        .collect();

    // Merge child ops into empty Store B -> zero FK error, 3 deferred.
    let rep_b = b.merge_sync_ops(&child_ops).unwrap();
    assert_eq!(rep_b.deferred_missing_book, 3);
    assert!(b.get_reading_progress("book-missing").unwrap().is_none());
    assert!(b.list_highlights("book-missing").unwrap().is_empty());
    assert!(b.list_notes("book-missing").unwrap().is_empty());

    // When BookUpsert arrives via merge_sync_ops, all 3 deferred entities replay automatically.
    let rep_b2 = b.merge_sync_ops(&book_ops).unwrap();
    assert_eq!(rep_b2.replayed_deferred, 3);
    assert!(b.get_reading_progress("book-missing").unwrap().is_some());
    assert_eq!(b.list_highlights("book-missing").unwrap().len(), 1);
    assert_eq!(b.list_notes("book-missing").unwrap().len(), 1);

    // Explicit replay_ops_for_book is idempotent.
    assert_eq!(b.replay_ops_for_book("book-missing").unwrap(), 3);
    assert_eq!(b.replay_ops_for_book("nonexistent-book").unwrap(), 0);

    // Also test automatic replay via local upsert_book on Store C.
    let rep_c = c.merge_sync_ops(&child_ops).unwrap();
    assert_eq!(rep_c.deferred_missing_book, 3);
    c.upsert_book(&sample_book("book-missing", "Arrives Locally", 1_500))
        .unwrap();
    assert!(c.get_reading_progress("book-missing").unwrap().is_some());
    assert_eq!(c.list_highlights("book-missing").unwrap().len(), 1);
    assert_eq!(c.list_notes("book-missing").unwrap().len(), 1);
}

#[test]
fn sync_7_incremental_cursor_export() {
    let mut store = Store::open_in_memory_with_device_id("dev-inc").unwrap();
    store
        .upsert_book(&sample_book("b1", "Cursor Book", 1_000))
        .unwrap();
    let batch1 = store.export_sync_ops(None).unwrap();
    assert_eq!(batch1.len(), 1);
    let cursor = batch1.last().unwrap().hlc_ts.clone();

    store
        .create_highlight(&sample_highlight("hl-1", "b1", 0, 1, 5, "yellow"))
        .unwrap();
    store
        .create_note(&sample_note("n-1", "b1", Some("hl-1"), "Note"))
        .unwrap();

    let batch2 = store.export_sync_ops(Some(&cursor)).unwrap();
    assert_eq!(batch2.len(), 2);
    assert!(batch2.iter().all(|op| op.hlc_ts > cursor));
    assert!(store
        .export_sync_ops(Some(&batch2.last().unwrap().hlc_ts))
        .unwrap()
        .is_empty());
}

#[test]
fn sync_8_hlc_clock_edge_cases_and_reopen_persistence() {
    let mut clock = HlcClock::new("dev-1");
    let t1 = clock.tick_at(1_000);
    // Backward local wall-clock jump stays strictly monotonic via logical increment.
    let t2 = clock.tick_at(500);
    assert!(t2 > t1);
    assert_eq!(clock.wall_ms(), 1_000);
    assert_eq!(clock.logical(), 1);

    // u16::MAX overflow bumps wall_ms by 1 and resets logical to 0.
    let mut max_clock = HlcClock::with_state(2_000, u16::MAX, "dev-1");
    let before = max_clock.current_hlc();
    let after = max_clock.tick_at(2_000);
    assert!(after > before);
    assert_eq!(max_clock.wall_ms(), 2_001);
    assert_eq!(max_clock.logical(), 0);

    // Forward remote clock skew: next local tick is strictly greater than remote.
    let remote_future = HlcTimestamp {
        wall_ms: 9_999_999_999_000,
        logical: 7,
        device_id: "remote-z".into(),
    }
    .to_canonical_string();
    clock.observe_at(&remote_future, 1_000).unwrap();
    let next_local = clock.tick_at(1_000);
    assert!(next_local > remote_future);

    // Reopen persistence: device_id and HLC high-water mark survive reopen.
    let tmp = TempDb::new("hlc_reopen");
    let persisted_device_id: String;
    let last_hlc: String;
    {
        let mut s = Store::open(&tmp.path).unwrap();
        persisted_device_id = s.device_id().to_string();
        s.upsert_book(&sample_book("b1", "Persist", 1_000)).unwrap();
        last_hlc = s.export_sync_ops(None).unwrap().pop().unwrap().hlc_ts;
    }
    {
        let mut s = Store::open(&tmp.path).unwrap();
        assert_eq!(s.device_id(), persisted_device_id);
        s.touch_book_opened("b1", 2_000).unwrap();
        let ops = s.export_sync_ops(None).unwrap();
        assert_eq!(ops.len(), 2);
        assert!(ops[1].hlc_ts > last_hlc);
    }
}

#[test]
fn sync_9_invalid_sync_ops_rejected() {
    let mut store = Store::open_in_memory_with_device_id("dev-val").unwrap();
    let bad_hlc = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "INVALID-HLC".into(),
        device_id: "dev-x".into(),
        entity_type: EntityType::Book,
        entity_id: "b1".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Upsert,
        payload: "{}".into(),
        created_at: 1_000,
    };
    assert!(matches!(
        store.merge_sync_ops(&[bad_hlc]),
        Err(StoreError::InvalidSyncOp(_))
    ));
}

#[test]
fn regression_fts5_nul_byte_escaping() {
    let mut store = Store::open_in_memory_with_device_id("dev-nul").unwrap();
    store
        .upsert_book(&sample_book("b1", "NUL Test", 1_000))
        .unwrap();
    store
        .index_book_chapters(
            "b1",
            &[SearchDocument {
                chapter_index: 0,
                title: Some("Ch 1".into()),
                plain_text: "hello world and hel lozenge".into(),
            }],
        )
        .unwrap();

    for input in [
        "hello\0world",
        "hello\0",
        "\0hello",
        "hello\0*",
        "hel\0lo*",
        "\0",
        "\0\0\0",
    ] {
        if let Some(escaped) = escape_fts5_query(input) {
            assert!(
                !escaped.contains('\0'),
                "escaped query for {input:?} still contained NUL: {escaped:?}"
            );
        }
        let res = store.search(input, Some("b1"), None, 10);
        assert!(res.is_ok(), "search({input:?}) failed: {res:?}");
    }

    assert_eq!(
        escape_fts5_query("hello\0world"),
        Some("\"hello\" \"world\"".into())
    );
    assert_eq!(escape_fts5_query("hello\0*"), Some("\"hello\"".into()));
    assert_eq!(
        escape_fts5_query("hel\0lo*"),
        Some("\"hel\" \"lo\"*".into())
    );
    assert_eq!(escape_fts5_query("\0"), None);

    assert_eq!(
        store.search("hello\0world", Some("b1"), None, 10).unwrap().len(),
        1
    );
    assert_eq!(
        store.search("hel\0lo*", Some("b1"), None, 10).unwrap().len(),
        1
    );
}

#[test]
fn regression_hlc_saturation_at_u64_max_u16_max_is_non_decreasing() {
    let mut clock = HlcClock::with_state(u64::MAX, u16::MAX, "dev-max");
    let before = clock.current_hlc();
    let after = clock.tick_at(u64::MAX);
    assert!(
        after >= before,
        "HLC jumped backwards at saturation: before={before}, after={after}"
    );
    assert_eq!(clock.wall_ms(), u64::MAX);
    assert_eq!(clock.logical(), u16::MAX);
    assert_eq!(after, "ffffffffffffffff-ffff-dev-max");
}

#[test]
fn regression_sync_envelope_vs_payload_consistency_and_rollback() {
    let mut store = Store::open_in_memory_with_device_id("dev-env").unwrap();
    let valid_book = sample_book("b-ok", "Valid Book", 1_000);
    let valid_op = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000000001-0000-dev-remote".into(),
        device_id: "dev-remote".into(),
        entity_type: EntityType::Book,
        entity_id: "b-ok".into(),
        book_id: "b-ok".into(),
        op_kind: OpKind::Upsert,
        payload: serde_json::to_string(&valid_book).unwrap(),
        created_at: 1_000,
    };

    let book_payload = serde_json::to_string(&sample_book("b1", "Book", 1_000)).unwrap();
    let progress_payload = serde_json::to_string(&ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(0, 10, None),
        percentage: 0.2,
        updated_at: 2_000,
        edition: None,
        before: String::new(),
        after: String::new(),
    })
    .unwrap();
    let hl_payload =
        serde_json::to_string(&sample_highlight("hl-1", "b1", 0, 1, 5, "yellow")).unwrap();
    let note_payload =
        serde_json::to_string(&sample_note("n-1", "b1", Some("hl-1"), "Body")).unwrap();

    let invalid_ops = vec![
        // hlc_ts device_id != op.device_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000002-0000-dev-other".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Book,
            entity_id: "b1".into(),
            book_id: "b1".into(),
            op_kind: OpKind::Upsert,
            payload: book_payload.clone(),
            created_at: 1_000,
        },
        // Book upsert: book.id != entity_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000003-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Book,
            entity_id: "b-wrong".into(),
            book_id: "b1".into(),
            op_kind: OpKind::Upsert,
            payload: book_payload.clone(),
            created_at: 1_000,
        },
        // Book upsert: book.id != book_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000004-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Book,
            entity_id: "b1".into(),
            book_id: "b-wrong".into(),
            op_kind: OpKind::Upsert,
            payload: book_payload,
            created_at: 1_000,
        },
        // Book delete: entity_id != book_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000005-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Book,
            entity_id: "b1".into(),
            book_id: "b2".into(),
            op_kind: OpKind::Delete,
            payload: r#"{"deleted_at":1000}"#.into(),
            created_at: 1_000,
        },
        // ReadingProgress upsert: progress.book_id != entity_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000006-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::ReadingProgress,
            entity_id: "b2".into(),
            book_id: "b1".into(),
            op_kind: OpKind::Upsert,
            payload: progress_payload.clone(),
            created_at: 2_000,
        },
        // ReadingProgress upsert: progress.book_id != book_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000007-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::ReadingProgress,
            entity_id: "b1".into(),
            book_id: "b2".into(),
            op_kind: OpKind::Upsert,
            payload: progress_payload,
            created_at: 2_000,
        },
        // Highlight upsert: highlight.id != entity_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000008-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Highlight,
            entity_id: "hl-other".into(),
            book_id: "b1".into(),
            op_kind: OpKind::Upsert,
            payload: hl_payload.clone(),
            created_at: 2_000,
        },
        // Highlight upsert: highlight.book_id != book_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "0000019000000009-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Highlight,
            entity_id: "hl-1".into(),
            book_id: "b-other".into(),
            op_kind: OpKind::Upsert,
            payload: hl_payload,
            created_at: 2_000,
        },
        // Note upsert: note.id != entity_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "000001900000000a-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Note,
            entity_id: "n-other".into(),
            book_id: "b1".into(),
            op_kind: OpKind::Upsert,
            payload: note_payload.clone(),
            created_at: 2_000,
        },
        // Note upsert: note.book_id != book_id
        SyncOp {
            op_id: Uuid::now_v7().to_string(),
            hlc_ts: "000001900000000b-0000-dev-remote".into(),
            device_id: "dev-remote".into(),
            entity_type: EntityType::Note,
            entity_id: "n-1".into(),
            book_id: "b-other".into(),
            op_kind: OpKind::Upsert,
            payload: note_payload,
            created_at: 2_000,
        },
    ];

    for bad_op in invalid_ops {
        let err = store.merge_sync_ops(&[valid_op.clone(), bad_op]);
        assert!(
            matches!(err, Err(StoreError::InvalidSyncOp(_))),
            "expected InvalidSyncOp, got {err:?}"
        );
        // Batch transaction must have rolled back completely.
        assert!(store.get_book("b-ok").unwrap().is_none());
        assert!(store.export_sync_ops(None).unwrap().is_empty());
    }
}

#[test]
fn regression_no_local_resurrection_under_delete_wins() {
    let mut a = Store::open_in_memory_with_device_id("dev-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("dev-b").unwrap();

    // Soft-deleted records must be rejected at entry.
    let mut del_book = sample_book("b-soft", "Soft", 1_000);
    del_book.deleted_at = Some(1_000);
    assert!(matches!(
        a.upsert_book(&del_book),
        Err(StoreError::InvalidInput(_))
    ));

    let book = sample_book("b1", "Live Book", 1_000);
    a.upsert_book(&book).unwrap();

    let mut del_hl = sample_highlight("hl-soft", "b1", 0, 1, 5, "yellow");
    del_hl.deleted_at = Some(1_000);
    assert!(matches!(
        a.create_highlight(&del_hl),
        Err(StoreError::InvalidInput(_))
    ));

    let mut del_note = sample_note("n-soft", "b1", None, "Soft note");
    del_note.deleted_at = Some(1_000);
    assert!(matches!(
        a.create_note(&del_note),
        Err(StoreError::InvalidInput(_))
    ));

    // Create highlight and note, sync to B, delete on A, sync to B.
    let hl = a
        .create_highlight(&sample_highlight("hl-1", "b1", 0, 10, 20, "yellow"))
        .unwrap();
    let note = a
        .create_note(&sample_note("n-1", "b1", Some(&hl.id), "Note"))
        .unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();

    assert!(a.delete_highlight(&hl.id).unwrap());
    assert!(a.delete_note(&note.id).unwrap());
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();

    // Neither A nor B may locally resurrect deleted highlight or note.
    assert!(matches!(
        a.create_highlight(&sample_highlight("hl-1", "b1", 0, 10, 20, "blue")),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        b.create_highlight(&sample_highlight("hl-1", "b1", 0, 10, 20, "blue")),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        a.create_note(&sample_note("n-1", "b1", None, "Resurrected")),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        b.create_note(&sample_note("n-1", "b1", None, "Resurrected")),
        Err(StoreError::InvalidInput(_))
    ));

    // Tombstone-only op in sync_ops (entity never materialized locally) also blocks local creation.
    let ghost_hl_del = SyncOp {
        op_id: Uuid::now_v7().to_string(),
        hlc_ts: "0000019000005000-0000-dev-c".into(),
        device_id: "dev-c".into(),
        entity_type: EntityType::Highlight,
        entity_id: "hl-ghost-local".into(),
        book_id: "b1".into(),
        op_kind: OpKind::Delete,
        payload: r#"{"deleted_at":5000}"#.into(),
        created_at: 5_000,
    };
    b.merge_sync_ops(&[ghost_hl_del]).unwrap();
    assert!(matches!(
        b.create_highlight(&sample_highlight("hl-ghost-local", "b1", 0, 1, 2, "red")),
        Err(StoreError::InvalidInput(_))
    ));

    // Delete book on A, sync to B; neither A nor B may resurrect the deleted book.
    assert!(a.delete_book("b1").unwrap());
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();
    assert!(matches!(
        a.upsert_book(&sample_book("b1", "Resurrected Book", 9_000)),
        Err(StoreError::InvalidInput(_))
    ));
    assert!(matches!(
        b.upsert_book(&sample_book("b1", "Resurrected Book", 9_000)),
        Err(StoreError::InvalidInput(_))
    ));

    // Both replicas remain 100% consistent after bidirectional sync.
    a.merge_sync_ops(&b.export_sync_ops(None).unwrap()).unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();
    assert_eq!(a.list_books().unwrap(), b.list_books().unwrap());
    assert!(a.list_books().unwrap().is_empty());
    assert_eq!(
        a.list_highlights("b1").unwrap(),
        b.list_highlights("b1").unwrap()
    );
    assert_eq!(a.list_notes("b1").unwrap(), b.list_notes("b1").unwrap());
}

#[test]
fn regression_replayed_deferred_zero_on_existing_book_metadata_update() {
    let mut a = Store::open_in_memory_with_device_id("dev-a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("dev-b").unwrap();

    a.upsert_book(&sample_book("b1", "Original Title", 1_000))
        .unwrap();
    a.set_reading_progress(&ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(1, 20, None),
        percentage: 0.25,
        updated_at: 1_500,
        edition: None,
        before: String::new(),
        after: String::new(),
    })
    .unwrap();
    a.create_highlight(&sample_highlight("hl-1", "b1", 1, 5, 15, "yellow"))
        .unwrap();
    a.create_note(&sample_note("n-1", "b1", Some("hl-1"), "Note"))
        .unwrap();

    let initial_ops = a.export_sync_ops(None).unwrap();
    let cursor = initial_ops.last().unwrap().hlc_ts.clone();
    b.merge_sync_ops(&initial_ops).unwrap();

    // Perform a metadata-only update to an already-existing book on A.
    a.touch_book_opened("b1", 5_000).unwrap();
    let delta_ops = a.export_sync_ops(Some(&cursor)).unwrap();
    assert_eq!(delta_ops.len(), 1);

    let rep = b.merge_sync_ops(&delta_ops).unwrap();
    assert_eq!(rep.applied_entities, 1);
    assert_eq!(rep.replayed_deferred, 0);
    assert_eq!(b.get_book("b1").unwrap().unwrap().last_opened_at, Some(5_000));
}

// ============================================================================
// 1,000,000-Word Release-Mode FTS5 Search Benchmark (< 5 ms budget)
// ============================================================================

const VOCAB: [&str; 64] = [
    "lantern", "harbor", "compass", "velvet", "chronicle", "meridian", "cipher", "citadel",
    "parchment", "astrolabe", "voyager", "solstice", "eclipse", "archivist", "labyrinth", "ember",
    "glacier", "horizon", "monolith", "covenant", "zephyr", "talisman", "cathedral", "pendulum",
    "cartographer", "observatory", "constellation", "almanac", "lighthouse", "promenade",
    "sentinel", "relic", "foundry", "tapestries", "cloister", "veranda", "aqueduct", "bastion",
    "gallows", "courtyard", "scriptorium", "chronometer", "barometer", "sextant", "caravan",
    "galleon", "anchorage", "estuary", "archipelago", "peninsula", "highland", "lowland",
    "meadow", "orchard", "thicket", "hollow", "ravine", "summit", "ridge", "canyon",
    "cascade", "rivulet", "tributary", "delta",
];

fn generate_1m_word_book() -> Vec<SearchDocument> {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let chapters = 100_u32;
    let words_per_chapter = 10_000_usize;
    let mut docs = Vec::with_capacity(chapters as usize);

    for ch in 0..chapters {
        let mut text = String::with_capacity(words_per_chapter * 9);
        for w in 0..words_per_chapter {
            if w > 0 {
                if w % 80 == 0 {
                    text.push('\n');
                } else {
                    text.push(' ');
                }
            }
            if ch == 0 && w == 1234 {
                text.push_str("kruthi_quantum_archipelago");
            } else if ch == 49 && w == 5678 {
                text.push_str("chronicle_of_the_obsidian_loom");
            } else if ch == 99 && w == 8901 {
                text.push_str("epilogue_meridian_resonance");
            } else {
                let idx = (next_u64() as usize) % VOCAB.len();
                text.push_str(VOCAB[idx]);
            }
        }
        docs.push(SearchDocument {
            chapter_index: ch,
            title: Some(format!("Chapter {}", ch + 1)),
            plain_text: text,
        });
    }
    docs
}

fn measure_median_ms<F: FnMut()>(iterations: usize, mut f: F) -> f64 {
    // 1 warm-up iteration.
    f();
    let mut samples_ms = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        f();
        samples_ms.push(start.elapsed().as_secs_f64() * 1_000.0);
    }
    samples_ms.sort_by(|a, b| a.total_cmp(b));
    samples_ms[samples_ms.len() / 2]
}

#[test]
fn fts5_one_million_word_search_budget() {
    let tmp = TempDb::new("fts5_1m_words");
    let mut store = Store::open(&tmp.path).expect("open on-disk WAL store");
    let mut book = sample_book("stress-1m", "Million Word Stress Book", 1_000);
    book.chapter_count = 100;
    book.word_count = 1_000_000;
    store.upsert_book(&book).unwrap();

    let docs = generate_1m_word_book();
    let index_start = Instant::now();
    let chunks = store.index_book_chapters("stress-1m", &docs).unwrap();
    let index_ms = index_start.elapsed().as_secs_f64() * 1_000.0;
    assert!(chunks >= 1_200, "expected ~1334 chunks, got {chunks}");
    store.fts_integrity_check().unwrap();

    // 1. Rare sentinel phrase in chapter 49.
    let mut sentinel_hits = Vec::new();
    let rare_median_ms = measure_median_ms(20, || {
        sentinel_hits = store
            .search("chronicle_of_the_obsidian_loom", Some("stress-1m"), None, 10)
            .unwrap();
    });
    assert_eq!(sentinel_hits.len(), 1);
    assert_eq!(sentinel_hits[0].chapter_index, 49);
    assert!(sentinel_hits[0].snippet.contains('['));

    // 2. Common high-frequency vocab word matching ~all chunks (proves deferred snippet CTE).
    let mut common_hits = Vec::new();
    let common_median_ms = measure_median_ms(20, || {
        common_hits = store.search("astrolabe", Some("stress-1m"), None, 20).unwrap();
    });
    assert_eq!(common_hits.len(), 20);

    // 3. Spoiler-bounded query.
    let mut blocked_hits = Vec::new();
    let spoiler_median_ms = measure_median_ms(20, || {
        blocked_hits = store
            .search(
                "epilogue_meridian_resonance",
                Some("stress-1m"),
                Some(50),
                10,
            )
            .unwrap();
    });
    assert!(blocked_hits.is_empty());

    let unblocked = store
        .search(
            "epilogue_meridian_resonance",
            Some("stress-1m"),
            Some(99),
            10,
        )
        .unwrap();
    assert_eq!(unblocked.len(), 1);
    assert_eq!(unblocked[0].chapter_index, 99);

    println!(
        "[kruthi-store 1M-word FTS5] chunks={chunks} index={index_ms:.2}ms rare_median={rare_median_ms:.3}ms common_median={common_median_ms:.3}ms spoiler_median={spoiler_median_ms:.3}ms"
    );

    #[cfg(not(debug_assertions))]
    let budget_ms = 5.0;
    #[cfg(debug_assertions)]
    let budget_ms = 100.0;

    assert!(
        rare_median_ms < budget_ms,
        "rare sentinel search median {rare_median_ms:.3}ms exceeded budget {budget_ms}ms"
    );
    assert!(
        common_median_ms < budget_ms,
        "common term search median {common_median_ms:.3}ms exceeded budget {budget_ms}ms"
    );
    assert!(
        spoiler_median_ms < budget_ms,
        "spoiler-bounded search median {spoiler_median_ms:.3}ms exceeded budget {budget_ms}ms"
    );
}

#[test]
fn adversarial_fts5_repeated_and_excessive_terms_deduped_and_capped() {
    // 1. Repeated term deduplication preserves first-seen order
    let repeated = "alpha ".repeat(1_000);
    assert_eq!(escape_fts5_query(&repeated), Some("\"alpha\"".into()));
    assert_eq!(
        escape_fts5_query("beta alpha beta gamma alpha"),
        Some("\"beta\" \"alpha\" \"gamma\"".into())
    );

    // 2. Excessive unique terms capped at MAX_FTS5_QUERY_TERMS
    let many_unique: String = (0..500)
        .map(|i| format!("term{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    let escaped = escape_fts5_query(&many_unique).expect("non-empty escaped query");
    let term_count = escaped.split_whitespace().count();
    assert_eq!(term_count, kruthi_store::MAX_FTS5_QUERY_TERMS);
    assert!(escaped.starts_with("\"term0\""));
    assert!(escaped.ends_with(&format!("\"term{}\"", kruthi_store::MAX_FTS5_QUERY_TERMS - 1)));

    // 3. Repeated-term search executes rapidly without quadratic blowup
    let mut store = Store::open_in_memory_with_device_id("dev-dos").unwrap();
    store
        .upsert_book(&sample_book("b-dos", "FTS5 DoS Guard", 1_000))
        .unwrap();
    store
        .index_book_chapters(
            "b-dos",
            &[SearchDocument {
                chapter_index: 0,
                title: Some("Ch 1".into()),
                plain_text: "alpha beta gamma delta epsilon".into(),
            }],
        )
        .unwrap();

    let huge_repeated = "alpha ".repeat(5_000);
    let t0 = Instant::now();
    let hits = store
        .search(&huge_repeated, Some("b-dos"), None, 10)
        .expect("repeated-term search must succeed");
    let elapsed = t0.elapsed();
    assert_eq!(hits.len(), 1);
    assert!(
        elapsed.as_millis() < 100,
        "repeated-term FTS5 search took {:?} (expected < 100ms)",
        elapsed
    );

    let huge_prefix = "alpha* ".repeat(5_000);
    let t1 = Instant::now();
    let prefix_hits = store
        .search(&huge_prefix, Some("b-dos"), None, 10)
        .expect("repeated-prefix search must succeed");
    assert_eq!(prefix_hits.len(), 1);
    assert!(
        t1.elapsed().as_millis() < 100,
        "repeated-prefix FTS5 search took {:?}",
        t1.elapsed()
    );
}

#[test]
fn adversarial_chunk_plain_text_max_target_words_no_overflow() {
    let text = "hello world\nsecond paragraph\nthird paragraph";

    for target_words in [usize::MAX, usize::MAX / 4 + 1] {
        let chunks = chunk_plain_text(text, target_words);
        assert_eq!(chunks.len(), 1, "should not split on newline for target_words={target_words}");
        assert_eq!(chunks[0].chunk_index, 0);
        assert_eq!(chunks[0].char_offset, 0);
        assert_eq!(chunks[0].body, text);
    }
}

#[test]
fn restored_book_converges_on_every_device_in_any_order() {
    let book = |title: &str| BookRecord::new("b1", title, 1);
    let mut a = Store::open_in_memory_with_device_id("a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("b").unwrap();
    a.upsert_book(&book("First")).unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();

    // A deletion and a later routine update elsewhere: the deletion holds.
    a.delete_book("b1").unwrap();
    b.upsert_book(&book("Updated")).unwrap();
    a.merge_sync_ops(&b.export_sync_ops(None).unwrap()).unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();
    assert!(a.get_book("b1").unwrap().is_none());
    assert!(b.get_book("b1").unwrap().is_none());

    // Adding the book again wins, until it is deleted once more.
    b.restore_book(&book("Restored")).unwrap();
    b.upsert_book(&book("Renamed")).unwrap();
    let restored = b.export_sync_ops(None).unwrap();
    a.merge_sync_ops(&restored).unwrap();
    assert_eq!(a.get_book("b1").unwrap().unwrap().title, "Renamed");
    a.delete_book("b1").unwrap();
    let all = a.export_sync_ops(None).unwrap();

    for (ops, expected) in [(&restored, Some("Renamed")), (&all, None)] {
        for rotation in 0..ops.len() {
            for reversed in [false, true] {
                let mut order = ops.clone();
                order.rotate_left(rotation);
                if reversed {
                    order.reverse();
                }
                let mut fresh = Store::open_in_memory_with_device_id("c").unwrap();
                for op in &order {
                    fresh.merge_sync_ops(std::slice::from_ref(op)).unwrap();
                }
                let title = fresh.get_book("b1").unwrap().map(|b| b.title);
                assert_eq!(title.as_deref(), expected, "{rotation} {reversed}");
            }
        }
    }
}

#[test]
fn file_paths_stay_on_their_device() {
    let mut a = Store::open_in_memory_with_device_id("a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("b").unwrap();
    let mut book = BookRecord::new("b1", "Book", 1);
    book.file_path = Some("/home/a/private/book.epub".into());
    a.upsert_book(&book).unwrap();
    a.touch_book_opened("b1", 5).unwrap();
    assert!(a.export_sync_ops(None).unwrap().iter().all(|op| !op.payload.contains("private")));

    book.file_path = Some("/b/book.epub".into());
    b.upsert_book(&book).unwrap();
    b.merge_sync_ops(&a.export_sync_ops(None).unwrap()).unwrap();
    a.merge_sync_ops(&b.export_sync_ops(None).unwrap()).unwrap();
    let path = |store: &Store| store.get_book("b1").unwrap().unwrap().file_path.unwrap();
    assert_eq!(path(&a), "/home/a/private/book.epub");
    assert_eq!(path(&b), "/b/book.epub");
}

#[test]
fn restore_that_revives_a_book_is_reported_as_applied() {
    let mut a = Store::open_in_memory_with_device_id("a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("b").unwrap();
    let book = BookRecord::new("b1", "Book", 1);
    a.upsert_book(&book).unwrap();
    a.delete_book("b1").unwrap();
    a.restore_book(&book).unwrap();
    a.upsert_book(&book).unwrap();
    let mut ops = a.export_sync_ops(None).unwrap();
    let restore = ops.remove(2);
    assert_eq!(restore.op_kind, OpKind::Restore);
    b.merge_sync_ops(&ops).unwrap();
    assert!(b.get_book("b1").unwrap().is_none());

    let report = b.merge_sync_ops(&[restore]).unwrap();
    assert_eq!((report.applied_entities, report.superseded_ops), (1, 0));
    assert!(b.get_book("b1").unwrap().is_some());
}

#[test]
fn library_from_schema_version_1_is_upgraded_in_place() {
    let path = std::env::temp_dir().join(format!("kruthi-schema-v1-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let progress = ReadingProgress {
        book_id: "b1".into(),
        locator: Locator::new(1, 2, None),
        percentage: 0.5,
        updated_at: 3,
        edition: None,
        before: String::new(),
        after: String::new(),
    };
    {
        let mut store = Store::open(&path).unwrap();
        store.upsert_book(&BookRecord::new("b1", "Book", 1)).unwrap();
        store.set_reading_progress(&progress).unwrap();
    }
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "ALTER TABLE books DROP COLUMN opened_edition;
             ALTER TABLE reading_progress DROP COLUMN edition;
             ALTER TABLE reading_progress DROP COLUMN text_before;
             ALTER TABLE reading_progress DROP COLUMN text_after;
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(store.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
    assert_eq!(store.get_book("b1").unwrap().unwrap().title, "Book");
    assert_eq!(store.get_reading_progress("b1").unwrap(), Some(progress));
    assert_eq!(store.opened_edition("b1").unwrap(), None);
    store.set_opened_edition("b1", Some("hash")).unwrap();
    // Saving the book again leaves the local column alone.
    store.upsert_book(&BookRecord::new("b1", "Renamed", 1)).unwrap();
    assert_eq!(store.opened_edition("b1").unwrap().as_deref(), Some("hash"));
    drop(store);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn new_library_can_be_opened_by_several_processes_at_once() {
    for round in 0..30 {
        let name = format!("kruthi-race-{}-{round}.sqlite", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&path);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    Store::open(&path).unwrap();
                });
            }
        });
        std::fs::remove_file(&path).unwrap();
    }
}

#[test]
fn old_restore_that_changes_nothing_is_reported_as_superseded() {
    let mut a = Store::open_in_memory_with_device_id("a").unwrap();
    let mut b = Store::open_in_memory_with_device_id("b").unwrap();
    let book = BookRecord::new("b1", "Book", 1);
    a.upsert_book(&book).unwrap();
    a.delete_book("b1").unwrap();
    a.restore_book(&book).unwrap();
    a.upsert_book(&book).unwrap();
    let ops = a.export_sync_ops(None).unwrap();
    b.merge_sync_ops(&[ops[0].clone(), ops[3].clone()]).unwrap();

    let report = b.merge_sync_ops(&ops[1..3]).unwrap();
    assert_eq!(report.applied_entities, 0);
    assert!(b.get_book("b1").unwrap().is_some());
}

#[test]
fn unnamed_books_are_not_matched_by_a_shared_identifier() {
    let mut store = Store::open_in_memory().unwrap();
    let mut old = BookRecord::new("unknown", "unknown", 1);
    old.identifier = Some("unknown".into());
    store.upsert_book(&old).unwrap();
    let identity = kruthi_store::BookIdentity {
        fingerprint: "other",
        identifier: Some("unknown"),
        title: "",
        authors: &[],
        legacy_path_id: None,
    };
    assert!(store.find_same_book(&identity).unwrap().is_none());
}

fn index_texts(store: &mut Store, book_id: &str, texts: &[&str]) {
    store.upsert_book(&BookRecord::new(book_id, "Book", 1)).unwrap();
    let docs = texts.iter().enumerate().map(|(i, text)| SearchDocument {
        chapter_index: i as u32,
        title: None,
        plain_text: (*text).into(),
    });
    store.index_book_chapters(book_id, &docs.collect::<Vec<_>>()).unwrap();
}

fn chapters_found(store: &Store, query: &str) -> Vec<u32> {
    let mut found: Vec<u32> =
        store.search(query, None, None, 20).unwrap().iter().map(|h| h.chapter_index).collect();
    found.sort_unstable();
    found
}

#[test]
fn kannada_search_matches_whole_words() {
    let mut store = Store::open_in_memory().unwrap();
    let texts = ["ಅವನು ಕೂತು ಓದಿದನು.", "ಇದು ಒಂದು ಕೃತಿ.", "हिन्दी की किताब", "Cafe\u{301} and naïve"];
    index_texts(&mut store, "b1", &texts);
    assert_eq!(chapters_found(&store, "ಕೂತು"), [0]);
    assert_eq!(chapters_found(&store, "ಕೃತಿ"), [1]);
    // Parts of a word are not words, unless asked for.
    assert_eq!(chapters_found(&store, "ಕ"), [0; 0]);
    assert_eq!(chapters_found(&store, "ಕೂ*"), [0]);
    assert_eq!(chapters_found(&store, "किताब"), [2]);
    // Latin accents are still ignored, in either form.
    for query in ["cafe", "café", "cafe\u{301}", "naive"] {
        assert_eq!(chapters_found(&store, query), [3], "{query}");
    }
}

#[test]
fn old_search_index_is_rebuilt() {
    let path = std::env::temp_dir().join(format!("kruthi-schema-v2-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    index_texts(&mut Store::open(&path).unwrap(), "b1", &["ಕೂತು", "ಕೃತಿ"]);
    {
        let raw = rusqlite::Connection::open(&path).unwrap();
        raw.execute_batch(
            "DROP TRIGGER chapter_chunks_ai;
             DROP TRIGGER chapter_chunks_bd;
             DROP TRIGGER chapter_chunks_bu;
             DROP TRIGGER chapter_chunks_au;
             DROP TABLE chapters_fts;
             DROP VIEW search_text;
             CREATE VIRTUAL TABLE chapters_fts USING fts5(
                 title, body, book_id UNINDEXED, chapter_index UNINDEXED,
                 content='chapter_chunks', content_rowid='rowid',
                 tokenize='unicode61 remove_diacritics 2');
             CREATE TRIGGER chapter_chunks_ai AFTER INSERT ON chapter_chunks BEGIN
                 INSERT INTO chapters_fts(rowid, title, body, book_id, chapter_index)
                 VALUES (new.rowid, new.title, new.body, new.book_id, new.chapter_index);
             END;
             CREATE TRIGGER chapter_chunks_ad AFTER DELETE ON chapter_chunks BEGIN
                 INSERT INTO chapters_fts(chapters_fts, rowid, title, body, book_id, chapter_index)
                 VALUES ('delete', old.rowid, old.title, old.body, old.book_id, old.chapter_index);
             END;
             INSERT INTO chapters_fts(chapters_fts) VALUES ('rebuild');
             ALTER TABLE reading_progress DROP COLUMN text_before;
             ALTER TABLE reading_progress DROP COLUMN text_after;
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let mut store = Store::open(&path).unwrap();
    assert_eq!(chapters_found(&store, "ಕೂತು"), [0]);
    // Books added, indexed again and removed later are still followed.
    index_texts(&mut store, "b2", &["", "", "ಕೂತು", "ಬಸ್\u{200C}ನಲ್ಲಿ"]);
    assert_eq!(chapters_found(&store, "ಕೂತು"), [0, 2]);
    index_texts(&mut store, "b2", &["", "ಕೂತು", "", "ಬಸ್\u{200C}ನಲ್ಲಿ"]);
    assert_eq!(chapters_found(&store, "ಕೂತು"), [0, 1]);
    store.clear_index("b1").unwrap();
    assert_eq!(chapters_found(&store, "ಕೂತು"), [1]);
    assert_eq!(chapters_found(&store, "ಕೃತಿ"), [0; 0]);
    store.fts_integrity_check().unwrap();
    drop(store);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn kannada_search_ignores_invisible_joiners() {
    let mut store = Store::open_in_memory().unwrap();
    let texts = [
        "ಅವನು ಬಸ್\u{200C}ನಲ್ಲಿ ಬಂದ",
        "ಅದು ಧರ್\u{200D}ಮ",
        "ಈ ವಿಶ್ವ\u{AD}ವಿದ್ಯಾಲಯ",
        // ತೋಟ, with its vowel sign typed in three parts.
        "ಈ ತ\u{CC6}\u{CC2}\u{CD5}ಟ",
        "ಕನ್ನಡ ಕಿ",
        "ಕನಡ ಕ \u{200C} \u{200D}",
    ];
    index_texts(&mut store, "b1", &texts);
    store.fts_integrity_check().unwrap();
    for (query, found) in [
        ("ಬಸ್ನಲ್ಲಿ", &[0][..]),
        ("ಬಸ್\u{200C}ನಲ್ಲಿ", &[0]),
        ("ಬಸ್", &[]),
        ("ಬಸ್*", &[0]),
        ("ಧರ್ಮ", &[1]),
        ("ಧರ್\u{200D}ಮ", &[1]),
        ("ವಿಶ್ವವಿದ್ಯಾಲಯ", &[2]),
        ("ವಿಶ್ವ\u{AD}ವಿದ್ಯಾಲಯ", &[2]),
        ("ವಿಶ್ವ", &[]),
        ("ತೋಟ", &[3]),
        ("ತ\u{CC6}\u{CC2}\u{CD5}ಟ", &[3]),
        // Signs still tell words apart.
        ("ಕನ್ನಡ", &[4]),
        ("ಕನಡ", &[5]),
        ("ಕಿ", &[4]),
        ("ಕ", &[5]),
    ] {
        assert_eq!(chapters_found(&store, query), found, "{query}");
    }
    let hits = store.search("ಬಸ್ನಲ್ಲಿ", None, None, 5).unwrap();
    assert_eq!(hits[0].snippet, "ಅವನು [ಬಸ್\u{200C}ನಲ್ಲಿ] ಬಂದ");
    let raw = store.search_raw_fts("ಬಸ್\u{200C}ನಲ್ಲಿ AND ಬಂದ", None, None, 5).unwrap();
    assert_eq!(raw.len(), 1);
}

#[test]
fn opening_waits_for_another_process_that_is_updating_the_library() {
    let path = std::env::temp_dir().join(format!("kruthi-busy-{}.sqlite", std::process::id()));
    let _ = std::fs::remove_file(&path);
    drop(Store::open(&path).unwrap());
    let raw = rusqlite::Connection::open(&path).unwrap();
    // As if this process were in the middle of a long update.
    raw.execute_batch(&format!(
        "PRAGMA user_version = 2; BEGIN IMMEDIATE; PRAGMA user_version = {CURRENT_SCHEMA_VERSION};"
    ))
    .unwrap();
    let other = {
        let path = path.clone();
        std::thread::spawn(move || Store::open(&path).map(|s| s.schema_version().unwrap()))
    };
    // Longer than SQLite waits by itself.
    std::thread::sleep(std::time::Duration::from_millis(5_600));
    raw.execute_batch("COMMIT").unwrap();
    assert_eq!(other.join().unwrap().unwrap(), CURRENT_SCHEMA_VERSION);
    drop(raw);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn the_last_change_wins_with_two_open_copies_and_a_clock_that_was_ahead() {
    let file = TempDb::new("two-copies");
    let mut one = Store::open(&file.path).unwrap();
    one.upsert_book(&sample_book("b", "Book", 1)).unwrap();
    one.create_highlight(&sample_highlight("h", "b", 0, 0, 5, "yellow")).unwrap();
    let mut two = Store::open(&file.path).unwrap();
    // The first copy wrote while the clock of the computer was hours ahead.
    let ahead = format!("{:016x}-0000-elsewhere", 1u64 << 45);
    let mut op = one.export_sync_ops(None).unwrap().pop().unwrap();
    (op.op_id, op.hlc_ts, op.device_id) = ("ahead".into(), ahead, "elsewhere".into());
    one.merge_sync_ops(&[op]).unwrap();
    let mut mark = one.get_highlight("h").unwrap().unwrap();
    mark.color = "green".into();
    one.update_highlight(&mark).unwrap();
    mark.color = "blue".into();
    two.update_highlight(&mark).unwrap();
    two.replay_ops_for_book("b").unwrap();
    assert_eq!(two.get_highlight("h").unwrap().unwrap().color, "blue");
}

#[test]
fn a_wrong_entry_does_not_stop_a_book_from_opening() {
    let mut store = Store::open_in_memory().unwrap();
    store.upsert_book(&sample_book("b", "Book", 1)).unwrap();
    store.create_highlight(&sample_highlight("h", "b", 0, 0, 5, "yellow")).unwrap();
    // The same mark, in a book that is not here.
    let mut other = Store::open_in_memory().unwrap();
    other.upsert_book(&sample_book("elsewhere", "Other", 1)).unwrap();
    other.create_highlight(&sample_highlight("h", "elsewhere", 0, 0, 5, "blue")).unwrap();
    let wrong: Vec<_> = other.export_sync_ops(None).unwrap().into_iter().filter(|op| op.entity_id == "h").collect();
    store.merge_sync_ops(&wrong).unwrap();
    store.replay_ops_for_book("b").unwrap();
    assert_eq!(store.get_highlight("h").unwrap().unwrap().color, "yellow");
}
