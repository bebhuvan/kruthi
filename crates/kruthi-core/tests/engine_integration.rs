//! End-to-end integration tests for [`KruthiEngine`].

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};
use std::thread;

use kruthi_core::{
    generate_sample_epub, generate_stress_epub, AskBookOptions, BookSource, CoreLocator,
    DisplayItemDto, EpubVersion, ProviderConfig, ProviderKind, ReaderStyle, ResolutionTier,
    StreamEvent, StressConfig, KruthiEngine, Viewport,
};

#[test]
fn kruthi_engine_is_send() {
    fn assert_send<T: Send>() {}
    assert_send::<KruthiEngine>();
}

#[test]
fn full_lifecycle_open_index_search_paginate_progress_annotations() {
    let epub_bytes = generate_sample_epub(EpubVersion::V3).expect("sample epub");
    let temp_dir = std::env::temp_dir();
    let unique = format!(
        "kruthi-core-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let epub_path = temp_dir.join(format!("{unique}.epub"));
    let db_path = temp_dir.join(format!("{unique}.sqlite"));
    std::fs::write(&epub_path, &epub_bytes).expect("write temp epub");

    {
        let mut engine = KruthiEngine::open(db_path.to_str().unwrap()).expect("open engine");
        let summary = engine
            .open_book(epub_path.to_str().unwrap())
            .expect("open book");
        let book_id = summary.book_id.clone();
        assert!(summary.chapter_count >= 2);
        assert!(!summary.metadata.title.is_empty());
        assert!(!summary.toc.is_empty());

        let library = engine.list_library().expect("list library");
        assert_eq!(library.len(), 1);
        assert_eq!(library[0].id, book_id);

        // Stream-index all chapters
        let stats = engine.index_book(&book_id).expect("index book");
        assert_eq!(stats.chapters_indexed, summary.chapter_count);
        assert!(stats.chunks_indexed > 0);
        assert!(stats.word_count > 0);

        let record = engine
            .get_book_record(&book_id)
            .expect("get record")
            .expect("record exists");
        assert_eq!(record.word_count, stats.word_count);

        // Full-text search
        let vp = Viewport::default();
        let layout = engine
            .paginate_chapter(&book_id, 0, vp)
            .expect("paginate ch0");
        assert!(layout.page_count >= 1);
        let page0 = engine.get_page(&book_id, 0, 0, vp).expect("get page 0");
        assert!(!page0.items.is_empty());

        // Extract a real word from page 0 text runs to search for.
        let sample_word = page0
            .items
            .iter()
            .find_map(|item| match item {
                DisplayItemDto::TextRun { text, .. } => text
                    .split_whitespace()
                    .find(|w| w.len() >= 5 && w.chars().all(|c| c.is_ascii_alphabetic()))
                    .map(str::to_string),
                _ => None,
            })
            .expect("sample word in page 0");

        let hits = engine
            .search_book(&book_id, &sample_word, None, 10)
            .expect("search book");
        assert!(!hits.is_empty(), "expected FTS hit for '{sample_word}'");
        let lib_hits = engine
            .search_library(&sample_word, 10)
            .expect("search library");
        assert!(!lib_hits.is_empty());

        // Hit-test the first text run on page 0
        let first_run = page0.items.iter().find_map(|item| match item {
            DisplayItemDto::TextRun {
                x,
                y,
                width,
                height,
                char_offset_start,
                char_offset_end,
                ..
            } if char_offset_end > char_offset_start => Some((*x, *y, *width, *height)),
            _ => None,
        });
        if let Some((x, y, w, h)) = first_run {
            let hit = engine
                .hit_test(&book_id, 0, 0, vp, x + w * 0.5, y + h * 0.5)
                .expect("hit test");
            assert!(hit.is_some());
        }

        // Resolve locator
        let resolved_loc = engine
            .resolve_locator(&book_id, CoreLocator::new(0, 10), vp)
            .expect("resolve locator");
        assert_eq!(resolved_loc.chapter_index, 0);
        assert_eq!(resolved_loc.char_offset, 10);

        // Reading progress round-trip
        engine
            .set_reading_progress(&book_id, CoreLocator::new(0, 25), 0.25)
            .expect("set progress");
        let prog = engine
            .get_reading_progress(&book_id)
            .expect("get progress")
            .expect("progress present");
        assert_eq!(prog.locator.chapter_index, 0);
        assert_eq!(prog.locator.char_offset, 25);
        assert!((prog.percentage - 0.25).abs() < 1e-6);

        // Highlights & attached notes CRUD
        let hl = engine
            .create_highlight_from_range(&book_id, 0, 0, 12, "yellow")
            .expect("create highlight");
        assert_eq!(engine.list_highlights(&book_id).unwrap().len(), 1);

        let note1 = engine
            .update_highlight_note(&hl.id, "First thought")
            .expect("create highlight note");
        assert_eq!(note1.body, "First thought");
        let note2 = engine
            .update_highlight_note(&hl.id, "Updated thought")
            .expect("update highlight note");
        assert_eq!(note1.id, note2.id);
        assert_eq!(note2.body, "Updated thought");
        assert_eq!(engine.list_notes(&book_id).unwrap().len(), 1);

        assert!(engine.delete_note(&note2.id).unwrap());
        assert!(engine.delete_highlight(&hl.id).unwrap());
        assert!(engine.list_highlights(&book_id).unwrap().is_empty());

        // Delete book clears library & search results
        assert!(engine.delete_book(&book_id).unwrap());
        assert!(engine.list_library().unwrap().is_empty());
        assert!(engine.search_library(&sample_word, 10).unwrap().is_empty());
    }

    let _ = std::fs::remove_file(&epub_path);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{}-wal", db_path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", db_path.display()));
}

