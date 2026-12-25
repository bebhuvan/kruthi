"""Tier 1 — Feature Coverage E2E tests (isolated happy-path verification).

Covers EPUB 2 NCX, EPUB 3 Nav, metadata/cover/TOC inspection, pagination with
custom viewport/font/margins/line-height/page, display-list JSON output, FTS5
search with snippets/--db/--limit, bench basic execution, and --json vs human output.
"""

from __future__ import annotations

from assertions import (
    assert_exit_code,
    assert_performance_budgets,
    assert_stdout_non_empty,
    collect_strings,
    extract_chapter_count,
    extract_page_count,
    extract_search_hits,
    has_display_content,
    parse_json_stdout,
    strings_contain,
)
from fixtures import make_valid_epub2, make_valid_epub3
from harness import TestContext, register_test


@register_test(
    id="T1.01",
    tier=1,
    name="inspect_valid_epub2",
    description="Inspect EPUB 2.0.1 with NCX nested TOC and cover (--json and human output).",
    tags=("inspect", "epub2", "ncx", "toc"),
)
def test_inspect_valid_epub2(ctx: TestContext) -> None:
    spec = make_valid_epub2(ctx.work_dir)

    res_json = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_json, 0, context="inspect epub2 --json")
    data = parse_json_stdout(res_json)

    chapters = extract_chapter_count(data)
    assert chapters in (3, 4), f"Expected 3 linear (or 4 total) chapters, got {chapters}"

    strings = collect_strings(data)
    assert spec.expected_title and strings_contain(strings, spec.expected_title), (
        f"Title {spec.expected_title!r} missing from inspect JSON"
    )
    assert spec.expected_author and strings_contain(strings, spec.expected_author), (
        f"Author {spec.expected_author!r} missing from inspect JSON"
    )
    for label in spec.toc_labels:
        assert strings_contain(strings, label), f"NCX TOC label {label!r} missing from inspect JSON"

    res_human = ctx.cli.inspect(spec.path, json_output=False)
    assert_exit_code(res_human, 0, context="inspect epub2 human")
    assert_stdout_non_empty(res_human, context="inspect epub2 human")


@register_test(
    id="T1.02",
    tier=1,
    name="inspect_valid_epub3",
    description="Inspect EPUB 3.0 with Nav nested TOC and cover (--json and human output).",
    tags=("inspect", "epub3", "nav", "toc"),
)
def test_inspect_valid_epub3(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)

    res_json = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_json, 0, context="inspect epub3 --json")
    data = parse_json_stdout(res_json)

    chapters = extract_chapter_count(data)
    assert chapters in (3, 4), f"Expected 3 linear (or 4 total) chapters, got {chapters}"

    strings = collect_strings(data)
    assert spec.expected_title and strings_contain(strings, spec.expected_title), (
        f"Title {spec.expected_title!r} missing from inspect JSON"
    )
    assert spec.expected_author and strings_contain(strings, spec.expected_author), (
        f"Author {spec.expected_author!r} missing from inspect JSON"
    )
    for label in spec.toc_labels:
        assert strings_contain(strings, label), f"Nav TOC label {label!r} missing from inspect JSON"

    res_human = ctx.cli.inspect(spec.path, json_output=False)
    assert_exit_code(res_human, 0, context="inspect epub3 human")
    assert_stdout_non_empty(res_human, context="inspect epub3 human")


