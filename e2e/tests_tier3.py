"""Tier 3 — Cross-Feature Pairwise Combination E2E tests.

Verifies layout monotonicity (font-size, width, line-height, margin), bit-for-bit
determinism, rich CSS + semantic HTML elements, persistent SQLite DB idempotency
and multi-book isolation, EPUB 2 vs EPUB 3 parity, and inspect <-> paginate <-> search
cross-consistency.
"""

from __future__ import annotations

from assertions import (
    assert_deterministic_json,
    assert_exit_code,
    collect_strings,
    extract_chapter_count,
    extract_hit_chapter_indices,
    extract_page_count,
    extract_search_hits,
    parse_json_stdout,
    strings_contain,
)
from fixtures import make_rich_elements_css, make_valid_epub2, make_valid_epub3
from harness import TestContext, register_test


@register_test(
    id="T3.01",
    tier=3,
    name="font_size_monotonicity",
    description="Larger --font-size strictly increases page count on long prose.",
    tags=("layout", "monotonicity", "font-size"),
)
def test_font_size_monotonicity(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)
    counts: list[int] = []
    for fs in (12, 20, 28):
        res = ctx.cli.paginate(
            spec.path,
            chapter=0,
            width=600,
            height=800,
            font_size=fs,
            line_height=1.4,
            margin=32,
            json_output=True,
        )
        assert_exit_code(res, 0, context=f"paginate font_size={fs}")
        counts.append(extract_page_count(parse_json_stdout(res)))

    ctx.details["pages_by_font_size"] = {"12": counts[0], "20": counts[1], "28": counts[2]}
    assert counts[0] < counts[1] < counts[2], (
        f"Expected strictly increasing pages with font-size (12, 20, 28), got {counts}"
    )


@register_test(
    id="T3.02",
    tier=3,
    name="viewport_width_monotonicity",
    description="Narrower --width strictly increases page count on long prose.",
    tags=("layout", "monotonicity", "width"),
)
def test_viewport_width_monotonicity(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)
    counts: list[int] = []
    for w in (800, 450, 280):
        res = ctx.cli.paginate(
            spec.path,
            chapter=0,
            width=w,
            height=700,
            font_size=16,
            line_height=1.4,
            margin=24,
            json_output=True,
        )
        assert_exit_code(res, 0, context=f"paginate width={w}")
        counts.append(extract_page_count(parse_json_stdout(res)))

    ctx.details["pages_by_width"] = {"800": counts[0], "450": counts[1], "280": counts[2]}
    assert counts[0] < counts[1] < counts[2], (
        f"Expected strictly increasing pages as width narrows (800, 450, 280), got {counts}"
    )


@register_test(
    id="T3.03",
    tier=3,
    name="line_height_and_margin_monotonicity",
    description="Larger --line-height and larger --margin increase page count on long prose.",
    tags=("layout", "monotonicity", "line-height", "margin"),
)
def test_line_height_and_margin_monotonicity(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)

    res_lh_small = ctx.cli.paginate(
        spec.path, chapter=0, width=550, height=700, font_size=16, line_height=1.1, margin=24, json_output=True
    )
    res_lh_large = ctx.cli.paginate(
        spec.path, chapter=0, width=550, height=700, font_size=16, line_height=2.0, margin=24, json_output=True
    )
    assert_exit_code(res_lh_small, 0, context="line_height=1.1")
    assert_exit_code(res_lh_large, 0, context="line_height=2.0")
    p_lh_small = extract_page_count(parse_json_stdout(res_lh_small))
    p_lh_large = extract_page_count(parse_json_stdout(res_lh_large))
    assert p_lh_small < p_lh_large, (
        f"Expected pages(lh=1.1)={p_lh_small} < pages(lh=2.0)={p_lh_large}"
    )

    res_m_small = ctx.cli.paginate(
        spec.path, chapter=0, width=550, height=700, font_size=16, line_height=1.4, margin=10, json_output=True
    )
    res_m_large = ctx.cli.paginate(
        spec.path, chapter=0, width=550, height=700, font_size=16, line_height=1.4, margin=80, json_output=True
    )
    assert_exit_code(res_m_small, 0, context="margin=10")
    assert_exit_code(res_m_large, 0, context="margin=80")
    p_m_small = extract_page_count(parse_json_stdout(res_m_small))
    p_m_large = extract_page_count(parse_json_stdout(res_m_large))
    assert p_m_small < p_m_large, (
        f"Expected pages(margin=10)={p_m_small} < pages(margin=80)={p_m_large}"
    )