#[test]
fn lru_cache_eviction_and_viewport_style_invalidation() {
    let cfg = StressConfig {
        chapters: 8,
        words_per_chapter: 300,
        ..Default::default()
    };
    let bytes = generate_stress_epub(&cfg).expect("stress epub");

    let mut engine = KruthiEngine::open_in_memory()
        .expect("in-memory engine")
        .with_cache_capacity(4);
    let summary = engine
        .open_book_bytes("book-cache-test", bytes)
        .expect("open bytes");
    assert_eq!(summary.chapter_count, 8);

    let vp_small = Viewport::default();
    for ch in 0..6 {
        let _ = engine
            .paginate_chapter("book-cache-test", ch, vp_small)
            .expect("paginate");
        assert!(
            engine.layout_cache_len() <= 4,
            "cache exceeded capacity: {}",
            engine.layout_cache_len()
        );
    }
    assert_eq!(engine.layout_cache_len(), 4);

    // Changing viewport font size produces more pages and uses a distinct cache key.
    let layout_normal = engine
        .paginate_chapter("book-cache-test", 0, vp_small)
        .expect("paginate normal");
    let vp_large = Viewport {
        base_font_size: 26.0,
        ..vp_small
    };
    let layout_large = engine
        .paginate_chapter("book-cache-test", 0, vp_large)
        .expect("paginate large");
    assert!(
        layout_large.page_count > layout_normal.page_count,
        "larger font should produce more pages ({} vs {})",
        layout_large.page_count,
        layout_normal.page_count
    );

    // Changing ReaderStyle also invalidates via style_hash.
    engine.set_reader_style(ReaderStyle {
        font_size_scale: 1.5,
        force_override: true,
        ..Default::default()
    });
    let layout_scaled = engine
        .paginate_chapter("book-cache-test", 0, vp_small)
        .expect("paginate scaled");
    assert!(layout_scaled.page_count > layout_normal.page_count);

    // Closing the book evicts its cache entries.
    assert!(engine.close_book("book-cache-test"));
    assert_eq!(engine.layout_cache_len(), 0);
}

