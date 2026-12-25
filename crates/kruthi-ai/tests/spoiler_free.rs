use std::io::Cursor;
use std::sync::{Arc, Mutex};

use kruthi_ai::{
    build_provider_with_transport, ChapterContext, ContextBuilder, HighlightContext, HttpRequest,
    HttpResponse, HttpTransport, ProviderConfig, ProviderKind, ReadingPosition, SearchHitContext,
    SpoilerPolicy,
};

#[cfg(feature = "http-ureq")]
mod common;

const CANARY_FUTURE_CHAPTER_1: &str = "CANARY_FUTURE_CHAPTER_ONE_991";
const CANARY_FUTURE_CHAPTER_5: &str = "CANARY_FUTURE_CHAPTER_FIVE_995";
const CANARY_SAME_CHAPTER_PAST_CURSOR: &str = "CANARY_SAME_CHAPTER_PAST_CURSOR_772";
const CANARY_FUTURE_FTS_HIT: &str = "CANARY_FUTURE_FTS_HIT_331";
const CANARY_SAME_CHAPTER_FUTURE_HIT: &str = "CANARY_SAME_CHAPTER_FUTURE_HIT_332";
const CANARY_AT_CURSOR_HIT: &str = "CANARY_AT_CURSOR_HIT_333";
const CANARY_UNKNOWN_OFFSET_HIT: &str = "CANARY_UNKNOWN_OFFSET_HIT_334";
const CANARY_SPILLOVER_SNIPPET: &str = "CANARY_SPILLOVER_SNIPPET_335";
const CANARY_SPANNING_HIGHLIGHT_QUOTE: &str = "CANARY_SPANNING_HIGHLIGHT_QUOTE_441";
const CANARY_SPANNING_HIGHLIGHT_NOTE: &str = "CANARY_SPANNING_HIGHLIGHT_NOTE_442";

const ALLOWED_PAST_CHAPTER: &str = "ALLOWED_PAST_CHAPTER_101";
const ALLOWED_BEFORE_CURSOR: &str = "ALLOWED_BEFORE_CURSOR_102";
const ALLOWED_PAST_HIT: &str = "ALLOWED_PAST_HIT_103";
const ALLOWED_PAST_HIGHLIGHT: &str = "ALLOWED_PAST_HIGHLIGHT_104";

const ALL_CANARIES: &[&str] = &[
    CANARY_FUTURE_CHAPTER_1,
    CANARY_FUTURE_CHAPTER_5,
    CANARY_SAME_CHAPTER_PAST_CURSOR,
    CANARY_FUTURE_FTS_HIT,
    CANARY_SAME_CHAPTER_FUTURE_HIT,
    CANARY_AT_CURSOR_HIT,
    CANARY_UNKNOWN_OFFSET_HIT,
    CANARY_SPILLOVER_SNIPPET,
    CANARY_SPANNING_HIGHLIGHT_QUOTE,
    CANARY_SPANNING_HIGHLIGHT_NOTE,
];

fn build_fixture(policy: SpoilerPolicy) -> (ContextBuilder, ReadingPosition) {
    // Prefix includes multi-byte UTF-8 characters (é, —, 🚀, 漢字) to prove char-offset slicing.
    let current_before = format!("é—🚀漢字 {ALLOWED_BEFORE_CURSOR} ");
    let cursor_char_offset = current_before.chars().count() as u32;
    let current_full = format!("{current_before}{CANARY_SAME_CHAPTER_PAST_CURSOR}");

    let pos = ReadingPosition::new(2, cursor_char_offset);

    // Spillover hit starts 6 chars before cursor, but its snippet extends well past cursor!
    let spillover_start = cursor_char_offset - 6;
    let spillover_snippet = format!("123456{CANARY_SPILLOVER_SNIPPET}");

    let builder = ContextBuilder::with_policy(policy)
        .book_metadata(Some("The Secret Lighthouse"), Some("A. Author"))
        .chapters(vec![
            ChapterContext {
                chapter_index: 7,
                title: Some("Epilogue".into()),
                plain_text: format!("Far future reveal: {CANARY_FUTURE_CHAPTER_5}"),
            },
            ChapterContext {
                chapter_index: 1,
                title: Some("Arrival".into()),
                plain_text: format!("Earlier events: {ALLOWED_PAST_CHAPTER}"),
            },
            ChapterContext {
                chapter_index: 2,
                title: Some("The Harbor".into()),
                plain_text: current_full,
            },
            ChapterContext {
                chapter_index: 3,
                title: Some("Betrayal".into()),
                plain_text: format!("Next chapter twist: {CANARY_FUTURE_CHAPTER_1}"),
            },
        ])
        .search_hits(vec![
            SearchHitContext {
                chapter_index: 1,
                char_offset: Some(5),
                title: Some("Arrival".into()),
                snippet: format!("Safe earlier hit {ALLOWED_PAST_HIT}"),
            },
            SearchHitContext {
                chapter_index: 3,
                char_offset: Some(0),
                title: Some("Betrayal".into()),
                snippet: format!("Future chapter hit {CANARY_FUTURE_FTS_HIT}"),
            },
            SearchHitContext {
                chapter_index: 2,
                char_offset: Some(cursor_char_offset + 2),
                title: Some("The Harbor".into()),
                snippet: format!("Same chapter future hit {CANARY_SAME_CHAPTER_FUTURE_HIT}"),
            },
            SearchHitContext {
                chapter_index: 2,
                char_offset: Some(cursor_char_offset),
                title: Some("The Harbor".into()),
                snippet: format!("At cursor hit {CANARY_AT_CURSOR_HIT}"),
            },
            SearchHitContext {
                chapter_index: 2,
                char_offset: None,
                title: Some("The Harbor".into()),
                snippet: format!("Unknown offset hit {CANARY_UNKNOWN_OFFSET_HIT}"),
            },
            SearchHitContext {
                chapter_index: 2,
                char_offset: Some(spillover_start),
                title: Some("The Harbor".into()),
                snippet: spillover_snippet,
            },
        ])
        .highlights(vec![
            HighlightContext {
                start: ReadingPosition::new(1, 0),
                end: ReadingPosition::new(1, 15),
                quoted_text: ALLOWED_PAST_HIGHLIGHT.into(),
                note: Some("Safe note".into()),
            },
            HighlightContext {
                start: ReadingPosition::new(2, 0),
                end: ReadingPosition::new(2, cursor_char_offset + 5),
                quoted_text: CANARY_SPANNING_HIGHLIGHT_QUOTE.into(),
                note: Some(CANARY_SPANNING_HIGHLIGHT_NOTE.into()),
            },
        ]);

    (builder, pos)
}

