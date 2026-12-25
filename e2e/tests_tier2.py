"""Tier 2 — Boundary & Corner Case E2E tests.

Exercises empty/minimal EPUBs, missing files, corrupt/truncated ZIPs, missing
container.xml, broken OPF XML, path traversal guards, malformed HTML5 recovery,
script/style/form/hidden/display:none stripping, Unicode/BOM/CJK/RTL/emoji,
out-of-bounds chapter/page indices, FTS5 special characters, invalid CLI usage
(exit code 2), and extreme/degenerate viewport & font-size inputs.
"""

from __future__ import annotations

from assertions import (
    assert_exit_code,
    assert_no_panic,
    assert_stderr_non_empty,
    collect_strings,
    extract_page_count,
    extract_search_hits,
    parse_json_stdout,
    strings_contain,
)
from fixtures import (
    make_broken_opf,
    make_corrupt_truncated,
    make_malformed_html_and_scripts,
    make_minimal_empty,
    make_missing_container,
    make_path_traversal,
    make_rich_elements_css,
    make_unicode_cjk_emoji,
    make_valid_epub3,
)
from harness import TestContext, register_test


@register_test(
    id="T2.01",
    tier=2,
    name="minimal_empty_epub",
    description="Inspect, paginate, and search a valid EPUB with an empty chapter body and no TOC.",
    tags=("boundary", "empty", "toc-fallback"),
)
def test_minimal_empty_epub(ctx: TestContext) -> None:
    spec = make_minimal_empty(ctx.work_dir)

    res_i = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_i, 0, context="inspect minimal_empty")
    parse_json_stdout(res_i)

    res_p = ctx.cli.paginate(spec.path, chapter=0, json_output=True)
    assert_exit_code(res_p, 0, context="paginate minimal_empty")
    pages = extract_page_count(parse_json_stdout(res_p))
    assert pages >= 0, f"Expected non-negative page count, got {pages}"

    res_s = ctx.cli.search(spec.path, "anything", json_output=True)
    assert_exit_code(res_s, 0, context="search minimal_empty")
    hits = extract_search_hits(parse_json_stdout(res_s))
    assert len(hits) == 0, f"Expected 0 hits on empty EPUB, got {hits!r}"


@register_test(
    id="T2.02",
    tier=2,
    name="missing_epub_file_exit_1",
    description="Missing EPUB path exits 1 with stderr across inspect, paginate, and search.",
    tags=("error", "exit1"),
)
def test_missing_epub_file_exit_1(ctx: TestContext) -> None:
    missing = ctx.work_dir / "does_not_exist.epub"
    for label, res in (
        ("inspect", ctx.cli.inspect(missing, json_output=True)),
        ("paginate", ctx.cli.paginate(missing, json_output=True)),
        ("search", ctx.cli.search(missing, "hello", json_output=True)),
    ):
        assert_exit_code(res, 1, context=f"{label} missing file")
        assert_stderr_non_empty(res, context=f"{label} missing file")


@register_test(
    id="T2.03",
    tier=2,
    name="corrupt_truncated_zip_exit_1",
    description="Corrupt/truncated ZIP fails cleanly with exit code 1 and stderr.",
    tags=("error", "corrupt", "exit1"),
)
def test_corrupt_truncated_zip_exit_1(ctx: TestContext) -> None:
    spec = make_corrupt_truncated(ctx.work_dir)
    res = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res, 1, context="inspect corrupt_truncated")
    assert_stderr_non_empty(res, context="inspect corrupt_truncated")


@register_test(
    id="T2.04",
    tier=2,
    name="missing_container_xml_exit_1",
    description="Valid ZIP missing META-INF/container.xml fails cleanly with exit code 1.",
    tags=("error", "container", "exit1"),
)
def test_missing_container_xml_exit_1(ctx: TestContext) -> None:
    spec = make_missing_container(ctx.work_dir)
    res = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res, 1, context="inspect missing_container")
    assert_stderr_non_empty(res, context="inspect missing_container")