#[test]
fn highlight_resolution_across_reflow_and_stale_offset_fallback() {
    let bytes = generate_sample_epub(EpubVersion::V3).expect("sample epub");
    let mut engine = KruthiEngine::open_in_memory().expect("in-memory engine");
    let summary = engine
        .open_book_bytes("book-reflow", bytes)
        .expect("open bytes");
    let book_id = summary.book_id;

    // Create a highlight spanning a mid-chapter range.
    let hl = engine
        .create_highlight_from_range(&book_id, 0, 20, 45, "cyan")
        .expect("create highlight");
    assert!(!hl.anchor.exact.is_empty());

    let vp_narrow = Viewport {
        width: 280.0,
        height: 420.0,
        base_font_size: 22.0,
        ..Viewport::default()
    };
    let resolved = engine
        .resolve_highlight(&book_id, &hl.id, Some(vp_narrow))
        .expect("resolve highlight");
    assert!(resolved.resolved);
    assert_eq!(resolved.tier, Some(ResolutionTier::ExactOffset));
    assert_eq!(resolved.start_char, Some(20));
    assert_eq!(resolved.end_char, Some(45));
    assert!(resolved.page_index.is_some());
    assert!(!resolved.rects.is_empty());

    // Now corrupt both char_offset AND CFI on a copy while preserving exact/prefix/suffix
    // to prove resilient TextQuote fallback resolution.
    let mut stale = hl.clone();
    stale.id = String::new();
    stale.anchor.start.char_offset = 0;
    stale.anchor.end.char_offset = 2;
    stale.anchor.start.cfi = None;
    stale.anchor.end.cfi = None;
    let stored_stale = engine
        .create_highlight(&stale)
        .expect("store stale highlight");

    let resolved_fallback = engine
        .resolve_highlight(&book_id, &stored_stale.id, Some(vp_narrow))
        .expect("resolve stale highlight");
    assert!(resolved_fallback.resolved);
    assert_eq!(resolved_fallback.tier, Some(ResolutionTier::TextQuote));
    assert_eq!(resolved_fallback.start_char, Some(20));
    assert_eq!(resolved_fallback.end_char, Some(45));
    assert!(!resolved_fallback.rects.is_empty());
}

#[test]
fn two_engine_sync_convergence_idempotency_and_tombstones() {
    let bytes = generate_sample_epub(EpubVersion::V3).expect("sample epub");
    let mut eng_a = KruthiEngine::open_in_memory_with_device_id("device-a").expect("eng A");
    let mut eng_b = KruthiEngine::open_in_memory_with_device_id("device-b").expect("eng B");

    eng_a
        .open_book_bytes("sync-book-1", bytes.clone())
        .expect("open on A");
    eng_b
        .open_book_bytes("sync-book-1", bytes)
        .expect("open on B");

    // Device A sets reading progress and creates highlight H1 + note N1.
    eng_a
        .set_reading_progress("sync-book-1", CoreLocator::new(0, 30), 0.3)
        .expect("progress A");
    let h1 = eng_a
        .create_highlight_from_range("sync-book-1", 0, 5, 18, "yellow")
        .expect("H1");
    let _n1 = eng_a
        .update_highlight_note(&h1.id, "Note from device A")
        .expect("N1");

    // Device B creates highlight H2.
    let h2 = eng_b
        .create_highlight_from_range("sync-book-1", 0, 20, 35, "green")
        .expect("H2");

    // Exchange ops A -> B and B -> A.
    let ops_a = eng_a.export_sync_ops(None).expect("export A");
    let ops_b = eng_b.export_sync_ops(None).expect("export B");
    eng_b.merge_sync_ops(&ops_a).expect("merge A->B");
    eng_a.merge_sync_ops(&ops_b).expect("merge B->A");

    // Idempotent re-merge of duplicate ops.
    let dup_report = eng_a.merge_sync_ops(&ops_b).expect("re-merge B->A");
    assert_eq!(dup_report.inserted_ops, 0);
    assert_eq!(dup_report.duplicate_ops, ops_b.len() as u32);

    // Both engines see H1 and H2.
    assert_eq!(eng_a.list_highlights("sync-book-1").unwrap().len(), 2);
    assert_eq!(eng_b.list_highlights("sync-book-1").unwrap().len(), 2);

    // Device B deletes H1; sync B -> A and verify tombstone is not resurrected.
    assert!(eng_b.delete_highlight(&h1.id).unwrap());
    let ops_b2 = eng_b.export_sync_ops(None).expect("export B2");
    eng_a.merge_sync_ops(&ops_b2).expect("merge B2->A");
    // Re-send old A ops containing H1 upsert to B: tombstone must win.
    eng_b.merge_sync_ops(&ops_a).expect("re-merge old A->B");

    let hl_a = eng_a.list_highlights("sync-book-1").unwrap();
    let hl_b = eng_b.list_highlights("sync-book-1").unwrap();
    assert_eq!(hl_a.len(), 1);
    assert_eq!(hl_b.len(), 1);
    assert_eq!(hl_a[0].id, h2.id);
    assert_eq!(hl_b[0].id, h2.id);

    // Progress converged on both devices.
    let prog_a = eng_a.get_reading_progress("sync-book-1").unwrap().unwrap();
    let prog_b = eng_b.get_reading_progress("sync-book-1").unwrap().unwrap();
    assert_eq!(prog_a.locator, prog_b.locator);
}

