//! Subcommand implementations (`inspect`, `paginate`, `links`, `search`, `bench`).

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use serde_json::json;
use kruthi_core::{
    write_stress_epub, DisplayItemDto, EpubVersion, FontFamily, FontSet, PageProgressionDirection,
    StressConfig,
    LinkTargetDto, TocEntryDto, KruthiEngine, Viewport, STRESS_SENTINELS,
};

use crate::args::{BenchArgs, InspectArgs, LinksArgs, PaginateArgs, SearchArgs};
use crate::metrics::{read_rss_mb, round3, TempFileGuard, TimingStats};

pub const BUDGET_OPEN_MS: f64 = 20.0;
pub const BUDGET_CHAPTER_LAYOUT_MS: f64 = 10.0;
pub const BUDGET_SEARCH_MS: f64 = 5.0;
pub const BUDGET_PAGE_TURN_MS: f64 = 1.0;
pub const BUDGET_RSS_MB: f64 = 40.0;

pub enum CmdOutcome {
    Ok,
    BudgetViolation(Vec<String>),
}

pub fn run_inspect(args: &InspectArgs) -> Result<CmdOutcome, String> {
    let start = Instant::now();
    let summary =
        KruthiEngine::inspect_epub_file(&args.epub_path).map_err(|e| e.to_string())?;
    let open_ms = start.elapsed().as_secs_f64() * 1000.0;

    let toc_count: u32 = summary.toc.iter().map(TocEntryDto::total_count).sum();
    let meta = &summary.metadata;

    if args.json {
        let out = json!({
            "path": args.epub_path,
            "book_id": summary.book_id,
            "title": meta.title,
            "authors": meta.authors,
            "language": meta.language,
            "identifier": meta.identifier,
            "publisher": meta.publisher,
            "description": meta.description,
            "subjects": meta.subjects,
            "pub_date": meta.date,
            "epub_version": format_epub_version(meta.version),
            "page_progression_direction": format_direction(meta.page_progression_direction),
            "has_cover": meta.has_cover,
            "cover_href": meta.cover_href,
            "spine_count": summary.chapter_count,
            "toc_count": toc_count,
            "toc": summary.toc,
            "warnings": summary.warnings,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!("Title:      {}", meta.title);
        if !meta.authors.is_empty() {
            println!("Authors:    {}", meta.authors.join(", "));
        }
        if let Some(ref lang) = meta.language {
            println!("Language:   {lang}");
        }
        if let Some(ref id) = meta.identifier {
            println!("Identifier: {id}");
        }
        if let Some(ver) = format_epub_version(meta.version) {
            println!("Version:    EPUB {ver}");
        }
        println!("Direction:  {}", format_direction(meta.page_progression_direction));
        println!("Chapters:   {}", summary.chapter_count);
        println!("TOC Items:  {toc_count}");
        println!("Cover:      {}", if meta.has_cover { "yes" } else { "no" });
        println!("Open Time:  {open_ms:.3} ms");
        for warning in &summary.warnings {
            println!("Warning:    {warning}");
        }
        if !summary.toc.is_empty() {
            println!("\nTable of Contents:");
            print_toc(&summary.toc, 0);
        }
    }

    Ok(CmdOutcome::Ok)
}

pub fn run_paginate(args: &PaginateArgs) -> Result<CmdOutcome, String> {
    let mut engine = KruthiEngine::open_in_memory().map_err(|e| e.to_string())?;
    if !args.fonts.is_empty() {
        let mut fonts = FontSet::new();
        for path in &args.fonts {
            let data = std::fs::read(path).map_err(|e| format!("cannot read font {path}: {e}"))?;
            fonts
                .add(data, 0, FontFamily::Serif)
                .map_err(|e| format!("cannot use font {path}: {e}"))?;
        }
        engine = engine.with_fonts(fonts);
    }
    let summary = engine
        .open_book(&args.epub_path)
        .map_err(|e| e.to_string())?;

    if args.chapter >= summary.chapter_count {
        return Err(format!(
            "chapter index {} out of range (book has {} chapters)",
            args.chapter, summary.chapter_count
        ));
    }

    let viewport = Viewport {
        width: args.width,
        height: args.height,
        margin_top: args.margin,
        margin_bottom: args.margin,
        margin_left: args.margin,
        margin_right: args.margin,
        base_font_size: args.font_size,
        line_height: args.line_height,
        ..Viewport::default()
    };

    let start = Instant::now();
    let layout = engine
        .paginate_chapter_uncached(&summary.book_id, args.chapter, viewport)
        .map_err(|e| e.to_string())?;
    let layout_ms = start.elapsed().as_secs_f64() * 1000.0;

    let selected_page = if let Some(page_idx) = args.page {
        if page_idx >= layout.page_count {
            return Err(format!(
                "page index {page_idx} out of range (chapter {} has {} pages)",
                args.chapter, layout.page_count
            ));
        }
        Some(
            engine
                .get_page(&summary.book_id, args.chapter, page_idx, viewport)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };

    let glyph_runs = match args.page {
        Some(page) if args.json && !args.fonts.is_empty() => Some(
            engine
                .page_glyphs(&summary.book_id, args.chapter, page, viewport)
                .map_err(|e| e.to_string())?,
        ),
        _ => None,
    };

    if args.json {
        let pages_json: Vec<serde_json::Value> = layout
            .pages
            .iter()
            .map(|p| {
                json!({
                    "page_index": p.page_index,
                    "item_count": p.item_count,
                    "char_offset_start": p.char_offset_start,
                    "char_offset_end": p.char_offset_end,
                    "text": p.text_preview,
                    "text_preview": p.text_preview,
                })
            })
            .collect();
        let mut out = json!({
            "path": args.epub_path,
            "chapter": layout.chapter_index,
            "chapter_title": layout.chapter_title,
            "page_count": layout.page_count,
            "viewport": {
                "width": viewport.width,
                "height": viewport.height,
                "margin": args.margin,
                "font_size": viewport.base_font_size,
                "line_height": viewport.line_height,
            },
            "pages": pages_json,
            "selected_page": selected_page,
        });
        if let Some(runs) = glyph_runs {
            let mut ids: Vec<_> = runs.iter().map(|r| r.font).collect();
            ids.sort_unstable();
            ids.dedup();
            // What each font id in the runs stands for. `file` counts the `--font` options.
            let fonts = ids.iter().map(|&id| json!({ "id": id, "face": engine.font_face(id) }));
            out["fonts"] = fonts.collect();
            out["glyph_runs"] = json!(runs);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Chapter {}: {} ({} pages, {:.3} ms)",
            layout.chapter_index,
            layout.chapter_title.as_deref().unwrap_or("<untitled>"),
            layout.page_count,
            layout_ms
        );
        for p in &layout.pages {
            println!(
                "  Page {:>3}: {:>3} items | chars {}..{} | {}",
                p.page_index, p.item_count, p.char_offset_start, p.char_offset_end, p.text_preview
            );
        }
        if let Some(ref page) = selected_page {
            println!(
                "\nSelected Page {} ({} items, {:.0}x{:.0}):",
                page.page_index,
                page.items.len(),
                page.width,
                page.height
            );
            for (i, item) in page.items.iter().enumerate() {
                match item {
                    DisplayItemDto::TextRun {
                        x, y, width, text, ..
                    } => {
                        println!("  [{i:>3}] TextRun ({x:.1}, {y:.1}, w={width:.1}): {text:?}");
                    }
                    DisplayItemDto::Rule {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => {
                        println!("  [{i:>3}] Rule ({x:.1}, {y:.1}, {width:.1}x{height:.1})");
                    }
                    DisplayItemDto::Image {
                        x,
                        y,
                        width,
                        height,
                        src,
                        ..
                    } => {
                        println!(
                            "  [{i:>3}] Image ({x:.1}, {y:.1}, {width:.1}x{height:.1}) src={src}"
                        );
                    }
                    DisplayItemDto::Rect {
                        x,
                        y,
                        width,
                        height,
                        ..
                    } => {
                        println!("  [{i:>3}] Rect ({x:.1}, {y:.1}, {width:.1}x{height:.1})");
                    }
                }
            }
        }
    }

    Ok(CmdOutcome::Ok)
}

/// List the links of a chapter by following each one, as a tap on it would.
pub fn run_links(args: &LinksArgs) -> Result<CmdOutcome, String> {
    let mut engine = KruthiEngine::open_in_memory().map_err(|e| e.to_string())?;
    let summary = engine
        .open_book(&args.epub_path)
        .map_err(|e| e.to_string())?;
    let book_id = summary.book_id;
    let viewport = Viewport::default();
    let layout = engine
        .paginate_chapter(&book_id, args.chapter, viewport)
        .map_err(|e| e.to_string())?;

    // A link is several text runs if it has several lines or styles.
    let mut links: Vec<(u32, String, Arc<str>)> = Vec::new();
    let mut last_end = None;
    'pages: for page_index in 0..layout.page_count {
        let page = engine
            .get_page(&book_id, args.chapter, page_index, viewport)
            .map_err(|e| e.to_string())?;
        for item in page.items {
            let DisplayItemDto::TextRun {
                text,
                char_offset_start: start,
                char_offset_end: end,
                link_href: Some(href),
                ..
            } = item
            else {
                last_end = None;
                continue;
            };
            let is_full = links.len() >= args.limit as usize;
            match links.last_mut() {
                // A space is left out where a line ends.
                Some((_, label, last)) if Arc::ptr_eq(last, &href) && last_end.is_some_and(|e| start <= e + 1) => {
                    if last_end != Some(start) {
                        label.push(' ');
                    }
                    label.push_str(&text);
                }
                _ if is_full => break 'pages,
                _ => links.push((start, text, href)),
            }
            last_end = Some(end);
        }
    }

    let mut results = Vec::new();
    for (char_offset, text, href) in links {
        let target = engine
            .follow_link(&book_id, args.chapter, char_offset, viewport)
            .map_err(|e| e.to_string())?;
        if !args.json {
            print!("  [{char_offset}] {text:?} -> ");
            match &target {
                Some(LinkTargetDto::External { url }) => println!("{url}"),
                Some(LinkTargetDto::Place { place, note }) => {
                    println!(
                        "chapter {}, page {}{}",
                        place.chapter_index,
                        place.page_index,
                        if place.is_exact { "" } else { " (the exact place is missing)" }
                    );
                    if let Some(note) = note {
                        println!("      note {}: {}", note.label, note.text);
                    }
                }
                Some(LinkTargetDto::Missing { .. }) | None => println!("nothing ({href})"),
            }
        }
        results.push(json!({
            "char_offset": char_offset,
            "text": text,
            "href": href,
            "target": target,
        }));
    }
    if args.json {
        let out = json!({
            "path": args.epub_path,
            "chapter": args.chapter,
            "link_count": results.len(),
            "links": results,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else if results.is_empty() {
        println!("No links in chapter {}.", args.chapter);
    }
    Ok(CmdOutcome::Ok)
}

pub fn run_search(args: &SearchArgs) -> Result<CmdOutcome, String> {
    let mut engine = match args.db {
        Some(ref db_path) => KruthiEngine::open(db_path).map_err(|e| e.to_string())?,
        None => KruthiEngine::open_in_memory().map_err(|e| e.to_string())?,
    };

    let summary = engine
        .open_book(&args.epub_path)
        .map_err(|e| e.to_string())?;
    let book_id = summary.book_id.clone();

    let (indexed, index_ms) = if summary.indexed {
        (false, 0.0)
    } else {
        let start = Instant::now();
        let _stats = engine.index_book(&book_id).map_err(|e| e.to_string())?;
        (true, start.elapsed().as_secs_f64() * 1000.0)
    };

    let search_start = Instant::now();
    let hits = engine
        .search_book(&book_id, &args.query, None, args.limit)
        .map_err(|e| e.to_string())?;
    let search_ms = search_start.elapsed().as_secs_f64() * 1000.0;

    if args.json {
        let out = json!({
            "path": args.epub_path,
            "query": args.query,
            "book_id": book_id,
            "limit": args.limit,
            "indexed": indexed,
            "index_ms": round3(index_ms),
            "search_ms": round3(search_ms),
            "hit_count": hits.len(),
            "hits": hits,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Search {:?}: {} hit(s) in {:.3} ms (indexed={}, index_ms={:.3} ms)",
            args.query,
            hits.len(),
            search_ms,
            indexed,
            index_ms
        );
        for (i, hit) in hits.iter().enumerate() {
            println!(
                "  {}. [ch {} @ {}] {} (rank {:.3})\n     {}",
                i + 1,
                hit.chapter_index,
                hit.char_offset,
                hit.title,
                hit.rank,
                hit.snippet
            );
        }
    }

    Ok(CmdOutcome::Ok)
}

pub fn run_bench(args: &BenchArgs) -> Result<CmdOutcome, String> {
    if cfg!(debug_assertions) {
        eprintln!(
            "warning: kruthi-cli bench is running in debug mode; build with --release for accurate performance measurements"
        );
    }

    // 1. Prepare EPUB (either user-provided or freshly generated stress EPUB on disk).
    let (epub_path, _epub_guard, is_generated) = if let Some(ref user_epub) = args.epub {
        if !Path::new(user_epub).exists() {
            return Err(format!("EPUB file not found: '{user_epub}'"));
        }
        (user_epub.clone(), None, false)
    } else {
        let guard = TempFileGuard::unique_temp("kruthi-bench", "epub", false);
        let cfg = StressConfig {
            chapters: args.chapters as usize,
            words_per_chapter: args.words_per_chapter as usize,
            ..Default::default()
        };
        write_stress_epub(&cfg, guard.path()).map_err(|e| e.to_string())?;
        let path_str = guard.path().to_string_lossy().into_owned();
        (path_str, Some(guard), true)
    };

    // 2. Prepare file-backed SQLite DB (so PRAGMA cache_size = -8000 bounds RSS honestly).
    let (db_path, _db_guard) = if let Some(ref user_db) = args.db {
        (user_db.clone(), None)
    } else {
        let guard = TempFileGuard::unique_temp("kruthi-bench", "sqlite", true);
        let path_str = guard.path().to_string_lossy().into_owned();
        (path_str, Some(guard))
    };

    let iterations = args.iterations as usize;

    // 3. Metric 1: Cold open_ms (< 20 ms)
    let mut open_samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let start = Instant::now();
        let summary = KruthiEngine::inspect_epub_file(&epub_path).map_err(|e| e.to_string())?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        std::hint::black_box(summary.chapter_count);
        open_samples.push(elapsed_ms);
    }
    let open_stats = TimingStats::from_samples(&open_samples);

    // 4. Open persistent file-backed KruthiEngine and register book
    let mut engine = KruthiEngine::open(&db_path).map_err(|e| e.to_string())?;
    let summary = engine.open_book(&epub_path).map_err(|e| e.to_string())?;
    let book_id = summary.book_id.clone();
    let chapter_count = summary.chapter_count;
    if chapter_count == 0 {
        return Err("EPUB has 0 spine chapters".to_string());
    }

    let target_ch = (chapter_count / 2).min(chapter_count - 1);
    let viewport = Viewport::default();

    // 5. Metric 2: Cold chapter_layout_ms (< 10 ms)
    let mut layout_samples = Vec::with_capacity(iterations);
    let mut target_ch_pages = 0u32;
    for _ in 0..iterations {
        let start = Instant::now();
        let ch_layout = engine
            .paginate_chapter_uncached(&book_id, target_ch, viewport)
            .map_err(|e| e.to_string())?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        target_ch_pages = ch_layout.page_count;
        layout_samples.push(elapsed_ms);
    }
    let layout_stats = TimingStats::from_samples(&layout_samples);
    let total_pages = target_ch_pages.saturating_mul(chapter_count);

    // 6. Stream-index all chapters & Metric 3: search_ms (< 5 ms)
    let index_start = Instant::now();
    let index_stats = engine.index_book(&book_id).map_err(|e| e.to_string())?;
    let index_ms = index_start.elapsed().as_secs_f64() * 1000.0;

    let queries: Vec<String> = if is_generated {
        let mut q: Vec<String> = STRESS_SENTINELS
            .iter()
            .filter(|(_, ch)| (*ch as u32) < chapter_count)
            .map(|(s, _)| (*s).to_string())
            .collect();
        if q.is_empty() {
            q.push(STRESS_SENTINELS[0].0.to_string());
        }
        q
    } else {
        vec![extract_sample_query(&mut engine, &book_id, viewport)]
    };

    // Warm up SQLite prepared statement cache once.
    let warmup_hits = engine
        .search_book(&book_id, &queries[0], None, 20)
        .map_err(|e| e.to_string())?;
    let mut search_hits = warmup_hits.len();

    let mut search_samples = Vec::with_capacity(iterations);
    for i in 0..iterations {
        let q = &queries[i % queries.len()];
        let start = Instant::now();
        let hits = engine
            .search_book(&book_id, q, None, 20)
            .map_err(|e| e.to_string())?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        search_hits = hits.len();
        search_samples.push(elapsed_ms);
    }
    let search_stats = TimingStats::from_samples(&search_samples);

    // 7. Metric 4: Cached page_turn_ms (< 1 ms)
    let _ = engine
        .paginate_chapter(&book_id, target_ch, viewport)
        .map_err(|e| e.to_string())?;
    let turn_samples_count = iterations.saturating_mul(10).max(100);
    let mut turn_samples = Vec::with_capacity(turn_samples_count);
    let page_mod = target_ch_pages.max(1);
    for i in 0..turn_samples_count {
        if target_ch_pages == 0 {
            turn_samples.push(0.0);
            continue;
        }
        let page_idx = (i as u32) % page_mod;
        let start = Instant::now();
        let page = engine
            .get_page(&book_id, target_ch, page_idx, viewport)
            .map_err(|e| e.to_string())?;
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        std::hint::black_box(page.items.len());
        turn_samples.push(elapsed_ms);
    }
    let turn_stats = TimingStats::from_samples(&turn_samples);

    // 8. Metric 5: Steady-state RSS (< 40 MB)
    let rss_mb = read_rss_mb();

    // 9. Evaluate hard budgets
    let open_passed = open_stats.median < BUDGET_OPEN_MS;
    let layout_passed = layout_stats.median < BUDGET_CHAPTER_LAYOUT_MS;
    let search_passed = search_stats.median < BUDGET_SEARCH_MS;
    let turn_passed = turn_stats.median < BUDGET_PAGE_TURN_MS;
    let rss_passed = rss_mb.map(|mb| mb < BUDGET_RSS_MB).unwrap_or(true);
    let all_passed = open_passed && layout_passed && search_passed && turn_passed && rss_passed;

    let mut failures = Vec::new();
    if !open_passed {
        failures.push(format!(
            "open_ms {:.3} ms >= {:.1} ms budget",
            open_stats.median, BUDGET_OPEN_MS
        ));
    }
    if !layout_passed {
        failures.push(format!(
            "chapter_layout_ms {:.3} ms >= {:.1} ms budget",
            layout_stats.median, BUDGET_CHAPTER_LAYOUT_MS
        ));
    }
    if !search_passed {
        failures.push(format!(
            "search_ms {:.3} ms >= {:.1} ms budget",
            search_stats.median, BUDGET_SEARCH_MS
        ));
    }
    if !turn_passed {
        failures.push(format!(
            "page_turn_ms {:.3} ms >= {:.1} ms budget",
            turn_stats.median, BUDGET_PAGE_TURN_MS
        ));
    }
    if !rss_passed {
        if let Some(mb) = rss_mb {
            failures.push(format!("rss_mb {:.2} MB >= {:.1} MB budget", mb, BUDGET_RSS_MB));
        }
    }

    if args.json {
        let out = json!({
            "debug_build": cfg!(debug_assertions),
            "epub_path": epub_path,
            "db_path": db_path,
            "chapter_count": chapter_count,
            "words_per_chapter": if is_generated { args.words_per_chapter } else { (index_stats.word_count / u64::from(chapter_count.max(1))) as u32 },
            "word_count": index_stats.word_count,
            "total_pages": total_pages,
            "iterations": args.iterations,
            "index_ms": round3(index_ms),
            "search_hits": search_hits,
            "metrics": {
                "open_ms": round3(open_stats.median),
                "chapter_layout_ms": round3(layout_stats.median),
                "search_ms": round3(search_stats.median),
                "page_turn_ms": round3(turn_stats.median),
                "rss_mb": rss_mb.map(round3),
            },
            "stats": {
                "open_ms": open_stats.to_json(),
                "chapter_layout_ms": layout_stats.to_json(),
                "search_ms": search_stats.to_json(),
                "page_turn_ms": turn_stats.to_json(),
            },
            "budgets": {
                "open_ms": { "target": BUDGET_OPEN_MS, "actual": round3(open_stats.median), "passed": open_passed },
                "chapter_layout_ms": { "target": BUDGET_CHAPTER_LAYOUT_MS, "actual": round3(layout_stats.median), "passed": layout_passed },
                "search_ms": { "target": BUDGET_SEARCH_MS, "actual": round3(search_stats.median), "passed": search_passed },
                "page_turn_ms": { "target": BUDGET_PAGE_TURN_MS, "actual": round3(turn_stats.median), "passed": turn_passed },
                "rss_mb": { "target": BUDGET_RSS_MB, "actual": rss_mb.map(round3), "passed": rss_passed },
            },
            "all_passed": all_passed,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "Kruthi Benchmark ({} chapters, ~{} pages, {} words, {} iterations)",
            chapter_count, total_pages, index_stats.word_count, args.iterations
        );
        println!("  Indexing (informational): {:.2} ms ({} chunks)", index_ms, index_stats.chunks_indexed);
        println!();
        println!(
            "  {:<22} {:>10} {:>10} {:>8}",
            "Metric", "Median", "Budget", "Status"
        );
        println!(
            "  {:<22} {:>7.3} ms {:>7.1} ms {:>8}",
            "Open EPUB",
            open_stats.median,
            BUDGET_OPEN_MS,
            pass_str(open_passed)
        );
        println!(
            "  {:<22} {:>7.3} ms {:>7.1} ms {:>8}",
            "Chapter Layout (cold)",
            layout_stats.median,
            BUDGET_CHAPTER_LAYOUT_MS,
            pass_str(layout_passed)
        );
        println!(
            "  {:<22} {:>7.3} ms {:>7.1} ms {:>8}",
            "Full-Text Search",
            search_stats.median,
            BUDGET_SEARCH_MS,
            pass_str(search_passed)
        );
        println!(
            "  {:<22} {:>7.3} ms {:>7.1} ms {:>8}",
            "Page Turn (cached)",
            turn_stats.median,
            BUDGET_PAGE_TURN_MS,
            pass_str(turn_passed)
        );
        match rss_mb {
            Some(mb) => println!(
                "  {:<22} {:>7.2} MB {:>7.1} MB {:>8}",
                "Steady-State RSS",
                mb,
                BUDGET_RSS_MB,
                pass_str(rss_passed)
            ),
            None => println!(
                "  {:<22} {:>10} {:>7.1} MB {:>8}",
                "Steady-State RSS", "n/a", BUDGET_RSS_MB, "SKIP"
            ),
        }
        println!("\nResult: {}", if all_passed { "ALL PASSED" } else { "FAILED" });
    }

    if args.strict && !all_passed {
        Ok(CmdOutcome::BudgetViolation(failures))
    } else {
        Ok(CmdOutcome::Ok)
    }
}

fn extract_sample_query(engine: &mut KruthiEngine, book_id: &str, viewport: Viewport) -> String {
    if let Ok(page) = engine.get_page(book_id, 0, 0, viewport) {
        for item in &page.items {
            if let DisplayItemDto::TextRun { text, .. } = item {
                if let Some(word) = text
                    .split_whitespace()
                    .find(|w| w.len() >= 4 && w.chars().all(|c| c.is_ascii_alphabetic()))
                {
                    return word.to_string();
                }
            }
        }
    }
    "the".to_string()
}

fn pass_str(passed: bool) -> &'static str {
    if passed {
        "PASS"
    } else {
        "FAIL"
    }
}

fn format_epub_version(v: Option<EpubVersion>) -> Option<&'static str> {
    v.map(|ver| match ver {
        EpubVersion::V2 => "2.0",
        EpubVersion::V3 => "3.0",
    })
}

fn format_direction(dir: PageProgressionDirection) -> &'static str {
    match dir {
        PageProgressionDirection::Default => "default",
        PageProgressionDirection::Ltr => "ltr",
        PageProgressionDirection::Rtl => "rtl",
    }
}

fn print_toc(entries: &[TocEntryDto], depth: usize) {
    let indent = "  ".repeat(depth);
    for entry in entries {
        match entry.spine_index {
            Some(idx) => println!("{indent}- {} [ch {idx}]", entry.title),
            None => println!("{indent}- {}", entry.title),
        }
        if !entry.children.is_empty() {
            print_toc(&entry.children, depth + 1);
        }
    }
}