@register_test(
    id="T2.05",
    tier=2,
    name="broken_opf_xml_exit_1",
    description="Valid container pointing to malformed OPF XML fails cleanly with exit code 1.",
    tags=("error", "opf", "exit1"),
)
def test_broken_opf_xml_exit_1(ctx: TestContext) -> None:
    spec = make_broken_opf(ctx.work_dir)
    res = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res, 1, context="inspect broken_opf")
    assert_stderr_non_empty(res, context="inspect broken_opf")


@register_test(
    id="T2.06",
    tier=2,
    name="path_traversal_guard",
    description="OPF and container path traversal (../../etc/passwd) never leaks host files.",
    tags=("security", "traversal"),
)
def test_path_traversal_guard(ctx: TestContext) -> None:
    spec_manifest = make_path_traversal(ctx.work_dir, variant="manifest")
    spec_container = make_path_traversal(ctx.work_dir, variant="container")

    # Container traversal must fail with exit 1
    res_c = ctx.cli.inspect(spec_container.path, json_output=True)
    assert_exit_code(res_c, 1, context="inspect path_traversal container")
    for tok in spec_container.forbidden_tokens:
        assert tok not in res_c.stdout and tok not in res_c.stderr, (
            f"Host file token {tok!r} leaked via container traversal!"
        )

    # Manifest traversal: must not panic and must never leak /etc/passwd contents
    for label, res in (
        ("inspect", ctx.cli.inspect(spec_manifest.path, json_output=True)),
        ("paginate", ctx.cli.paginate(spec_manifest.path, chapter=0, json_output=True)),
        ("search", ctx.cli.search(spec_manifest.path, "root", json_output=True)),
    ):
        assert_no_panic(res)
        assert_exit_code(res, (0, 1), context=f"{label} path_traversal manifest")
        for tok in spec_manifest.forbidden_tokens:
            assert tok not in res.stdout and tok not in res.stderr, (
                f"Host file token {tok!r} leaked during {label}!"
            )


@register_test(
    id="T2.07",
    tier=2,
    name="malformed_html5_recovery",
    description="Malformed HTML5 (unclosed/mismatched tags) recovers visible prose cleanly.",
    tags=("html5", "recovery"),
)
def test_malformed_html5_recovery(ctx: TestContext) -> None:
    spec = make_malformed_html_and_scripts(ctx.work_dir)
    visible = spec.sentinels["visible"]

    res_p = ctx.cli.paginate(spec.path, chapter=0, json_output=True)
    assert_exit_code(res_p, 0, context="paginate malformed_html5")
    p_data = parse_json_stdout(res_p)
    assert extract_page_count(p_data) >= 1

    res_s = ctx.cli.search(spec.path, visible, json_output=True)
    assert_exit_code(res_s, 0, context="search malformed_html5 visible sentinel")
    hits = extract_search_hits(parse_json_stdout(res_s))
    assert len(hits) >= 1, f"Expected visible sentinel {visible!r} to be indexed after HTML5 recovery"


@register_test(
    id="T2.08",
    tier=2,
    name="strip_scripts_styles_forms_hidden",
    description="Verify <script>, <style>, <form>, hidden, and display:none tokens are stripped.",
    tags=("html5", "css", "security", "stripping"),
)
def test_strip_scripts_styles_forms_hidden(ctx: TestContext) -> None:
    spec = make_malformed_html_and_scripts(ctx.work_dir)

    res_p = ctx.cli.paginate(spec.path, chapter=0, page=0, json_output=True)
    assert_exit_code(res_p, 0, context="paginate page 0 for strip check")
    p_strings = collect_strings(parse_json_stdout(res_p))

    for canary in spec.forbidden_tokens:
        assert not strings_contain(p_strings, canary), (
            f"Stripped canary token {canary!r} leaked into paginate display output!"
        )
        res_s = ctx.cli.search(spec.path, canary, json_output=True)
        assert_exit_code(res_s, 0, context=f"search canary {canary}")
        hits = extract_search_hits(parse_json_stdout(res_s))
        assert len(hits) == 0, (
            f"Stripped canary token {canary!r} was indexed by search: {hits!r}"
        )