/// Minimal synthetic `BookSource` with deterministic canaries for spoiler-boundary testing.
struct CanaryBookSource {
    meta: kruthi_epub::Metadata,
    chapters: Vec<(String, String)>,
}

impl BookSource for CanaryBookSource {
    fn metadata(&self) -> &kruthi_epub::Metadata {
        &self.meta
    }

    fn toc(&self) -> &[kruthi_epub::TocEntry] {
        &[]
    }

    fn chapter_count(&self) -> usize {
        self.chapters.len()
    }

    fn chapter_href(&self, spine_index: usize) -> Option<&str> {
        if spine_index < self.chapters.len() {
            Some("ch.xhtml")
        } else {
            None
        }
    }

    fn load_chapter(
        &self,
        spine_index: usize,
        _reader_style: &ReaderStyle,
    ) -> Result<kruthi_epub::ChapterDocument, kruthi_epub::EpubError> {
        let (title, text) = self
            .chapters
            .get(spine_index)
            .ok_or(kruthi_epub::EpubError::SpineIndexOutOfBounds {
                index: spine_index,
                len: self.chapters.len(),
            })?;
        Ok(kruthi_epub::ChapterDocument {
            spine_index,
            href: format!("ch{spine_index}.xhtml"),
            title: Some(title.clone()),
            blocks: Vec::new(),
            total_chars: text.chars().count(),
            plain_text: text.clone(),
        })
    }

    fn read_resource(&self, path: &str) -> Result<Vec<u8>, kruthi_epub::EpubError> {
        Err(kruthi_epub::EpubError::MissingEntry(path.to_string()))
    }

    fn cover_image(&self) -> Result<Option<kruthi_core::CoverImage>, kruthi_epub::EpubError> {
        Ok(None)
    }
}

fn spawn_mock_openai_server() -> (String, Arc<Mutex<Vec<String>>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_clone = Arc::clone(&recorded);

    // Handle 4 requests: /v1/models, ask_book (strict), ask_book_stream (strict + cancel), ask_book (allow_spoilers)
    let handle = thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            if reader.read_line(&mut request_line).is_err() {
                continue;
            }
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    if k.eq_ignore_ascii_case("content-length") {
                        content_length = v.trim().parse().unwrap_or(0);
                    }
                }
            }
            let mut body_bytes = vec![0u8; content_length];
            if content_length > 0 {
                let _ = reader.read_exact(&mut body_bytes);
            }
            let body_str = String::from_utf8_lossy(&body_bytes).into_owned();
            recorded_clone.lock().unwrap().push(body_str.clone());

            if request_line.starts_with("GET /v1/models") {
                let resp = r#"{"data":[{"id":"kruthi-test-model-v1"},{"id":"kruthi-test-model-v2"}]}"#;
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                let _ = stream.write_all(http.as_bytes());
            } else if body_str.contains("\"stream\":true") {
                let sse = concat!(
                    "data: {\"id\":\"1\",\"choices\":[{\"delta\":{\"content\":\"Safe \"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"2\",\"choices\":[{\"delta\":{\"content\":\"answer.\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"3\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n"
                );
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(http.as_bytes());
            } else {
                let resp = r#"{"id":"cmpl-1","model":"kruthi-test-model-v1","choices":[{"message":{"role":"assistant","content":"Mock reply"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":4,"total_tokens":14}}"#;
                let http = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.len(),
                    resp
                );
                let _ = stream.write_all(http.as_bytes());
            }
        }
    });

    (format!("http://{addr}/v1"), recorded, handle)
}

