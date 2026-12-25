//! Integration tests for `kruthi-cli` subcommands, JSON output hygiene, and exit codes.

use std::process::Command;

use kruthi_core::{generate_sample_epub, EpubVersion};

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_kruthi-cli")
}

#[test]
fn cli_usage_and_missing_file_exit_codes() {
    // Missing subcommand -> exit code 2
    let out = Command::new(cli_bin()).output().expect("run kruthi-cli");
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());

    // Invalid geometry -> exit code 2
    let out = Command::new(cli_bin())
        .args(["paginate", "book.epub", "--width", "-10"])
        .output()
        .expect("run paginate invalid");
    assert_eq!(out.status.code(), Some(2));

    // Missing EPUB file -> exit code 1
    let out = Command::new(cli_bin())
        .args(["inspect", "/nonexistent/kruthi_missing_book.epub"])
        .output()
        .expect("run inspect missing");
    assert_eq!(out.status.code(), Some(1));

    // Missing --epub in bench -> exit code 1
    let out = Command::new(cli_bin())
        .args(["bench", "--epub", "/nonexistent/kruthi_missing_book.epub"])
        .output()
        .expect("run bench missing");
    assert_eq!(out.status.code(), Some(1));
}

#[test]
fn cli_inspect_paginate_search_and_bench_json_roundtrip() {
    let bytes = generate_sample_epub(EpubVersion::V3).expect("sample epub");
    let unique = format!(
        "kruthi-cli-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let epub_path = std::env::temp_dir().join(format!("{unique}.epub"));
    let db_path = std::env::temp_dir().join(format!("{unique}.sqlite"));
    std::fs::write(&epub_path, &bytes).expect("write epub");
    let epub_str = epub_path.to_str().unwrap();
    let db_str = db_path.to_str().unwrap();

    // 0. links --json shows where a footnote link leads, and the note
    let out = Command::new(cli_bin())
        .args(["links", epub_str, "--chapter", "0", "--json"])
        .output()
        .expect("run links");
    assert!(out.status.success());
    let links: serde_json::Value = serde_json::from_slice(&out.stdout).expect("links json");
    assert_eq!(links["link_count"], 1);
    let target = &links["links"][0]["target"];
    assert_eq!(target["kind"], "place");
    assert_eq!(target["place"]["is_exact"], true);
    assert_eq!(target["note"]["label"], "1");
    assert_eq!(target["note"]["text"], "Footnote text for reference one.");

    let out = Command::new(cli_bin())
        .args(["links", epub_str])
        .output()
        .expect("run links");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("note 1: Footnote text for reference one."), "{text}");
    let out = Command::new(cli_bin())
        .args(["links", epub_str, "--limit", "0"])
        .output()
        .expect("run links");
    assert!(String::from_utf8_lossy(&out.stdout).contains("No links"));

    // 1. inspect --json (must be byte-for-byte deterministic)
    let out = Command::new(cli_bin())
        .args(["inspect", epub_str, "--json"])
        .output()
        .expect("inspect");
    assert_eq!(out.status.code(), Some(0));
    let out_repeat = Command::new(cli_bin())
        .args(["inspect", epub_str, "--json"])
        .output()
        .expect("inspect repeat");
    assert_eq!(out_repeat.status.code(), Some(0));
    assert_eq!(out.stdout, out_repeat.stdout);
    let inspected: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid inspect json");
    assert!(inspected["spine_count"].as_u64().unwrap_or(0) >= 2);
    assert!(inspected.get("open_ms").is_none());

    // 2. paginate --json --page 0 (must be byte-for-byte deterministic and expose page text)
    let out = Command::new(cli_bin())
        .args(["paginate", epub_str, "--chapter", "0", "--page", "0", "--json"])
        .output()
        .expect("paginate");
    assert_eq!(out.status.code(), Some(0));
    let out_repeat = Command::new(cli_bin())
        .args(["paginate", epub_str, "--chapter", "0", "--page", "0", "--json"])
        .output()
        .expect("paginate repeat");
    assert_eq!(out_repeat.status.code(), Some(0));
    assert_eq!(out.stdout, out_repeat.stdout);
    let paginated: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("valid paginate json");
    assert!(paginated["page_count"].as_u64().unwrap_or(0) >= 1);
    assert!(paginated.get("layout_ms").is_none());
    assert!(paginated["pages"][0]["text"].as_str().is_some());
    assert!(paginated["selected_page"]["items"].is_array());

    // 3. search --db --json (first run indexes, second run reuses persisted index)
    let out1 = Command::new(cli_bin())
        .args(["search", epub_str, "Kruthi", "--db", db_str, "--json"])
        .output()
        .expect("search 1");
    assert_eq!(out1.status.code(), Some(0));
    let s1: serde_json::Value = serde_json::from_slice(&out1.stdout).expect("valid search json 1");
    assert_eq!(s1["indexed"], serde_json::Value::Bool(true));

    let out2 = Command::new(cli_bin())
        .args(["search", epub_str, "Kruthi", "--db", db_str, "--json"])
        .output()
        .expect("search 2");
    assert_eq!(out2.status.code(), Some(0));
    let s2: serde_json::Value = serde_json::from_slice(&out2.stdout).expect("valid search json 2");
    assert_eq!(s2["indexed"], serde_json::Value::Bool(false));

    // 4. bench --chapters 2 --words-per-chapter 200 --iterations 2 --json
    let out_bench = Command::new(cli_bin())
        .args([
            "bench",
            "--chapters",
            "2",
            "--words-per-chapter",
            "200",
            "--iterations",
            "2",
            "--json",
        ])
        .output()
        .expect("bench");
    assert_eq!(out_bench.status.code(), Some(0));
    let bench_json: serde_json::Value =
        serde_json::from_slice(&out_bench.stdout).expect("valid bench json");
    assert_eq!(bench_json["chapter_count"], serde_json::json!(2));
    assert!(bench_json["metrics"]["open_ms"].as_f64().is_some());
    assert!(bench_json["budgets"]["search_ms"]["target"].as_f64() == Some(5.0));

    let _ = std::fs::remove_file(&epub_path);
    let _ = std::fs::remove_file(&db_path);
    let _ = std::fs::remove_file(format!("{db_str}-wal"));
    let _ = std::fs::remove_file(format!("{db_str}-shm"));
}

#[test]
fn adversarial_bench_unbounded_args_exit_code_2_with_empty_stdout() {
    let cases: &[&[&str]] = &[
        &[
            "bench",
            "--chapters",
            "1",
            "--words-per-chapter",
            "10",
            "--iterations",
            "4294967295",
        ],
        &[
            "bench",
            "--chapters",
            "100000000",
            "--words-per-chapter",
            "10",
            "--iterations",
            "1",
        ],
        &[
            "bench",
            "--chapters",
            "1",
            "--words-per-chapter",
            "1000000",
            "--iterations",
            "1",
        ],
        &[
            "bench",
            "--chapters",
            "10000",
            "--words-per-chapter",
            "10000",
            "--iterations",
            "1",
        ],
    ];

    for args in cases {
        let out = Command::new(cli_bin())
            .args(*args)
            .output()
            .expect("run kruthi-cli bench");
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit code 2 for args {args:?}, got {:?}, stderr={}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.stdout.is_empty(),
            "expected empty stdout on arg error for {args:?}, got: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            !out.stderr.is_empty(),
            "expected diagnostic message on stderr for {args:?}"
        );
    }
}