@register_test(
    id="T3.04",
    tier=3,
    name="bit_for_bit_determinism",
    description="Identical inspect --json and paginate --json runs yield byte-for-byte identical stdout.",
    tags=("determinism", "inspect", "paginate"),
)
def test_bit_for_bit_determinism(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)

    res_i1 = ctx.cli.inspect(spec.path, json_output=True)
    res_i2 = ctx.cli.inspect(spec.path, json_output=True)
    assert_deterministic_json(res_i1, res_i2, context="inspect determinism")

    res_p1 = ctx.cli.paginate(
        spec.path, chapter=0, width=500, height=700, font_size=16, line_height=1.4, margin=30, json_output=True
    )
    res_p2 = ctx.cli.paginate(
        spec.path, chapter=0, width=500, height=700, font_size=16, line_height=1.4, margin=30, json_output=True
    )
    assert_deterministic_json(res_p1, res_p2, context="paginate determinism")


@register_test(
    id="T3.05",
    tier=3,
    name="rich_css_and_html_elements",
    description="Verify headings, blockquotes, lists, tables, code blocks, footnotes, and CSS display:none stripping.",
    tags=("css", "html5", "elements", "search"),
)
def test_rich_css_and_html_elements(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)
    db_path = ctx.work_dir / "rich.db"

    # All 5 chapters paginate cleanly
    for ch in range(5):
        res_p = ctx.cli.paginate(spec.path, chapter=ch, json_output=True)
        assert_exit_code(res_p, 0, context=f"paginate rich ch{ch}")
        assert extract_page_count(parse_json_stdout(res_p)) >= 1

    # Every semantic element sentinel is searchable via FTS5
    for elem_name, sentinel in spec.sentinels.items():
        res_s = ctx.cli.search(spec.path, sentinel, db=db_path, json_output=True)
        assert_exit_code(res_s, 0, context=f"search rich {elem_name}")
        hits = extract_search_hits(parse_json_stdout(res_s))
        assert len(hits) >= 1, f"Missing search hit for {elem_name} sentinel {sentinel!r}"

    # CSS `.suppressed { display: none !important; }` canary must NOT be indexed
    for canary in spec.forbidden_tokens:
        res_c = ctx.cli.search(spec.path, canary, db=db_path, json_output=True)
        assert_exit_code(res_c, 0, context=f"search css hidden canary {canary}")
        hits = extract_search_hits(parse_json_stdout(res_c))
        assert len(hits) == 0, f"CSS display:none !important canary {canary!r} leaked into search!"


@register_test(
    id="T3.06",
    tier=3,
    name="persistent_db_idempotency_and_multi_book",
    description="Repeated searches on --db do not duplicate hits; a second book in the same DB stays isolated.",
    tags=("search", "sqlite", "db", "isolation"),
)
def test_persistent_db_idempotency_and_multi_book(ctx: TestContext) -> None:
    book_a = make_valid_epub3(ctx.work_dir)
    book_b = make_rich_elements_css(ctx.work_dir)
    db_path = ctx.work_dir / "shared_library.db"
    query_a = book_a.sentinels["common"]
    query_b = book_b.sentinels["table_cell"]

    res1 = ctx.cli.search(book_a.path, query_a, db=db_path, json_output=True)
    assert_exit_code(res1, 0, context="first search book A")
    hits1 = extract_search_hits(parse_json_stdout(res1))
    assert len(hits1) >= 1

    res2 = ctx.cli.search(book_a.path, query_a, db=db_path, json_output=True)
    assert_exit_code(res2, 0, context="second search book A")
    hits2 = extract_search_hits(parse_json_stdout(res2))
    assert len(hits2) == len(hits1), (
        f"Expected idempotent hit count on repeated --db search ({len(hits1)}), got {len(hits2)}"
    )

    # Index & search Book B in the same DB
    res_b = ctx.cli.search(book_b.path, query_b, db=db_path, json_output=True)
    assert_exit_code(res_b, 0, context="search book B in shared DB")
    hits_b = extract_search_hits(parse_json_stdout(res_b))
    assert len(hits_b) >= 1

    # Re-query Book A and verify Book B did not pollute Book A's results
    res3 = ctx.cli.search(book_a.path, query_a, db=db_path, json_output=True)
    assert_exit_code(res3, 0, context="re-search book A after book B")
    hits3 = extract_search_hits(parse_json_stdout(res3))
    assert len(hits3) == len(hits1), (
        f"Book A hit count changed after indexing Book B ({len(hits1)} -> {len(hits3)})"
    )

    # Searching Book A for Book B's unique token must return 0 hits
    res_cross = ctx.cli.search(book_a.path, query_b, db=db_path, json_output=True)
    assert_exit_code(res_cross, 0, context="cross-book isolation check")
    hits_cross = extract_search_hits(parse_json_stdout(res_cross))
    assert len(hits_cross) == 0, (
        f"Book B token {query_b!r} leaked into Book A search results: {hits_cross!r}"
    )