#[test]
fn spoiler_free_ai_boundary_models_and_streaming_with_mock_server() {
    let (base_url, recorded, server_handle) = spawn_mock_openai_server();

    let source = CanaryBookSource {
        meta: kruthi_epub::Metadata {
            title: "Canary Chronicles".to_string(),
            authors: vec!["Test Author".to_string()],
            ..Default::default()
        },
        chapters: vec![
            (
                "Chapter 1".to_string(),
                "PAST_SAFE_PHRASE_ALPHA is read early. CURRENT_CHAPTER_UNREAD_CANARY_BETA comes later."
                    .to_string(),
            ),
            (
                "Chapter 2".to_string(),
                "Middle chapter narrative text.".to_string(),
            ),
            (
                "Chapter 3".to_string(),
                "FUTURE_CHAPTER_SPOILER_CANARY_GAMMA is the secret twist.".to_string(),
            ),
        ],
    };

    let mut engine = KruthiEngine::open_in_memory().expect("engine");
    engine
        .open_book_source("canary-book", Box::new(source))
        .expect("open canary source");
    engine.index_book("canary-book").expect("index canary book");

    // Reader has only read the first 38 chars of Chapter 0 (covering PAST_SAFE_PHRASE_ALPHA,
    // strictly before CURRENT_CHAPTER_UNREAD_CANARY_BETA).
    engine
        .set_reading_progress("canary-book", CoreLocator::new(0, 38), 0.1)
        .expect("set reading progress");

    // Create a highlight in Chapter 2 (future spoiler highlight) that must be excluded.
    let _future_hl = engine
        .create_highlight_from_range("canary-book", 2, 0, 35, "pink")
        .expect("future highlight");

    let config = ProviderConfig::new(ProviderKind::OpenAiCompatible)
        .with_base_url(base_url)
        .with_api_key("test-key")
        .with_default_model("kruthi-test-model-v1");

    // 1. Dynamic /v1/models discovery
    let models = engine
        .list_ai_models(config.clone())
        .expect("list ai models");
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "kruthi-test-model-v1");

    // 2. Strict spoiler-free ask_book
    let strict_opts = AskBookOptions {
        model: "kruthi-test-model-v1".to_string(),
        search_query: Some("CANARY".to_string()),
        ..Default::default()
    };
    let reply = engine
        .ask_book(
            "canary-book",
            config.clone(),
            "What happened so far?",
            &strict_opts,
        )
        .expect("ask_book strict");
    assert_eq!(reply.content, "Mock reply");

    // 3. Streaming with early cancellation after first TextDelta
    let mut deltas = Vec::new();
    let stream_resp = engine
        .ask_book_stream(
            "canary-book",
            config.clone(),
            "Summarize safely",
            &strict_opts,
            &mut |event| match event {
                StreamEvent::TextDelta(t) => {
                    deltas.push(t);
                    ControlFlow::Break(())
                }
                _ => ControlFlow::Continue(()),
            },
        )
        .expect("ask_book_stream");
    assert_eq!(deltas, vec!["Safe ".to_string()]);
    assert_eq!(stream_resp.content, "Safe ");

    // 4. Explicit allow_spoilers: true opt-in
    let spoiler_opts = AskBookOptions {
        model: "kruthi-test-model-v1".to_string(),
        allow_spoilers: true,
        ..Default::default()
    };
    let _ = engine
        .ask_book(
            "canary-book",
            config,
            "Tell me the ending",
            &spoiler_opts,
        )
        .expect("ask_book allow_spoilers");

    server_handle.join().expect("server thread finished");

    let bodies = recorded.lock().unwrap();
    assert_eq!(bodies.len(), 4);

    // Request index 1 = strict ask_book, index 2 = strict ask_book_stream
    for &idx in &[1usize, 2usize] {
        let req_body = &bodies[idx];
        assert!(
            req_body.contains("PAST_SAFE_PHRASE_ALPHA"),
            "past text missing in request {idx}"
        );
        assert!(
            !req_body.contains("CURRENT_CHAPTER_UNREAD_CANARY_BETA"),
            "unread current-chapter canary leaked in request {idx}"
        );
        assert!(
            !req_body.contains("FUTURE_CHAPTER_SPOILER_CANARY_GAMMA"),
            "future-chapter canary leaked in request {idx}"
        );
    }

    // Request index 3 = allow_spoilers: true
    assert!(
        bodies[3].contains("FUTURE_CHAPTER_SPOILER_CANARY_GAMMA"),
        "allow_spoilers: true should include future chapter text"
    );
}

