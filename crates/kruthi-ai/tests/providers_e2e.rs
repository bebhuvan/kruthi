#![cfg(feature = "http-ureq")]

mod common;

use std::ops::ControlFlow;
use std::time::Duration;

use common::{MockHttpServer, MockResponse};
use kruthi_ai::{
    build_provider, AiError, ChatMessage, ChatRequest, ProviderConfig, ProviderKind, StreamEvent,
};

#[test]
fn openai_models_complete_stream_custom_model_and_cancel() {
    let server = MockHttpServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/models") => MockResponse::ok_json(
            r#"{"data":[{"id":"gpt-4o","name":"GPT-4o","context_length":128000},{"id":"o3-mini"}]}"#,
        ),
        ("POST", "/v1/chat/completions") => {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                MockResponse::Sse {
                    chunks: vec![
                        "data: {\"id\":\"1\",\"model\":\"gpt-6-future-2027\",\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n".into(),
                        "data: {\"id\":\"1\",\"model\":\"gpt-6-future-2027\",\"choices\":[{\"delta\":{\"content\":\"world\"}}]}\n\n".into(),
                        "data: {\"id\":\"1\",\"model\":\"gpt-6-future-2027\",\"choices\":[{\"delta\":{\"content\":\"!\" },\"finish_reason\":\"stop\"}]}\n\n".into(),
                        "data: {\"id\":\"1\",\"model\":\"gpt-6-future-2027\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":3,\"total_tokens\":13}}\n\n".into(),
                        "data: [DONE]\n\n".into(),
                    ],
                    delay_between_chunks: None,
                }
            } else {
                MockResponse::ok_json(
                    r#"{"model":"gpt-6-future-2027","choices":[{"message":{"role":"assistant","content":"Non-stream reply"},"finish_reason":"stop"}],"usage":{"prompt_tokens":12,"completion_tokens":4,"total_tokens":16}}"#,
                )
            }
        }
        _ => MockResponse::json_status(404, r#"{"error":{"message":"not found"}}"#),
    });

    let cfg = ProviderConfig::new(ProviderKind::OpenAi)
        .with_base_url(format!("{}/v1", server.base_url()))
        .with_api_key("sk-test-openai");
    let provider = build_provider(cfg).unwrap();
    assert_eq!(provider.kind(), ProviderKind::OpenAi);

    // 1. Dynamic /models discovery.
    let models = provider.list_models().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "gpt-4o");
    assert_eq!(models[0].provider, ProviderKind::OpenAi);
    assert_eq!(models[0].context_window, Some(128000));

    // 2. Arbitrary custom model ID in complete().
    let req = ChatRequest::new(
        "gpt-6-future-2027",
        vec![
            ChatMessage::system("You are a book companion."),
            ChatMessage::user("Summarize chapter 1."),
        ],
    )
    .with_max_tokens(256)
    .with_temperature(0.2);

    let resp = provider.complete(&req).unwrap();
    assert_eq!(resp.model, "gpt-6-future-2027");
    assert_eq!(resp.content, "Non-stream reply");
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(resp.usage.unwrap().total_tokens, 16);

    // 3. Multi-chunk SSE stream including empty-choices usage chunk.
    let mut deltas = Vec::new();
    let mut saw_usage = None;
    let mut saw_done = false;
    let streamed = provider
        .stream(&req, &mut |ev| {
            match ev {
                StreamEvent::TextDelta(t) => deltas.push(t),
                StreamEvent::Usage(u) => saw_usage = Some(u),
                StreamEvent::Done { .. } => saw_done = true,
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(deltas, vec!["Hello ", "world", "!"]);
    assert_eq!(streamed.content, "Hello world!");
    assert_eq!(saw_usage.unwrap().total_tokens, 13);
    assert!(saw_done);

    // 4. Mid-stream cancellation via ControlFlow::Break(()).
    let mut cancelled_deltas = Vec::new();
    let mut saw_done_after_cancel = false;
    let partial = provider
        .stream(&req, &mut |ev| match ev {
            StreamEvent::TextDelta(t) => {
                cancelled_deltas.push(t);
                if cancelled_deltas.len() == 2 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }
            StreamEvent::Done { .. } => {
                saw_done_after_cancel = true;
                ControlFlow::Continue(())
            }
            StreamEvent::Usage(_) => ControlFlow::Continue(()),
        })
        .unwrap();
    assert_eq!(cancelled_deltas, vec!["Hello ", "world"]);
    assert_eq!(partial.content, "Hello world");
    assert!(!saw_done_after_cancel);

    // Verify wire headers and arbitrary custom model ID.
    let recorded = server.requests();
    assert_eq!(
        recorded[0].headers.get("authorization").map(String::as_str),
        Some("Bearer sk-test-openai")
    );
    let sent_body: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
    assert_eq!(sent_body["model"], "gpt-6-future-2027");
}

#[test]
fn anthropic_models_complete_stream_and_cancel() {
    let server = MockHttpServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/models") => MockResponse::ok_json(
            r#"{"data":[{"id":"claude-sonnet-4-20250514","display_name":"Claude Sonnet 4"}]}"#,
        ),
        ("POST", "/v1/messages") => {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                MockResponse::sse(vec![
                    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"model\":\"claude-5-opus-20270501\",\"usage\":{\"input_tokens\":25}}}\n\n".into(),
                    "event: ping\ndata: {\"type\":\"ping\"}\n\n".into(),
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Chapter \"}}\n\n".into(),
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"summary\"}}\n\n".into(),
                    "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\" complete.\"}}\n\n".into(),
                    "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":9}}\n\n".into(),
                    "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into(),
                ])
            } else {
                MockResponse::ok_json(
                    r#"{"model":"claude-5-opus-20270501","content":[{"type":"text","text":"Anthropic reply."}],"stop_reason":"end_turn","usage":{"input_tokens":20,"output_tokens":7}}"#,
                )
            }
        }
        _ => MockResponse::json_status(404, r#"{"error":{"message":"not found"}}"#),
    });

    let cfg = ProviderConfig::new(ProviderKind::Anthropic)
        .with_base_url(server.base_url())
        .with_api_key("sk-ant-test");
    let provider = build_provider(cfg).unwrap();
    assert_eq!(provider.kind(), ProviderKind::Anthropic);

    let models = provider.list_models().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "claude-sonnet-4-20250514");
    assert_eq!(models[0].display_name.as_deref(), Some("Claude Sonnet 4"));

    let req = ChatRequest::new(
        "claude-5-opus-20270501",
        vec![
            ChatMessage::system("Rule 1"),
            ChatMessage::system("Rule 2"),
            ChatMessage::user("Explain the motif."),
        ],
    );

    let resp = provider.complete(&req).unwrap();
    assert_eq!(resp.content, "Anthropic reply.");
    assert_eq!(resp.finish_reason.as_deref(), Some("end_turn"));
    assert_eq!(resp.usage.unwrap().total_tokens, 27);

    // Full SSE stream.
    let mut deltas = Vec::new();
    let streamed = provider
        .stream(&req, &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                deltas.push(t);
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(deltas, vec!["Chapter ", "summary", " complete."]);
    assert_eq!(streamed.content, "Chapter summary complete.");
    assert_eq!(streamed.usage.unwrap().prompt_tokens, 25);
    assert_eq!(streamed.usage.unwrap().completion_tokens, 9);
    assert_eq!(streamed.usage.unwrap().total_tokens, 34);

    // Mid-stream cancellation.
    let mut count = 0;
    let partial = provider
        .stream(&req, &mut |ev| {
            if matches!(ev, StreamEvent::TextDelta(_)) {
                count += 1;
                if count == 2 {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(partial.content, "Chapter summary");

    // Verify headers, top-level system extraction, and default max_tokens.
    let recorded = server.requests();
    assert_eq!(
        recorded[1].headers.get("x-api-key").map(String::as_str),
        Some("sk-ant-test")
    );
    assert_eq!(
        recorded[1]
            .headers
            .get("anthropic-version")
            .map(String::as_str),
        Some("2023-06-01")
    );
    let wire: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
    assert_eq!(wire["model"], "claude-5-opus-20270501");
    assert_eq!(wire["system"], "Rule 1\n\nRule 2");
    assert_eq!(wire["max_tokens"], 4096);
    assert_eq!(wire["messages"].as_array().unwrap().len(), 1);
}

#[test]
fn gemini_models_complete_stream_and_cancel() {
    let server = MockHttpServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1beta/models") => MockResponse::ok_json(
            r#"{"models":[{"name":"models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro","inputTokenLimit":1048576}]}"#,
        ),
        ("POST", "/v1beta/models/gemini-3.5-ultra-exp:generateContent") => MockResponse::ok_json(
            r#"{"modelVersion":"gemini-3.5-ultra-exp","candidates":[{"content":{"parts":[{"text":"Gemini "},{"text":"answer"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":15,"candidatesTokenCount":6,"totalTokenCount":21}}"#,
        ),
        ("POST", "/v1beta/models/gemini-3.5-ultra-exp:streamGenerateContent?alt=sse") => {
            MockResponse::sse(vec![
                "data: {\"modelVersion\":\"gemini-3.5-ultra-exp\",\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Part 1 \"}]}}]}\n\n".into(),
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Part 2 \"}]}}]}\n\n".into(),
                "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Part 3\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":11,\"candidatesTokenCount\":5,\"totalTokenCount\":16}}\n\n".into(),
            ])
        }
        _ => MockResponse::json_status(404, r#"{"error":{"message":"not found"}}"#),
    });

    let cfg = ProviderConfig::new(ProviderKind::Gemini)
        .with_base_url(server.base_url())
        .with_api_key("AIza-test-key");
    let provider = build_provider(cfg).unwrap();
    assert_eq!(provider.kind(), ProviderKind::Gemini);

    let models = provider.list_models().unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].id, "gemini-2.5-pro");
    assert_eq!(models[0].context_window, Some(1_048_576));

    // Also test that passing "models/gemini-3.5-ultra-exp" strips duplicate "models/".
    let req = ChatRequest::new(
        "models/gemini-3.5-ultra-exp",
        vec![
            ChatMessage::system("No spoilers."),
            ChatMessage::user("Who is the narrator?"),
            ChatMessage::assistant("The narrator is Ishmael."),
            ChatMessage::user("Where does he sail?"),
        ],
    );

    let resp = provider.complete(&req).unwrap();
    assert_eq!(resp.content, "Gemini answer");
    assert_eq!(resp.finish_reason.as_deref(), Some("STOP"));
    assert_eq!(resp.usage.unwrap().total_tokens, 21);

    let mut deltas = Vec::new();
    let streamed = provider
        .stream(&req, &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                deltas.push(t);
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(deltas, vec!["Part 1 ", "Part 2 ", "Part 3"]);
    assert_eq!(streamed.content, "Part 1 Part 2 Part 3");
    assert_eq!(streamed.usage.unwrap().total_tokens, 16);

    // Mid-stream cancellation.
    let mut seen = 0;
    let partial = provider
        .stream(&req, &mut |ev| {
            if matches!(ev, StreamEvent::TextDelta(_)) {
                seen += 1;
                if seen == 2 {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(partial.content, "Part 1 Part 2 ");

    // Verify API key is in header (never in query string) and roles are mapped properly.
    let recorded = server.requests();
    for r in &recorded {
        assert!(!r.path.contains("AIza-test-key"));
        assert_eq!(
            r.headers.get("x-goog-api-key").map(String::as_str),
            Some("AIza-test-key")
        );
    }
    let wire: serde_json::Value = serde_json::from_str(&recorded[1].body).unwrap();
    assert_eq!(
        wire["systemInstruction"]["parts"][0]["text"],
        "No spoilers."
    );
    assert_eq!(wire["contents"][0]["role"], "user");
    assert_eq!(wire["contents"][1]["role"], "model");
    assert_eq!(wire["contents"][2]["role"], "user");
}

#[test]
fn openrouter_extra_headers_and_sse_comment_keepalives() {
    let server = MockHttpServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/v1/models") => MockResponse::ok_json(
            r#"{"data":[{"id":"future-lab/model-x:free","name":"Model X","context_length":200000}]}"#,
        ),
        ("POST", "/api/v1/chat/completions") => {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                MockResponse::sse(vec![
                    ": OPENROUTER PROCESSING\n\n".into(),
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Alpha \"}}]}\n\n".into(),
                    ": OPENROUTER PROCESSING\n".into(),
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Beta\"}}]}\n\n".into(),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                MockResponse::ok_json(
                    r#"{"model":"future-lab/model-x:free","choices":[{"message":{"content":"OpenRouter OK"},"finish_reason":"stop"}]}"#,
                )
            }
        }
        _ => MockResponse::json_status(404, r#"{"error":{"message":"not found"}}"#),
    });

    let cfg = ProviderConfig::new(ProviderKind::OpenRouter)
        .with_base_url(format!("{}/api/v1", server.base_url()))
        .with_api_key("sk-or-test")
        .with_header("HTTP-Referer", "https://kruthi.reader")
        .with_header("X-Title", "Kruthi");
    let provider = build_provider(cfg).unwrap();

    let models = provider.list_models().unwrap();
    assert_eq!(models[0].id, "future-lab/model-x:free");
    assert_eq!(models[0].provider, ProviderKind::OpenRouter);

    let req = ChatRequest::new(
        "future-lab/model-x:free",
        vec![ChatMessage::user("Hello OpenRouter")],
    );
    assert_eq!(provider.complete(&req).unwrap().content, "OpenRouter OK");

    let mut deltas = Vec::new();
    let streamed = provider
        .stream(&req, &mut |ev| {
            if let StreamEvent::TextDelta(t) = ev {
                deltas.push(t);
            }
            ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(deltas, vec!["Alpha ", "Beta"]);
    assert_eq!(streamed.content, "Alpha Beta");

    let recorded = server.requests();
    assert_eq!(
        recorded[0].headers.get("http-referer").map(String::as_str),
        Some("https://kruthi.reader")
    );
    assert_eq!(
        recorded[0].headers.get("x-title").map(String::as_str),
        Some("Kruthi")
    );
}

#[test]
fn ollama_openai_compatible_tags_fallback_optional_auth_and_stream() {
    let server = MockHttpServer::start(|req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/models") => {
            MockResponse::json_status(404, r#"{"error":"endpoint not found"}"#)
        }
        ("GET", "/api/tags") => MockResponse::ok_json(
            r#"{"models":[{"name":"qwen3:32b-q4_K_M","model":"qwen3:32b-q4_K_M"},{"name":"llama3.2:latest"}]}"#,
        ),
        ("POST", "/v1/chat/completions") => {
            let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
            if body.get("stream").and_then(|v| v.as_bool()) == Some(true) {
                MockResponse::sse(vec![
                    "data: {\"choices\":[{\"delta\":{\"content\":\"Local \"}}]}\n\n".into(),
                    "data: {\"choices\":[{\"delta\":{\"content\":\"model\"}}]}\n\n".into(),
                    "data: [DONE]\n\n".into(),
                ])
            } else {
                MockResponse::ok_json(
                    r#"{"model":"qwen3:32b-q4_K_M","choices":[{"message":{"content":"Local complete"},"finish_reason":"stop"}]}"#,
                )
            }
        }
        _ => MockResponse::json_status(404, r#"{"error":"not found"}"#),
    });

    // No API key supplied -> Authorization header must be omitted completely.
    let cfg = ProviderConfig::new(ProviderKind::OpenAiCompatible)
        .with_base_url(format!("{}/v1", server.base_url()));
    let provider = build_provider(cfg).unwrap();

    // Falls back cleanly from 404 /v1/models to /api/tags.
    let models = provider.list_models().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0].id, "qwen3:32b-q4_K_M");
    assert_eq!(models[1].id, "llama3.2:latest");
    assert_eq!(models[0].provider, ProviderKind::OpenAiCompatible);

    let req = ChatRequest::new("qwen3:32b-q4_K_M", vec![ChatMessage::user("Hi local")]);
    assert_eq!(provider.complete(&req).unwrap().content, "Local complete");

    let streamed = provider
        .stream(&req, &mut |_| ControlFlow::Continue(()))
        .unwrap();
    assert_eq!(streamed.content, "Local model");

    for r in server.requests() {
        assert!(!r.headers.contains_key("authorization"));
    }
}

#[test]
fn ollama_fallback_does_not_swallow_auth_errors() {
    let server = MockHttpServer::start(|req| match req.path.as_str() {
        "/v1/models" => MockResponse::json_status(401, r#"{"error":{"message":"invalid token"}}"#),
        "/api/tags" => MockResponse::ok_json(r#"{"models":[{"name":"should-not-be-called"}]}"#),
        _ => MockResponse::json_status(404, "{}"),
    });

    let cfg = ProviderConfig::new(ProviderKind::OpenAiCompatible)
        .with_base_url(format!("{}/v1", server.base_url()))
        .with_api_key("bad-token");
    let provider = build_provider(cfg).unwrap();

    let err = provider.list_models().unwrap_err();
    assert!(matches!(err, AiError::Auth { status: 401, .. }));
    // Confirm /api/tags was never hit.
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn error_mapping_401_429_500_malformed_json_and_inline_stream_error() {
    let server = MockHttpServer::start(|req| match req.path.as_str() {
        "/auth/v1/models" => {
            MockResponse::json_status(401, r#"{"error":{"message":"Invalid API key"}}"#)
        }
        "/rate/v1/models" => MockResponse::json_status_with_headers(
            429,
            vec![("Retry-After".into(), "30".into())],
            r#"{"error":{"message":"Rate limit exceeded"}}"#,
        ),
        "/err500/v1/models" => {
            MockResponse::json_status(500, r#"{"error":{"message":"Internal boom"}}"#)
        }
        "/badjson/v1/models" => MockResponse::ok_json("{not valid json"),
        "/streamerr/v1/chat/completions" => MockResponse::sse(vec![
            "data: {\"error\":{\"message\":\"upstream overloaded\"}}\n\n".into(),
        ]),
        _ => MockResponse::json_status(404, "{}"),
    });

    // 401 -> AiError::Auth
    let p_auth = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/auth/v1", server.base_url()))
            .with_api_key("k"),
    )
    .unwrap();
    match p_auth.list_models().unwrap_err() {
        AiError::Auth { status, message } => {
            assert_eq!(status, 401);
            assert!(message.contains("Invalid API key"));
        }
        other => panic!("expected Auth, got {other:?}"),
    }

    // 429 -> AiError::RateLimited with Retry-After
    let p_rate = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/rate/v1", server.base_url()))
            .with_api_key("k"),
    )
    .unwrap();
    match p_rate.list_models().unwrap_err() {
        AiError::RateLimited {
            status,
            retry_after_secs,
            message,
        } => {
            assert_eq!(status, 429);
            assert_eq!(retry_after_secs, Some(30));
            assert!(message.contains("Rate limit"));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }

    // 500 -> AiError::HttpStatus
    let p_500 = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/err500/v1", server.base_url()))
            .with_api_key("k"),
    )
    .unwrap();
    match p_500.list_models().unwrap_err() {
        AiError::HttpStatus { status, message } => {
            assert_eq!(status, 500);
            assert!(message.contains("Internal boom"));
        }
        other => panic!("expected HttpStatus 500, got {other:?}"),
    }

    // Malformed JSON -> AiError::Parse
    let p_bad = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/badjson/v1", server.base_url()))
            .with_api_key("k"),
    )
    .unwrap();
    assert!(matches!(p_bad.list_models().unwrap_err(), AiError::Parse(_)));

    // Inline SSE stream error -> AiError::Stream
    let p_stream = build_provider(
        ProviderConfig::new(ProviderKind::OpenAi)
            .with_base_url(format!("{}/streamerr/v1", server.base_url()))
            .with_api_key("k"),
    )
    .unwrap();
    let req = ChatRequest::new("gpt-4o", vec![ChatMessage::user("hi")]);
    match p_stream.stream(&req, &mut |_| ControlFlow::Continue(())).unwrap_err() {
        AiError::Stream(msg) => assert!(msg.contains("upstream overloaded")),
        other => panic!("expected Stream error, got {other:?}"),
    }
}

#[test]
fn connection_refused_and_config_validation() {
    // Missing API key for hosted provider -> InvalidConfig.
    let err = build_provider(ProviderConfig::new(ProviderKind::OpenAi))
        .err()
        .expect("missing api_key should fail");
    assert!(matches!(err, AiError::InvalidConfig(_)));

    // Connection refused on an unused loopback port -> Transport error.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = listener.local_addr().unwrap();
    drop(listener);

    let p = build_provider(
        ProviderConfig::new(ProviderKind::OpenAiCompatible)
            .with_base_url(format!("http://{dead_addr}/v1"))
            // Windows tries again for about two seconds before it says that nobody is there.
            .with_timeout_ms(Duration::from_secs(20).as_millis() as u64),
    )
    .unwrap();
    let err = p.list_models().unwrap_err();
    assert!(matches!(err, AiError::Transport(_)), "{err:?}");
}