@register_test(
    id="T3.07",
    tier=3,
    name="epub2_vs_epub3_parity",
    description="Identical content packaged as EPUB 2 (NCX) and EPUB 3 (Nav) produces matching inspect, paginate, and search results.",
    tags=("epub2", "epub3", "parity"),
)
def test_epub2_vs_epub3_parity(ctx: TestContext) -> None:
    e2 = make_valid_epub2(ctx.work_dir)
    e3 = make_valid_epub3(ctx.work_dir)

    res_i2 = ctx.cli.inspect(e2.path, json_output=True)
    res_i3 = ctx.cli.inspect(e3.path, json_output=True)
    assert_exit_code(res_i2, 0, context="inspect epub2")
    assert_exit_code(res_i3, 0, context="inspect epub3")
    i2 = parse_json_stdout(res_i2)
    i3 = parse_json_stdout(res_i3)
    assert extract_chapter_count(i2) == extract_chapter_count(i3), (
        f"Chapter count mismatch: epub2={extract_chapter_count(i2)} vs epub3={extract_chapter_count(i3)}"
    )
    s2, s3 = collect_strings(i2), collect_strings(i3)
    for label in e2.toc_labels:
        assert strings_contain(s2, label) and strings_contain(s3, label), (
            f"TOC label {label!r} missing in EPUB 2/3 parity check"
        )

    for ch in (0, 1, 2):
        p2_res = ctx.cli.paginate(e2.path, chapter=ch, width=500, height=700, font_size=16, json_output=True)
        p3_res = ctx.cli.paginate(e3.path, chapter=ch, width=500, height=700, font_size=16, json_output=True)
        assert_exit_code(p2_res, 0, context=f"paginate epub2 ch{ch}")
        assert_exit_code(p3_res, 0, context=f"paginate epub3 ch{ch}")
        assert extract_page_count(parse_json_stdout(p2_res)) == extract_page_count(
            parse_json_stdout(p3_res)
        ), f"Page count mismatch on ch{ch} between EPUB 2 and EPUB 3"

    common = e2.sentinels["common"]
    q2_res = ctx.cli.search(e2.path, common, json_output=True)
    q3_res = ctx.cli.search(e3.path, common, json_output=True)
    assert_exit_code(q2_res, 0, context="search epub2")
    assert_exit_code(q3_res, 0, context="search epub3")
    assert len(extract_search_hits(parse_json_stdout(q2_res))) == len(
        extract_search_hits(parse_json_stdout(q3_res))
    ), "Search hit count mismatch between EPUB 2 and EPUB 3"


@register_test(
    id="T3.08",
    tier=3,
    name="inspect_paginate_search_cross_consistency",
    description="Chapter count from inspect matches paginate bounds and search hit chapter indices.",
    tags=("consistency", "inspect", "paginate", "search"),
)
def test_inspect_paginate_search_cross_consistency(ctx: TestContext) -> None:
    spec = make_rich_elements_css(ctx.work_dir)

    res_i = ctx.cli.inspect(spec.path, json_output=True)
    assert_exit_code(res_i, 0, context="inspect rich")
    n_chapters = extract_chapter_count(parse_json_stdout(res_i))
    assert n_chapters == 5, f"Expected 5 chapters, got {n_chapters}"

    # Chapter 0 and N-1 succeed; chapter N fails with exit 1
    assert_exit_code(
        ctx.cli.paginate(spec.path, chapter=0, json_output=True), 0, context="paginate ch 0"
    )
    assert_exit_code(
        ctx.cli.paginate(spec.path, chapter=n_chapters - 1, json_output=True),
        0,
        context=f"paginate ch {n_chapters - 1}",
    )
    assert_exit_code(
        ctx.cli.paginate(spec.path, chapter=n_chapters, json_output=True),
        1,
        context=f"paginate out-of-bounds ch {n_chapters}",
    )

    # Every chapter index returned by search paginates cleanly
    res_s = ctx.cli.search(spec.path, "lantern", json_output=True)
    assert_exit_code(res_s, 0, context="search lantern")
    hits = extract_search_hits(parse_json_stdout(res_s))
    assert len(hits) >= 1
    for ch_idx in set(extract_hit_chapter_indices(hits)):
        assert 0 <= ch_idx < n_chapters, f"Search returned out-of-range chapter_index={ch_idx}"
        assert_exit_code(
            ctx.cli.paginate(spec.path, chapter=ch_idx, json_output=True),
            0,
            context=f"paginate search-hit chapter {ch_idx}",
        )