#[test]
fn adversarial_same_chunk_fts5_spoiler_cannot_leak_and_future_chapters_counted() {
    let read_prefix = "The evening fog settled gently over the quiet coastal harbor as the lighthouse keeper checked the brass lamp and logged the tide before sunset. Every boat was moored safely along the stone pier while the bell tolled softly.";
    let cursor_offset = read_prefix.chars().count() as u32;
    assert!(cursor_offset > 200);

    let mut ch0_text = String::from(read_prefix);
    ch0_text.push(' ');
    for i in 0..80 {
        ch0_text.push_str(&format!("unreadfiller{i} "));
    }
    ch0_text.push_str("Suddenly the UNREAD_SAME_CHUNK_SPOILER_CANARY is revealed in shocking detail!");

    let source = CanaryBookSource {
        meta: kruthi_epub::Metadata {
            title: "Same Chunk Canary".to_string(),
            authors: vec!["Test Author".to_string()],
            ..Default::default()
        },
        chapters: vec![
            ("Chapter 1".to_string(), ch0_text),
            ("Chapter 2".to_string(), "FUTURE_CH2_SECRET_TOKEN".to_string()),
            ("Chapter 3".to_string(), "FUTURE_CH3_SECRET_TOKEN".to_string()),
        ],
    };

    let mut engine = KruthiEngine::open_in_memory().expect("engine");
    engine
        .open_book_source("same-chunk-book", Box::new(source))
        .expect("open source");
    engine
        .index_book("same-chunk-book")
        .expect("index book");
    engine
        .set_reading_progress("same-chunk-book", CoreLocator::new(0, cursor_offset), 0.1)
        .expect("set reading progress");

    let opts = AskBookOptions {
        model: "test-model".to_string(),
        search_query: Some("UNREAD_SAME_CHUNK_SPOILER_CANARY".to_string()),
        max_search_hits: 5,
        allow_spoilers: false,
        ..Default::default()
    };

    let ctx = engine
        .build_spoiler_free_context("same-chunk-book", &opts)
        .expect("build_spoiler_free_context");

    // 1. Same-chunk unread FTS5 hit must NOT leak into context_text or included_hits
    assert_eq!(ctx.included_hits, 0, "same-chunk unread FTS5 hit must be excluded");
    assert!(
        !ctx.context_text.contains("UNREAD_SAME_CHUNK_SPOILER_CANARY"),
        "same-chunk spoiler canary leaked into context_text: {}",
        ctx.context_text
    );
    assert!(
        !ctx.context_text.contains("unreadfiller"),
        "unread filler text past cursor leaked into context_text: {}",
        ctx.context_text
    );
    assert!(
        ctx.context_text.contains("evening fog settled gently"),
        "read prefix must still be present"
    );

    // 2. excluded_future_chapters must accurately report 2 skipped future chapters (Ch 1 & Ch 2)
    assert_eq!(
        ctx.excluded_future_chapters, 2,
        "expected 2 excluded future chapters on 3-chapter book at chapter 0"
    );

    // 3. Advancing to chapter 1 should report 1 excluded future chapter and still allow FTS5 hits from chapter 0
    engine
        .set_reading_progress("same-chunk-book", CoreLocator::new(1, 0), 0.4)
        .expect("advance progress");
    let opts_ch1 = AskBookOptions {
        model: "test-model".to_string(),
        search_query: Some("lighthouse".to_string()),
        max_search_hits: 5,
        allow_spoilers: false,
        ..Default::default()
    };
    let ctx_ch1 = engine
        .build_spoiler_free_context("same-chunk-book", &opts_ch1)
        .expect("build context at ch1");
    assert_eq!(ctx_ch1.excluded_future_chapters, 1);
    assert_eq!(
        ctx_ch1.included_hits, 1,
        "FTS5 hits from strictly earlier chapter 0 should be included when reading chapter 1"
    );
}


