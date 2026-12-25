"""Tier 4 — Real-World Application Scenarios & Release Performance Gates.

Covers a realistic 12-chapter multi-viewport + persistent-DB reading workflow,
the release-mode 100-chapter / 1M-word stress benchmark proving all 5 hard
performance budgets (<20ms open, <10ms layout, <5ms search, <1ms page turn,
<40MB RSS), explicit-path release bench, and workspace cargo test/clippy gates.
"""

from __future__ import annotations

from assertions import (
    assert_deterministic_json,
    assert_exit_code,
    assert_performance_budgets,
    collect_strings,
    extract_chapter_count,
    extract_page_count,
    extract_search_hits,
    has_display_content,
    parse_json_stdout,
    strings_contain,
)
from fixtures import make_realistic_book
from harness import TestContext, register_test


@register_test(
    id="T4.01",
    tier=4,
    name="realistic_12_chapter_book_workflow",
    description="End-to-end 12-chapter book workflow: inspect -> mobile/desktop paginate -> persistent DB search.",
    tags=("scenario", "realistic", "workflow"),
    timeout_multiplier=2.0,
)
def test_realistic_12_chapter_book_workflow(ctx: TestContext) -> None:
    spec = make_realistic_book(ctx.work_dir)
    db_path = ctx.work_dir / "realistic.db"

    # 1. Inspect metadata, chapter count, and nested Part -> Chapter TOC
    res_i = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_i, 0, context="inspect realistic_book")
    i_data = parse_json_stdout(res_i)
    assert extract_chapter_count(i_data) == 12
    i_strings = collect_strings(i_data)
    assert strings_contain(i_strings, "Chronicles of the Twelve Crossings")
    for toc_label in ("Part 1", "Part 2", "Part 3", "Chapter 1: Crossing 1", "Chapter 12: Crossing 12"):
        assert strings_contain(i_strings, toc_label), f"Missing TOC label {toc_label!r}"

    # 2. Paginate chapters 0, 5, 11 on mobile (390x844) vs desktop (1024x768)
    for ch in (0, 5, 11):
        res_mobile = ctx.cli.paginate(
            spec.path, chapter=ch, width=390, height=844, font_size=17, line_height=1.5, margin=20, json_output=True
        )
        res_desktop = ctx.cli.paginate(
            spec.path, chapter=ch, width=1024, height=768, font_size=16, line_height=1.4, margin=40, json_output=True
        )
        assert_exit_code(res_mobile, 0, context=f"paginate mobile ch{ch}")
        assert_exit_code(res_desktop, 0, context=f"paginate desktop ch{ch}")
        p_mobile = extract_page_count(parse_json_stdout(res_mobile))
        p_desktop = extract_page_count(parse_json_stdout(res_desktop))
        assert p_mobile > p_desktop >= 1, (
            f"ch{ch}: expected mobile pages ({p_mobile}) > desktop pages ({p_desktop})"
        )

    # Determinism & display-list check on page 0
    res_p0_a = ctx.cli.paginate(spec.path, chapter=5, page=0, width=390, height=844, json_output=True)
    res_p0_b = ctx.cli.paginate(spec.path, chapter=5, page=0, width=390, height=844, json_output=True)
    assert_deterministic_json(res_p0_a, res_p0_b, context="realistic book page 0 determinism")
    assert has_display_content(parse_json_stdout(res_p0_a))

    # 3. Persistent DB search across single-word, multi-word phrase, unique chapter sentinels, and --limit
    res_motif = ctx.cli.search(
        spec.path, spec.sentinels["recurring_motif"], db=db_path, limit=5, json_output=True
    )
    assert_exit_code(res_motif, 0, context="search recurring motif --limit 5")
    motif_hits = extract_search_hits(parse_json_stdout(res_motif))
    assert 1 <= len(motif_hits) <= 5

    res_phrase = ctx.cli.search(
        spec.path, spec.sentinels["multiword_phrase"], db=db_path, json_output=True
    )
    assert_exit_code(res_phrase, 0, context="search multi-word phrase")
    assert len(extract_search_hits(parse_json_stdout(res_phrase))) >= 1

    for ch_key in ("ch0", "ch5", "ch11"):
        tok = spec.sentinels[ch_key]
        res_u = ctx.cli.search(spec.path, tok, db=db_path, json_output=True)
        assert_exit_code(res_u, 0, context=f"search unique {ch_key}")
        assert len(extract_search_hits(parse_json_stdout(res_u))) >= 1


@register_test(
    id="T4.02",
    tier=4,
    name="release_stress_bench_strict_budgets",
    description="Release bench on 100ch x 10k words (~1M words / ~3,000pp) passes --strict and all 5 hard budgets.",
    tags=("bench", "performance", "strict", "release"),
    requires_release=True,
    timeout_multiplier=6.0,
)
def test_release_stress_bench_strict_budgets(ctx: TestContext) -> None:
    res = ctx.cli.bench(
        chapters=100,
        words_per_chapter=10000,
        strict=True,
        json_output=True,
    )
    assert_exit_code(
        res,
        0,
        context="release bench --chapters 100 --words-per-chapter 10000 --strict --json",
    )
    data = parse_json_stdout(res)
    matched = assert_performance_budgets(data, enforce_thresholds=True)
    ctx.details["bench_metrics"] = matched or data


@register_test(
    id="T4.03",
    tier=4,
    name="release_bench_explicit_paths_iterations",
    description="Release bench with explicit --epub, --db, and --iterations 3 passes --strict cleanly.",
    tags=("bench", "performance", "release"),
    requires_release=True,
    timeout_multiplier=6.0,
)
def test_release_bench_explicit_paths_iterations(ctx: TestContext) -> None:
    epub_path = make_realistic_book(ctx.work_dir).path
    db_path = ctx.work_dir / "stress_explicit.db"
    res = ctx.cli.bench(
        chapters=20,
        words_per_chapter=2000,
        epub=epub_path,
        db=db_path,
        iterations=3,
        strict=True,
        json_output=True,
    )
    assert_exit_code(res, 0, context="release bench explicit paths --strict")
    data = parse_json_stdout(res)
    ctx.details["bench_metrics"] = assert_performance_budgets(data, enforce_thresholds=True)
    assert db_path.is_file() and db_path.stat().st_size > 0, (
        f"Expected DB artifact at {db_path}"
    )


@register_test(
    id="T4.04",
    tier=4,
    name="workspace_cargo_test_gate",
    description="Run `cargo test --workspace` and verify 100% pass across all 6 crates.",
    tags=("cargo", "workspace", "gate"),
    timeout_multiplier=10.0,
)
def test_workspace_cargo_test_gate(ctx: TestContext) -> None:
    res = ctx.cargo.test_workspace(timeout=ctx.base_timeout)
    assert_exit_code(res, 0, context="cargo test --workspace")


@register_test(
    id="T4.05",
    tier=4,
    name="workspace_cargo_clippy_gate",
    description="Run `cargo clippy --workspace --all-targets -- -D warnings` with zero warnings.",
    tags=("cargo", "clippy", "gate"),
    timeout_multiplier=10.0,
)
def test_workspace_cargo_clippy_gate(ctx: TestContext) -> None:
    res = ctx.cargo.clippy_workspace(timeout=ctx.base_timeout)
    assert_exit_code(res, 0, context="cargo clippy --workspace --all-targets -- -D warnings")