@register_test(
    id="T2.09",
    tier=2,
    name="unicode_bom_cjk_rtl_emoji_percent_path",
    description="Verify UTF-8 BOM, accented Latin, CJK, RTL Arabic, emoji, and percent-encoded paths.",
    tags=("unicode", "bom", "cjk", "emoji", "percent-encoding"),
)
def test_unicode_bom_cjk_rtl_emoji_percent_path(ctx: TestContext) -> None:
    spec = make_unicode_cjk_emoji(ctx.work_dir)

    res_i = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_i, 0, context="inspect unicode")
    i_data = parse_json_stdout(res_i)
    assert strings_contain(collect_strings(i_data), "日本語"), "Unicode title missing from inspect JSON"

    # Paginate both ch0 (BOM + CJK + RTL + emoji) and ch1 (percent-encoded href)
    for ch_idx in (0, 1):
        res_p = ctx.cli.paginate(spec.path, chapter=ch_idx, json_output=True)
        assert_exit_code(res_p, 0, context=f"paginate unicode ch{ch_idx}")
        assert extract_page_count(parse_json_stdout(res_p)) >= 1

    # Search percent-encoded chapter sentinel and accented/CJK text
    for key in ("percent_path", "latin", "cjk"):
        needle = spec.sentinels[key]
        res_s = ctx.cli.search(spec.path, needle, json_output=True)
        assert_exit_code(res_s, 0, context=f"search unicode {key}")
        hits = extract_search_hits(parse_json_stdout(res_s))
        assert len(hits) >= 1, f"Expected search hit for unicode sentinel {key}={needle!r}"