/// A source whose listed chapters cannot be read.
struct UnreadableChapters {
    inner: CanaryBookSource,
    unreadable: Vec<usize>,
}

impl BookSource for UnreadableChapters {
    fn metadata(&self) -> &kruthi_epub::Metadata {
        self.inner.metadata()
    }
    fn toc(&self) -> &[kruthi_epub::TocEntry] {
        self.inner.toc()
    }
    fn chapter_count(&self) -> usize {
        self.inner.chapter_count()
    }
    fn chapter_href(&self, spine_index: usize) -> Option<&str> {
        self.inner.chapter_href(spine_index)
    }
    fn load_chapter(
        &self,
        spine_index: usize,
        reader_style: &ReaderStyle,
    ) -> Result<kruthi_epub::ChapterDocument, kruthi_epub::EpubError> {
        if self.unreadable.contains(&spine_index) {
            return Err(kruthi_epub::EpubError::MissingEntry("gone.xhtml".into()));
        }
        self.inner.load_chapter(spine_index, reader_style)
    }
    fn read_resource(&self, path: &str) -> Result<Vec<u8>, kruthi_epub::EpubError> {
        self.inner.read_resource(path)
    }
    fn cover_image(&self) -> Result<Option<kruthi_core::CoverImage>, kruthi_epub::EpubError> {
        self.inner.cover_image()
    }
}

#[test]
fn one_unreadable_chapter_does_not_disable_search() {
    let source = |unreadable: Vec<usize>| {
        Box::new(UnreadableChapters {
            inner: CanaryBookSource {
                meta: kruthi_epub::Metadata::default(),
                chapters: ["alpha", "beta", "gamma"]
                    .map(|word| (word.to_string(), format!("{word} moby")))
                    .to_vec(),
            },
            unreadable,
        })
    };
    let mut engine = KruthiEngine::open_in_memory().unwrap();

    engine.open_book_source("partial", source(vec![1])).unwrap();
    let stats = engine.index_book("partial").unwrap();
    assert_eq!(stats.chapters_indexed, 2);
    assert_eq!(stats.skipped_chapters, [1]);
    let hits = engine.search_book("partial", "moby", None, 10).unwrap();
    let mut chapters: Vec<u32> = hits.iter().map(|h| h.chapter_index).collect();
    chapters.sort_unstable();
    assert_eq!(chapters, [0, 2]);

    engine.open_book_source("empty", source(vec![0, 1, 2])).unwrap();
    assert!(engine.index_book("empty").is_err());
}

#[test]
fn copy_protection_has_its_own_error_code() {
    let error = kruthi_core::KruthiError::from(kruthi_epub::EpubError::DrmProtected);
    assert_eq!(error.code(), "DRM_PROTECTED");
}