@register_test(
    id="T1.03",
    tier=1,
    name="paginate_default_json",
    description="Paginate default chapter of valid EPUB 3 with --json.",
    tags=("paginate", "epub3", "layout"),
)
def test_paginate_default_json(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(spec.path, json_output=True)
    assert_exit_code(res, 0, context="paginate default --json")
    data = parse_json_stdout(res)
    pages = extract_page_count(data)
    assert pages >= 1, f"Expected >= 1 page, got {pages}"
    assert has_display_content(data), f"Expected non-empty display content in paginate JSON: {data!r}"


@register_test(
    id="T1.04",
    tier=1,
    name="paginate_custom_viewport",
    description="Paginate chapter 1 with custom width, height, font-size, line-height, and margin.",
    tags=("paginate", "viewport", "layout"),
)
def test_paginate_custom_viewport(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(
        spec.path,
        chapter=1,
        width=500,
        height=700,
        font_size=16,
        line_height=1.4,
        margin=32,
        json_output=True,
    )
    assert_exit_code(res, 0, context="paginate custom viewport")
    data = parse_json_stdout(res)
    pages = extract_page_count(data)
    assert pages >= 1, f"Expected >= 1 page, got {pages}"


@register_test(
    id="T1.05",
    tier=1,
    name="paginate_specific_page_display_list",
    description="Paginate chapter 0 page 0 and verify non-empty display-list JSON output.",
    tags=("paginate", "display-list"),
)
def test_paginate_specific_page_display_list(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(spec.path, chapter=0, page=0, json_output=True)
    assert_exit_code(res, 0, context="paginate --chapter 0 --page 0 --json")
    data = parse_json_stdout(res)
    assert has_display_content(data), f"Expected display list items/text for page 0: {data!r}"


@register_test(
    id="T1.06",
    tier=1,
    name="paginate_human_output",
    description="Paginate chapter 0 in human-readable mode (no --json).",
    tags=("paginate", "human"),
)
def test_paginate_human_output(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(spec.path, chapter=0, json_output=False)
    assert_exit_code(res, 0, context="paginate human")
    assert_stdout_non_empty(res, context="paginate human")


@register_test(
    id="T1.07",
    tier=1,
    name="search_unique_sentinel_json",
    description="Search for a unique sentinel phrase and verify hit and snippet in JSON output.",
    tags=("search", "fts5"),
)
def test_search_unique_sentinel_json(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    token = spec.sentinels["ch1_unique"]
    res = ctx.cli.search(spec.path, token, json_output=True)
    assert_exit_code(res, 0, context="search unique sentinel")
    data = parse_json_stdout(res)
    hits = extract_search_hits(data)
    assert len(hits) >= 1, f"Expected >= 1 search hit for {token!r}, got {hits!r}"
    assert strings_contain(collect_strings(hits), token), (
        f"Expected token {token!r} in search hit strings: {hits!r}"
    )


@register_test(
    id="T1.08",
    tier=1,
    name="search_limit_enforcement",
    description="Verify --limit caps the number of returned search hits.",
    tags=("search", "fts5", "limit"),
)
def test_search_limit_enforcement(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    common = spec.sentinels["common"]

    res1 = ctx.cli.search(spec.path, common, limit=1, json_output=True)
    assert_exit_code(res1, 0, context="search --limit 1")
    hits1 = extract_search_hits(parse_json_stdout(res1))
    assert len(hits1) == 1, f"Expected exactly 1 hit with --limit 1, got {len(hits1)}"

    res2 = ctx.cli.search(spec.path, common, limit=2, json_output=True)
    assert_exit_code(res2, 0, context="search --limit 2")
    hits2 = extract_search_hits(parse_json_stdout(res2))
    assert 1 <= len(hits2) <= 2, f"Expected 1..2 hits with --limit 2, got {len(hits2)}"


@register_test(
    id="T1.09",
    tier=1,
    name="search_persistent_db_json",
    description="Verify search --db <path> persists a non-empty SQLite database and returns hits.",
    tags=("search", "sqlite", "db"),
)
def test_search_persistent_db_json(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    db_path = ctx.work_dir / "library.db"
    token = spec.sentinels["ch0_unique"]

    res = ctx.cli.search(spec.path, token, db=db_path, json_output=True)
    assert_exit_code(res, 0, context="search --db")
    hits = extract_search_hits(parse_json_stdout(res))
    assert len(hits) >= 1, f"Expected >= 1 hit for {token!r}"
    assert db_path.is_file() and db_path.stat().st_size > 0, (
        f"Expected non-empty SQLite DB at {db_path}"
    )


@register_test(
    id="T1.10",
    tier=1,
    name="search_human_output",
    description="Verify human-readable search output (no --json) exits 0 with non-empty stdout.",
    tags=("search", "human"),
)
def test_search_human_output(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    token = spec.sentinels["ch0_unique"]
    res = ctx.cli.search(spec.path, token, json_output=False)
    assert_exit_code(res, 0, context="search human")
    assert_stdout_non_empty(res, context="search human")


@register_test(
    id="T1.11",
    tier=1,
    name="search_zero_matches_exit_zero",
    description="Verify searching for an absent token exits 0 with an empty hits list.",
    tags=("search", "fts5"),
)
def test_search_zero_matches_exit_zero(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.search(spec.path, "ZZZ_NONEXISTENT_TOKEN_99999", json_output=True)
    assert_exit_code(res, 0, context="search absent token")
    hits = extract_search_hits(parse_json_stdout(res))
    assert len(hits) == 0, f"Expected 0 hits for absent token, got {hits!r}"


@register_test(
    id="T1.12",
    tier=1,
    name="bench_small_json",
    description="Run bench on a small generated stress EPUB with --json and validate metrics.",
    tags=("bench", "synth"),
)
def test_bench_small_json(ctx: TestContext) -> None:
    res = ctx.cli.bench(chapters=5, words_per_chapter=500, json_output=True)
    assert_exit_code(res, 0, context="bench small --json")
    data = parse_json_stdout(res)
    assert_performance_budgets(data, enforce_thresholds=False)


@register_test(
    id="T1.13",
    tier=1,
    name="bench_explicit_paths_and_iterations",
    description="Run bench with explicit --epub, --db, and --iterations flags.",
    tags=("bench", "db", "epub"),
)
def test_bench_explicit_paths_and_iterations(ctx: TestContext) -> None:
    epub_path = make_valid_epub3(ctx.work_dir).path
    db_path = ctx.work_dir / "bench.db"
    res = ctx.cli.bench(
        chapters=5,
        words_per_chapter=500,
        epub=epub_path,
        db=db_path,
        iterations=2,
        json_output=True,
    )
    assert_exit_code(res, 0, context="bench explicit paths")
    data = parse_json_stdout(res)
    assert_performance_budgets(data, enforce_thresholds=False)
    assert db_path.is_file() and db_path.stat().st_size > 0, (
        f"Expected bench to create DB at {db_path}"
    )


@register_test(
    id="T1.14",
    tier=1,
    name="bench_human_output",
    description="Run bench in human-readable mode (no --json) and verify non-empty stdout.",
    tags=("bench", "human"),
)
def test_bench_human_output(ctx: TestContext) -> None:
    res = ctx.cli.bench(chapters=5, words_per_chapter=500, json_output=False)
    assert_exit_code(res, 0, context="bench human")
    assert_stdout_non_empty(res, context="bench human")