@register_test(
    id="T2.10",
    tier=2,
    name="out_of_bounds_chapter_exit_1",
    description="Paginate with out-of-bounds --chapter 9999 exits 1 with stderr.",
    tags=("boundary", "paginate", "exit1"),
)
def test_out_of_bounds_chapter_exit_1(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(spec.path, chapter=9999, json_output=True)
    assert_exit_code(res, 1, context="paginate --chapter 9999")
    assert_stderr_non_empty(res, context="paginate --chapter 9999")


@register_test(
    id="T2.11",
    tier=2,
    name="out_of_bounds_page_exit_1",
    description="Paginate with out-of-bounds --page 9999 exits 1 with stderr.",
    tags=("boundary", "paginate", "exit1"),
)
def test_out_of_bounds_page_exit_1(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.paginate(spec.path, chapter=0, page=9999, json_output=True)
    assert_exit_code(res, 1, context="paginate --page 9999")
    assert_stderr_non_empty(res, context="paginate --page 9999")


@register_test(
    id="T2.12",
    tier=2,
    name="fts5_special_characters_safe",
    description="FTS5 operators, unbalanced quotes, wildcards, and punctuation do not crash search.",
    tags=("search", "fts5", "escaping"),
)
def test_fts5_special_characters_safe(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    tricky_queries = [
        '"foo" AND (bar OR *',
        '"unbalanced quote',
        "NOT OR AND NEAR/3",
        "col:val^2 +-~()[]",
        "***",
    ]
    for q in tricky_queries:
        res = ctx.cli.search(spec.path, q, json_output=True)
        assert_exit_code(res, 0, context=f"search tricky query {q!r}")
        parse_json_stdout(res)

    # Empty query must exit cleanly (0, 1, or 2) with zero panic
    res_empty = ctx.cli.search(spec.path, "", json_output=True)
    assert_exit_code(res_empty, (0, 1, 2), context="search empty query")


@register_test(
    id="T2.13",
    tier=2,
    name="unknown_subcommand_exit_2",
    description="Unknown subcommand exits with CLI usage error code 2 and stderr.",
    tags=("cli", "exit2"),
)
def test_unknown_subcommand_exit_2(ctx: TestContext) -> None:
    res = ctx.cli.run_raw(["bogus-subcommand"])
    assert_exit_code(res, 2, context="unknown subcommand")
    assert_stderr_non_empty(res, context="unknown subcommand")


@register_test(
    id="T2.14",
    tier=2,
    name="unknown_flag_exit_2",
    description="Unknown CLI flag exits with usage error code 2 and stderr.",
    tags=("cli", "exit2"),
)
def test_unknown_flag_exit_2(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    res = ctx.cli.run_raw(["inspect", str(spec.path), "--definitely-not-a-flag"])
    assert_exit_code(res, 2, context="unknown flag")
    assert_stderr_non_empty(res, context="unknown flag")


@register_test(
    id="T2.15",
    tier=2,
    name="missing_required_args_exit_2",
    description="Missing required positional arguments exit with usage error code 2.",
    tags=("cli", "exit2"),
)
def test_missing_required_args_exit_2(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    cases = [
        [],
        ["inspect"],
        ["paginate"],
        ["search"],
        ["search", str(spec.path)],
    ]
    for args in cases:
        res = ctx.cli.run_raw(args)
        assert_exit_code(res, 2, context=f"missing args {args!r}")
        assert_stderr_non_empty(res, context=f"missing args {args!r}")


@register_test(
    id="T2.16",
    tier=2,
    name="invalid_numeric_flags_exit_2",
    description="Unparseable numeric flags (--width, --chapter, --limit, --font-size) exit 2.",
    tags=("cli", "exit2"),
)
def test_invalid_numeric_flags_exit_2(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    cases = [
        ["paginate", str(spec.path), "--width", "abc"],
        ["paginate", str(spec.path), "--chapter", "-1"],
        ["paginate", str(spec.path), "--font-size", "nope"],
        ["search", str(spec.path), "meridian", "--limit", "xyz"],
    ]
    for args in cases:
        res = ctx.cli.run_raw(args)
        assert_exit_code(res, 2, context=f"invalid numeric flag {args!r}")
        assert_stderr_non_empty(res, context=f"invalid numeric flag {args!r}")


@register_test(
    id="T2.17",
    tier=2,
    name="extreme_tiny_viewport_huge_font",
    description="Tiny viewport + huge font paginates within timeout without infinite loops.",
    tags=("layout", "boundary", "viewport"),
)
def test_extreme_tiny_viewport_huge_font(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)
    res = ctx.cli.paginate(
        spec.path,
        chapter=4,  # Includes 120-char unbreakable token
        width=120,
        height=160,
        font_size=48,
        margin=8,
        json_output=True,
    )
    assert_exit_code(res, 0, context="tiny viewport + huge font")
    pages = extract_page_count(parse_json_stdout(res))
    assert pages > 1, f"Expected multiple pages for tiny viewport + huge font, got {pages}"


@register_test(
    id="T2.18",
    tier=2,
    name="extreme_huge_viewport_tiny_font",
    description="Huge viewport + tiny font yields >= 1 page and fewer pages than tiny viewport.",
    tags=("layout", "boundary", "viewport"),
)
def test_extreme_huge_viewport_tiny_font(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)
    res_tiny = ctx.cli.paginate(
        spec.path, chapter=0, width=120, height=160, font_size=48, margin=8, json_output=True
    )
    assert_exit_code(res_tiny, 0, context="tiny viewport baseline")
    pages_tiny = extract_page_count(parse_json_stdout(res_tiny))

    res_huge = ctx.cli.paginate(
        spec.path, chapter=0, width=3000, height=4000, font_size=6, margin=0, json_output=True
    )
    assert_exit_code(res_huge, 0, context="huge viewport")
    pages_huge = extract_page_count(parse_json_stdout(res_huge))

    assert pages_huge >= 1
    assert pages_huge < pages_tiny, (
        f"Expected huge viewport ({pages_huge} pp) < tiny viewport ({pages_tiny} pp)"
    )


@register_test(
    id="T2.19",
    tier=2,
    name="degenerate_viewport_no_panic",
    description="Degenerate viewport inputs (width=0, font-size=0, margin > width) never panic or hang.",
    tags=("layout", "boundary", "viewport"),
)
def test_degenerate_viewport_no_panic(ctx: TestContext) -> None:
    spec = make_valid_epub3(ctx.work_dir)
    cases = [
        dict(width=0.0, height=600.0),
        dict(width=400.0, height=600.0, font_size=0.0),
        dict(width=400.0, height=600.0, margin=500.0),
    ]
    for kwargs in cases:
        res = ctx.cli.paginate(spec.path, chapter=0, json_output=True, **kwargs)
        assert_exit_code(res, (0, 1, 2), context=f"degenerate viewport {kwargs}")