/// A book whose reading order is `spine`, with chapter files `c1` and `c2`.
fn book_bytes(spine: &str, c1: &str) -> Vec<u8> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opf = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>T</dc:title></metadata><manifest><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/></manifest><spine>{spine}</spine></package>"#
    );
    for (name, data) in [
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#,
        ),
        ("content.opf", &opf),
        ("c1.xhtml", c1),
        ("c2.xhtml", "<html><body><p>zebra</p></body></html>"),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn an_oversized_chapter_is_reported_and_the_rest_is_searchable() {
    let huge = format!("<html><body>{}</body></html>", "word ".repeat(810_000));
    let spine = r#"<itemref idref="c1"/><itemref idref="c2"/>"#;
    let bytes = book_bytes(spine, &huge);
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let book = engine.open_book_bytes("b", bytes).unwrap().book_id;

    let error = engine.get_page(&book, 0, 0, Viewport::default()).unwrap_err();
    assert_eq!(error.code(), "TOO_LARGE");
    let stats = engine.index_book(&book).unwrap();
    assert_eq!(stats.skipped_chapters, [0]);
    assert_eq!(engine.search_book(&book, "zebra", None, 10).unwrap().len(), 1);
    let options = AskBookOptions {
        allow_spoilers: true,
        ..Default::default()
    };
    let context = engine.build_spoiler_free_context(&book, &options).unwrap();
    assert!(context.context_text.contains("zebra"));
}

#[test]
fn a_chapter_listed_many_times_is_indexed_once() {
    let spine = r#"<itemref idref="c1"/><itemref idref="c2"/>"#.repeat(50);
    let bytes = book_bytes(&spine, "<html><body><p>walrus</p></body></html>");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let book = engine.open_book_bytes("b", bytes).unwrap().book_id;

    let stats = engine.index_book(&book).unwrap();
    assert_eq!(stats.chapters_indexed, 2);
    assert!(stats.skipped_chapters.is_empty());
    let hits = engine.search_book(&book, "walrus", None, 100).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].chapter_index, 0);
}

#[test]
fn passages_are_found_on_every_page_they_reach() {
    let config = StressConfig { chapters: 2, words_per_chapter: 1500, seed: 3, version: EpubVersion::V3 };
    let bytes = generate_stress_epub(&config).expect("stress epub");
    let mut engine = KruthiEngine::open_in_memory().expect("engine");
    engine.open_book_bytes("book", bytes).expect("open");
    let vp = Viewport { width: 300.0, height: 400.0, ..Viewport::default() };
    let first = engine.get_page("book", 0, 0, vp).expect("page");
    let end = first.char_offset_end;

    // Marked from the first page into the second.
    let on = |engine: &mut KruthiEngine, page| {
        engine.passage_rects("book", 0, page, vp, end - 60, end + 60).expect("rects")
    };
    assert!(!on(&mut engine, 0).is_empty());
    assert!(!on(&mut engine, 1).is_empty());
    assert!(on(&mut engine, 2).is_empty());

    // Points around the text lead to the characters at its edges.
    let near = |engine: &mut KruthiEngine, x, y| {
        engine.nearest_char("book", 0, 0, vp, x, y).expect("near").expect("text")
    };
    assert_eq!(near(&mut engine, -500.0, -500.0), first.char_offset_start);
    assert!(near(&mut engine, 5000.0, 5000.0) > end - 80);

    let text = engine.chapter_text("book", 0).expect("text");
    let here = engine.create_highlight_from_range("book", 0, 100, 160, "yellow").expect("made");
    assert_eq!(here.anchor.exact, text.chars().skip(100).take(60).collect::<String>());
    // Another one, whose words have moved since.
    let mut moved = here.clone();
    moved.id = String::new();
    moved.anchor.start.char_offset += 7;
    moved.anchor.end.char_offset += 7;
    engine.create_highlight(&moved).expect("made");
    let found = engine.resolve_highlights("book").expect("found");
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|f| (f.start_char, f.end_char) == (Some(100), Some(160))));

    engine.recolor_highlight(&here.id, "blue").expect("recolored");
    assert_eq!(engine.get_highlight(&here.id).expect("read").expect("there").color, "blue");
    engine.update_highlight_note(&here.id, "A thought").expect("note");
    assert!(engine.delete_highlight(&here.id).expect("deleted"));
    assert!(engine.list_notes("book").expect("notes").is_empty(), "its note went with it");
}