#[test]
fn strict_up_to_blocks_every_spoiler_canary_and_records_exact_audit_counts() {
    let (builder, pos) = build_fixture(SpoilerPolicy::default());
    let built = builder.policy(SpoilerPolicy::StrictUpTo(pos)).build();

    assert_eq!(built.effective_boundary, Some(pos));
    assert_eq!(built.excluded_future_chapters, 2); // chapters 3 and 7
    assert_eq!(built.excluded_future_hits, 4); // future ch, same-ch future, at-cursor, unknown-offset
    assert_eq!(built.excluded_future_highlights, 1); // cursor-spanning highlight
    assert_eq!(built.truncated_chars, 0);

    // Zero canaries anywhere in rendered text, system prompt, or included vectors.
    for canary in ALL_CANARIES {
        assert!(
            !built.context_text.contains(canary),
            "LEAK in context_text: {canary}"
        );
        assert!(
            !built.system_prompt.contains(canary),
            "LEAK in system_prompt: {canary}"
        );
        for ch in &built.included_chapters {
            assert!(!ch.plain_text.contains(canary), "LEAK in chapter: {canary}");
        }
        for hit in &built.included_hits {
            assert!(!hit.snippet.contains(canary), "LEAK in hit: {canary}");
        }
        for hl in &built.included_highlights {
            assert!(!hl.quoted_text.contains(canary), "LEAK in hl quote: {canary}");
            if let Some(ref note) = hl.note {
                assert!(!note.contains(canary), "LEAK in hl note: {canary}");
            }
        }
    }

    // All allowed tokens must remain present.
    assert!(built.context_text.contains(ALLOWED_PAST_CHAPTER));
    assert!(built.context_text.contains(ALLOWED_BEFORE_CURSOR));
    assert!(built.context_text.contains(ALLOWED_PAST_HIT));
    assert!(built.context_text.contains(ALLOWED_PAST_HIGHLIGHT));

    // Spillover hit was safely truncated to exactly the 6 pre-cursor chars ("123456").
    let spillover_kept = built
        .included_hits
        .iter()
        .find(|h| h.chapter_index == 2)
        .expect("bounded spillover hit should be included");
    assert_eq!(spillover_kept.snippet, "123456");
}

#[test]
fn allow_full_book_includes_all_content_and_sets_boundary_none() {
    let (builder, _pos) = build_fixture(SpoilerPolicy::AllowFullBook);
    let built = builder.build();

    assert_eq!(built.effective_boundary, None);
    assert_eq!(built.excluded_future_chapters, 0);
    assert_eq!(built.excluded_future_hits, 0);
    assert_eq!(built.excluded_future_highlights, 0);

    for canary in ALL_CANARIES {
        assert!(
            built.context_text.contains(canary),
            "AllowFullBook should include {canary}"
        );
    }
}

#[test]
fn edge_cases_zero_offset_overshoot_and_recency_budget() {
    // 1. char_offset == 0 leaks 0 chars of current chapter while keeping earlier chapters.
    let built_zero = ContextBuilder::new(ReadingPosition::new(1, 0))
        .add_chapter(ChapterContext {
            chapter_index: 0,
            title: None,
            plain_text: "Chapter zero complete.".into(),
        })
        .add_chapter(ChapterContext {
            chapter_index: 1,
            title: None,
            plain_text: "SECRET_FIRST_CHAR".into(),
        })
        .build();
    assert_eq!(built_zero.excluded_future_chapters, 0);
    assert_eq!(built_zero.included_chapters.len(), 1);
    assert!(!built_zero.context_text.contains("SECRET_FIRST_CHAR"));
    assert!(built_zero.context_text.contains("Chapter zero complete."));

    // 2. char_offset > chapter length clamps cleanly without panic.
    let built_overshoot = ContextBuilder::new(ReadingPosition::new(0, 9999))
        .add_chapter(ChapterContext {
            chapter_index: 0,
            title: None,
            plain_text: "Short é🚀".into(),
        })
        .build();
    assert_eq!(built_overshoot.included_chapters[0].plain_text, "Short é🚀");

    // 3. Recency-preserving max_context_chars keeps the tail of current chapter before cursor.
    let built_budget = ContextBuilder::new(ReadingPosition::new(1, 20))
        .max_context_chars(10)
        .add_chapter(ChapterContext {
            chapter_index: 0,
            title: None,
            plain_text: "OLD_CHAPTER_TEXT".into(),
        })
        .add_chapter(ChapterContext {
            chapter_index: 1,
            title: None,
            plain_text: "0123456789RECENT_END_UNREAD".into(),
        })
        .build();
    assert_eq!(built_budget.included_chapters.len(), 1);
    assert_eq!(built_budget.included_chapters[0].chapter_index, 1);
    assert_eq!(built_budget.included_chapters[0].plain_text, "RECENT_END");
    assert_eq!(built_budget.truncated_chars, "OLD_CHAPTER_TEXT".len() + 10);
    assert!(!built_budget.context_text.contains("UNREAD"));

    // 4. max_context_chars == 0 produces empty context_text without panic.
    let built_empty = ContextBuilder::new(ReadingPosition::new(0, 5))
        .max_context_chars(0)
        .add_chapter(ChapterContext {
            chapter_index: 0,
            title: None,
            plain_text: "Hello".into(),
        })
        .build();
    assert!(built_empty.context_text.is_empty());
    assert_eq!(built_empty.truncated_chars, 5);
}

#[test]
fn custom_http_transport_wire_proof_works_without_ureq() {
    struct CapturingTransport {
        bodies: Arc<Mutex<Vec<String>>>,
    }
    impl HttpTransport for CapturingTransport {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, kruthi_ai::AiError> {
            let body_str = request
                .body
                .map(|b| String::from_utf8_lossy(&b).to_string())
                .unwrap_or_default();
            self.bodies.lock().unwrap().push(body_str);
            let resp = r#"{"model":"custom-model","choices":[{"message":{"content":"Safe answer"},"finish_reason":"stop"}]}"#;
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: Box::new(Cursor::new(resp.as_bytes().to_vec())),
            })
        }
    }

    let captured = Arc::new(Mutex::new(Vec::new()));
    let transport = Arc::new(CapturingTransport {
        bodies: Arc::clone(&captured),
    });

    let (builder, pos) = build_fixture(SpoilerPolicy::default());
    let built = builder.policy(SpoilerPolicy::StrictUpTo(pos)).build();
    let req = built.build_chat_request("custom-model", "What happened so far?");

    let provider = build_provider_with_transport(
        ProviderConfig::new(ProviderKind::OpenAi).with_api_key("sk-mock"),
        transport,
    )
    .unwrap();
    let reply = provider.complete(&req).unwrap();
    assert_eq!(reply.content, "Safe answer");

    let wire_body = &captured.lock().unwrap()[0];
    for canary in ALL_CANARIES {
        assert!(!wire_body.contains(canary), "WIRE LEAK: {canary}");
    }
    assert!(wire_body.contains(ALLOWED_BEFORE_CURSOR));
}

#[cfg(feature = "http-ureq")]
#[test]
fn wire_level_ureq_spoiler_proof() {
    use common::{MockHttpServer, MockResponse};
    use kruthi_ai::build_provider;

    let server = MockHttpServer::start(|_req| {
        MockResponse::ok_json(
            r#"{"model":"gpt-4o","choices":[{"message":{"content":"Spoiler-free answer"},"finish_reason":"stop"}]}"#,
        )
    });

    let (builder, pos) = build_fixture(SpoilerPolicy::default());
    let built = builder.policy(SpoilerPolicy::StrictUpTo(pos)).build();
    let req = built.build_chat_request("gpt-4o", "Summarize without spoilers.");

    let provider = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/v1", server.base_url()))
            .with_api_key("sk-wire-test"),
    )
    .unwrap();
    let resp = provider.complete(&req).unwrap();
    assert_eq!(resp.content, "Spoiler-free answer");

    let recorded = server.requests();
    assert_eq!(recorded.len(), 1);
    for canary in ALL_CANARIES {
        assert!(
            !recorded[0].body.contains(canary),
            "HTTP WIRE LEAK: {canary}"
        );
    }
    assert!(recorded[0].body.contains(ALLOWED_BEFORE_CURSOR));
}

#[cfg(not(feature = "http-ureq"))]
#[test]
fn build_provider_returns_transport_unavailable_when_no_default_features() {
    let err = kruthi_ai::build_provider(ProviderConfig::new(ProviderKind::OpenAiCompatible))
        .err()
        .expect("should return TransportUnavailable");
    assert!(matches!(err, kruthi_ai::AiError::TransportUnavailable(_)));
}
