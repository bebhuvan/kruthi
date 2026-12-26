use std::collections::BTreeSet;
#[cfg(not(debug_assertions))]
use std::time::Duration;
use std::time::Instant;

use kruthi_epub::{
    generate_sample_epub, generate_stress_epub, Block, BlockKind, BreakBehavior, ChapterDocument,
    ComputedBlockStyle, ComputedInlineStyle, EpubBook, EpubVersion, FontFamily, FontStyle,
    FontWeight, Inline, ReaderStyle, StressConfig, TextAlign, WhiteSpace,
};
use kruthi_layout::{
    break_items, compute_total_demerits, generate_cfi, greedy_break_items, layout_chapter,
    parse_cfi, resolve_anchor, resolve_cfi, tokenize_inlines, AnchorResolution, CfiError,
    DisplayItem, FontSpec, HighlightAnchor, KnuthPlassConfig, KpScratch, Locator,
    MonospaceMeasurer, ProportionalMeasurer, ResolutionTier, TextMeasurer, Viewport,
    MAX_FONT_SIZE_PX,
};

fn make_doc(spine_index: usize, blocks: Vec<Block>) -> ChapterDocument {
    let mut plain_text = String::new();
    let mut fixed_blocks = blocks;

    fn fix_offsets(blocks: &mut [Block], plain: &mut String) {
        for b in blocks.iter_mut() {
            if !plain.is_empty() && !plain.ends_with('\n') && (!b.inlines.is_empty() || !b.children.is_empty()) {
                plain.push('\n');
            }
            b.byte_offset = plain.len();
            b.char_offset = plain.chars().count();
            if !b.children.is_empty() {
                fix_offsets(&mut b.children, plain);
            } else {
                for inl in b.inlines.iter_mut() {
                    match inl {
                        Inline::Text {
                            text,
                            char_offset,
                            byte_offset,
                            ..
                        } => {
                            *byte_offset = plain.len();
                            *char_offset = plain.chars().count();
                            plain.push_str(text);
                        }
                        Inline::LineBreak {
                            char_offset,
                            byte_offset,
                        } => {
                            *byte_offset = plain.len();
                            *char_offset = plain.chars().count();
                            plain.push('\n');
                        }
                        Inline::Image {
                            char_offset,
                            byte_offset,
                            ..
                        } => {
                            *byte_offset = plain.len();
                            *char_offset = plain.chars().count();
                        }
                    }
                }
            }
            let end_chars = plain.chars().count();
            b.char_len = end_chars - b.char_offset;
        }
    }

    fix_offsets(&mut fixed_blocks, &mut plain_text);
    let total_chars = plain_text.chars().count();

    ChapterDocument {
        spine_index,
        href: format!("Text/ch{:02}.xhtml", spine_index + 1),
        title: Some(format!("Chapter {}", spine_index + 1)),
        blocks: fixed_blocks,
        plain_text,
        total_chars,
    }
}

fn para(text: &str, style: ComputedBlockStyle) -> Block {
    let inline_style = ComputedInlineStyle::from_block(&style);
    Block {
        id: None,
        kind: BlockKind::Paragraph,
        style,
        inlines: vec![Inline::Text {
            text: text.to_string(),
            style: inline_style,
            link: None,
            char_offset: 0,
            byte_offset: 0,
        }],
        children: vec![],
        char_offset: 0,
        byte_offset: 0,
        char_len: 0,
    }
}

fn heading(level: u8, id: Option<&str>, text: &str) -> Block {
    let style = ComputedBlockStyle {
        font_size_em: match level {
            1 => 1.6,
            2 => 1.3,
            _ => 1.1,
        },
        font_weight: FontWeight::Bold,
        margin_top_em: 1.0,
        margin_bottom_em: 0.5,
        break_after: BreakBehavior::Avoid,
        break_inside_avoid: true,
        ..Default::default()
    };
    let inline_style = ComputedInlineStyle::from_block(&style);
    Block {
        id: id.map(str::to_string),
        kind: BlockKind::Heading { level },
        style,
        inlines: vec![Inline::Text {
            text: text.to_string(),
            style: inline_style,
            link: None,
            char_offset: 0,
            byte_offset: 0,
        }],
        children: vec![],
        char_offset: 0,
        byte_offset: 0,
        char_len: 0,
    }
}

// ---------------------------------------------------------------------------
// 1. Measurer Tests
// ---------------------------------------------------------------------------

#[test]
fn measurers_cover_ascii_bold_cjk_emoji_and_zero_width() {
    let mono = MonospaceMeasurer;
    let prop = ProportionalMeasurer;

    let serif_16 = FontSpec::new(FontFamily::Serif, 16.0, FontWeight::Normal, FontStyle::Normal);
    let bold_16 = FontSpec::new(FontFamily::Serif, 16.0, FontWeight::Bold, FontStyle::Normal);
    let mono_16 = FontSpec::new(FontFamily::Monospace, 16.0, FontWeight::Normal, FontStyle::Normal);

    assert!((mono.measure_str("abcd", &mono_16) - 4.0 * 16.0 * 0.6).abs() < 1e-4);
    assert!(prop.measure_str("ilil", &serif_16) < prop.measure_str("MWMW", &serif_16));
    assert!(prop.measure_str("Typography", &bold_16) > prop.measure_str("Typography", &serif_16));
    assert!((prop.measure_str("code", &mono_16) - mono.measure_str("code", &mono_16)).abs() < 1e-4);

    // Wide CJK & emoji
    assert!(prop.measure_char('漢', &serif_16) >= 15.9);
    assert!(prop.measure_char('📖', &serif_16) >= 15.9);
    assert!(mono.measure_char('漢', &mono_16) > mono.measure_char('a', &mono_16));
    assert_eq!(prop.measure_char('\u{00AD}', &serif_16), 0.0);
    assert_eq!(mono.measure_char('\u{200B}', &mono_16), 0.0);
}

// ---------------------------------------------------------------------------
// 2. Knuth-Plass Optimality, Hyphens, Soft Hyphens, Preformatted, <br>, CJK
// ---------------------------------------------------------------------------

#[test]
fn knuth_plass_optimality_and_special_breaks() {
    let measurer = ProportionalMeasurer;
    let cfg = KnuthPlassConfig::default();
    let mut scratch = KpScratch::new();

    // Soft hyphen emits visible '-' when broken (word wider than content width forces soft-hyphen break)
    let soft_text = "super\u{00AD}califragilistic\u{00AD}expialidocious typography";
    let doc = make_doc(0, vec![para(soft_text, ComputedBlockStyle::default())]);
    let narrow_vp = Viewport {
        width: 150.0,
        height: 600.0,
        margin_left: 20.0,
        margin_right: 20.0,
        ..Default::default()
    };
    let layout = layout_chapter(&doc, &narrow_vp, &measurer);
    let has_synthetic_hyphen = layout.pages.iter().flat_map(|p| &p.items).any(|it| {
        matches!(
            it,
            DisplayItem::TextRun {
                text,
                char_offset_start,
                char_offset_end,
                ..
            } if text == "-" && char_offset_start == char_offset_end
        )
    });
    assert!(has_synthetic_hyphen, "expected visible '-' at soft-hyphen break");

    // Explicit hyphens break cleanly
    let hyphen_doc = make_doc(
        0,
        vec![para(
            "This well-known-algorithm handles state-of-the-art typography cleanly.",
            ComputedBlockStyle::default(),
        )],
    );
    let hyphen_layout = layout_chapter(&hyphen_doc, &narrow_vp, &measurer);
    assert!(!hyphen_layout.pages.is_empty());

    // <br> forces a line break and preserves exact char_offset
    let mut br_block = para("", ComputedBlockStyle::default());
    br_block.inlines = vec![
        Inline::Text {
            text: "First line".to_string(),
            style: ComputedInlineStyle::default(),
            link: None,
            char_offset: 0,
            byte_offset: 0,
        },
        Inline::LineBreak {
            char_offset: 10,
            byte_offset: 10,
        },
        Inline::Text {
            text: "Second line".to_string(),
            style: ComputedInlineStyle::default(),
            link: None,
            char_offset: 11,
            byte_offset: 11,
        },
    ];
    let br_doc = make_doc(0, vec![br_block]);
    let br_layout = layout_chapter(&br_doc, &Viewport::default(), &measurer);
    let runs: Vec<_> = br_layout.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::TextRun { y, text, .. } => Some((*y, text.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].1, "First line");
    assert_eq!(runs[1].1, "Second line");
    assert!(runs[1].0 > runs[0].0, "<br> must advance y to a new line");

    // Preformatted preserves spaces & newlines
    let pre_style = ComputedBlockStyle {
        font_family: FontFamily::Monospace,
        white_space: WhiteSpace::Pre,
        ..Default::default()
    };
    let pre_block = Block {
        id: None,
        kind: BlockKind::Preformatted,
        style: pre_style.clone(),
        inlines: vec![Inline::Text {
            text: "fn main() {\n    println!(\"hi\");\n}".to_string(),
            style: ComputedInlineStyle::from_block(&pre_style),
            link: None,
            char_offset: 0,
            byte_offset: 0,
        }],
        children: vec![],
        char_offset: 0,
        byte_offset: 0,
        char_len: 0,
    };
    let pre_doc = make_doc(0, vec![pre_block]);
    let pre_layout = layout_chapter(&pre_doc, &Viewport::default(), &measurer);
    let pre_texts: Vec<&str> = pre_layout.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::TextRun { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(pre_texts, vec!["fn main() {", "    println!(\"hi\");", "}"]);

    // CJK wraps without spaces
    let cjk_doc = make_doc(
        0,
        vec![para(
            "吾輩は猫である。名前はまだ無い。どこで生れたかとんと見当がつかぬ。",
            ComputedBlockStyle::default(),
        )],
    );
    let cjk_layout = layout_chapter(&cjk_doc, &narrow_vp, &measurer);
    let cjk_lines: usize = cjk_layout.pages[0]
        .items
        .iter()
        .filter(|it| matches!(it, DisplayItem::TextRun { .. }))
        .count();
    assert!(cjk_lines >= 2, "CJK paragraph should wrap across multiple lines");

    // Verify Knuth-Plass beats greedy directly
    let prose = "Far out in the uncharted backwaters of the unfashionable end of the western \
                 spiral arm of the Galaxy lies a small unregarded yellow sun. Orbiting this at \
                 a distance of roughly ninety-two million miles is an utterly insignificant \
                 little blue green planet whose ape-descended life forms are so amazingly \
                 primitive that they still think digital watches are a pretty neat idea.";
    let inlines = vec![Inline::Text {
        text: prose.to_string(),
        style: ComputedInlineStyle::default(),
        link: None,
        char_offset: 0,
        byte_offset: 0,
    }];
    let just_style = ComputedBlockStyle {
        text_align: TextAlign::Justify,
        ..Default::default()
    };
    let mut items = Vec::new();
    tokenize_inlines(&inlines, &just_style, 280.0, 16.0, &measurer, &cfg, &mut items);
    let kp = break_items(&items, 280.0, 0.0, &cfg, &mut scratch);
    let gr = greedy_break_items(&items, 280.0, 0.0);
    assert!(
        compute_total_demerits(&items, &kp, &cfg) < compute_total_demerits(&items, &gr, &cfg)
    );
}

// ---------------------------------------------------------------------------
// 3. Widow/Orphan, Heading Keep-With-Next, Break-Inside Avoid, Margin Collapse, Explicit Breaks
// ---------------------------------------------------------------------------

#[test]
fn widow_and_orphan_control() {
    let measurer = ProportionalMeasurer;
    // Construct a viewport where ~5 lines fit per page (line_height = 16 * 1.45 = 23.2px; 5 lines = 116px).
    let vp = Viewport {
        width: 300.0,
        height: 160.0,
        margin_top: 20.0,
        margin_bottom: 20.0,
        margin_left: 20.0,
        margin_right: 20.0,
        base_font_size: 16.0,
        line_height: 1.45,
        orphans: 2,
        widows: 2,
    };
    // 4-line filler paragraph + 4-line second paragraph (only 1 line would fit on page 0 -> orphan rule moves whole p2 to page 1!)
    let p1 = para(
        "Alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma.",
        ComputedBlockStyle::default(),
    );
    let p2 = para(
        "Second paragraph begins here and spans several lines across the narrow column to trigger orphan protection.",
        ComputedBlockStyle::default(),
    );
    let doc = make_doc(0, vec![p1, p2]);
    let layout = layout_chapter(&doc, &vp, &measurer);
    assert!(layout.pages.len() >= 2);

    // Count how many distinct y lines of p2 appear on page 0 vs page 1.
    let p2_start = doc.blocks[1].char_offset;
    let p2_on_p0 = layout.pages[0]
        .items
        .iter()
        .filter(|it| matches!(it, DisplayItem::TextRun { char_offset_start, .. } if *char_offset_start >= p2_start))
        .count();
    assert!(
        p2_on_p0 == 0 || p2_on_p0 >= 2,
        "p2 must not leave a single orphan line on page 0 (got {p2_on_p0})"
    );

    // Pathological orphans=10, widows=10 must terminate cleanly
    let extreme_vp = Viewport {
        orphans: 10,
        widows: 10,
        ..vp
    };
    let extreme_layout = layout_chapter(&doc, &extreme_vp, &measurer);
    assert!(!extreme_layout.pages.is_empty());
}

#[test]
fn heading_keep_with_next_including_chained_headings() {
    let measurer = ProportionalMeasurer;
    // Content height = 180px (enough for h1 + h2 + body together on page 1, not after filler on page 0).
    let vp = Viewport {
        width: 320.0,
        height: 220.0,
        margin_top: 20.0,
        margin_bottom: 20.0,
        margin_left: 20.0,
        margin_right: 20.0,
        ..Default::default()
    };

    let filler = para(
        "One two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen seventeen eighteen nineteen twenty twenty-one twenty-two twenty-three twenty-four twenty-five.",
        ComputedBlockStyle::default(),
    );
    let h1 = heading(1, Some("sec-1"), "Major Section");
    let h2 = heading(2, Some("sec-1-1"), "Subsection");
    let body = para(
        "This body paragraph immediately follows the chained headings and must stay with them.",
        ComputedBlockStyle::default(),
    );

    let doc = make_doc(0, vec![filler, h1, h2, body]);
    let layout = layout_chapter(&doc, &vp, &measurer);
    assert!(layout.pages.len() >= 2);

    let h1_page = layout.page_for_char_offset(doc.blocks[1].char_offset).unwrap();
    let h2_page = layout.page_for_char_offset(doc.blocks[2].char_offset).unwrap();
    let body_page = layout.page_for_char_offset(doc.blocks[3].char_offset).unwrap();
    assert_eq!(h1_page, h2_page, "chained h1 and h2 should stay on same page");
    assert_eq!(h2_page, body_page, "h2 and opening of body paragraph should stay on same page");
}

#[test]
fn break_inside_avoid_and_oversized_fallback() {
    let measurer = ProportionalMeasurer;
    let vp = Viewport {
        width: 300.0,
        height: 220.0,
        margin_top: 20.0,
        margin_bottom: 20.0,
        margin_left: 20.0,
        margin_right: 20.0,
        ..Default::default()
    };

    // Figure with Image (80px) + Figcaption -> total ~105px; fits on fresh page (180px), not after 5-line filler (~116px).
    let filler = para(
        "Filler text occupying more than half of page zero so the atomic figure group cannot fit completely on page zero and must move intact together onto page one.",
        ComputedBlockStyle::default(),
    );
    let fig = Block {
        id: Some("fig1".to_string()),
        kind: BlockKind::Figure,
        style: ComputedBlockStyle {
            break_inside_avoid: true,
            ..Default::default()
        },
        inlines: vec![],
        children: vec![
            Block {
                id: None,
                kind: BlockKind::Image {
                    src: "img.png".to_string(),
                    alt: "Diagram".to_string(),
                    width: Some(120),
                    height: Some(80),
                },
                style: ComputedBlockStyle {
                    break_inside_avoid: true,
                    ..Default::default()
                },
                inlines: vec![],
                children: vec![],
                char_offset: 0,
                byte_offset: 0,
                char_len: 0,
            },
            Block {
                id: None,
                kind: BlockKind::Figcaption,
                style: ComputedBlockStyle::default(),
                inlines: vec![Inline::Text {
                    text: "Figure 1: Architecture diagram.".to_string(),
                    style: ComputedInlineStyle::default(),
                    link: None,
                    char_offset: 0,
                    byte_offset: 0,
                }],
                children: vec![],
                char_offset: 0,
                byte_offset: 0,
                char_len: 0,
            },
        ],
        char_offset: 0,
        byte_offset: 0,
        char_len: 0,
    };

    let doc = make_doc(0, vec![filler, fig]);
    let layout = layout_chapter(&doc, &vp, &measurer);
    assert!(layout.pages.len() >= 2);
    // Both Image and Figcaption must appear together on page 1.
    let p1_has_img = layout.pages[1]
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::Image { .. }));
    let p1_has_cap = layout.pages[1]
        .items
        .iter()
        .any(|it| matches!(it, DisplayItem::TextRun { text, .. } if text.contains("Figure 1")));
    assert!(p1_has_img && p1_has_cap, "Figure image and caption should move together to page 1");

    // Oversized break_inside_avoid group taller than content_height must split safely (no infinite loop).
    let huge_para = para(&"word ".repeat(150), ComputedBlockStyle {
        break_inside_avoid: true,
        ..Default::default()
    });
    let huge_doc = make_doc(0, vec![huge_para]);
    let huge_layout = layout_chapter(&huge_doc, &vp, &measurer);
    assert!(huge_layout.pages.len() >= 3);
}

#[test]
fn vertical_margin_collapse_and_explicit_page_breaks() {
    let measurer = ProportionalMeasurer;
    let vp = Viewport::default();

    let p1 = para(
        "First paragraph.",
        ComputedBlockStyle {
            margin_top_em: 2.0,    // should collapse to 0 at top of page
            margin_bottom_em: 1.5, // 24px
            ..Default::default()
        },
    );
    let p2 = para(
        "Second paragraph.",
        ComputedBlockStyle {
            margin_top_em: 1.0, // 16px -> collapses with 24px to max(24, 16) = 24px
            ..Default::default()
        },
    );
    let doc = make_doc(0, vec![p1, p2]);
    let layout = layout_chapter(&doc, &vp, &measurer);
    let runs: Vec<(f32, f32)> = layout.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            DisplayItem::TextRun { y, height, .. } => Some((*y, *height)),
            _ => None,
        })
        .collect();
    assert_eq!(runs.len(), 2);
    // Top of page margin collapses to 0 -> y == margin_top (40.0)
    assert!((runs[0].0 - vp.margin_top).abs() < 0.01);
    // Gap between bottom of p1 and top of p2 should be max(24.0, 16.0) = 24.0, NOT 40.0!
    let gap = runs[1].0 - (runs[0].0 + runs[0].1);
    assert!((gap - 24.0).abs() < 0.5, "expected collapsed gap 24.0, got {gap}");

    // Explicit page breaks (including empty Container marker) without spurious blank pages.
    let break_marker = Block {
        id: None,
        kind: BlockKind::Container,
        style: ComputedBlockStyle {
            break_before: BreakBehavior::Always,
            ..Default::default()
        },
        inlines: vec![],
        children: vec![],
        char_offset: 0,
        byte_offset: 0,
        char_len: 0,
    };
    let b1 = para(
        "Page one.",
        ComputedBlockStyle {
            break_before: BreakBehavior::Always, // leading break should NOT create blank page 0
            ..Default::default()
        },
    );
    let b2 = para(
        "Page two.",
        ComputedBlockStyle {
            break_after: BreakBehavior::Always, // trailing break should NOT create blank final page
            ..Default::default()
        },
    );
    let brk_doc = make_doc(0, vec![b1, break_marker, b2]);
    let brk_layout = layout_chapter(&brk_doc, &vp, &measurer);
    assert_eq!(brk_layout.pages.len(), 2, "must emit exactly 2 pages with no blank pages");
}

// ---------------------------------------------------------------------------
// 4. Full Sample EPUB (V2 & V3), All 15 BlockKinds, Exact Offset Invariant, Determinism, Degenerate Viewports
// ---------------------------------------------------------------------------

#[test]
fn sample_epub_v2_and_v3_full_pipeline_and_offset_invariants() {
    let measurer = ProportionalMeasurer;
    let vp = Viewport::default();

    for version in [EpubVersion::V2, EpubVersion::V3] {
        let bytes = generate_sample_epub(version).expect("generate sample epub");
        let book = EpubBook::from_bytes(bytes).expect("open sample epub");
        let mut saw_rule = false;
        let mut saw_image = false;
        let mut saw_rect = false;

        for spine_idx in 0..book.spine().len() {
            let doc = book
                .load_chapter(spine_idx, &ReaderStyle::default())
                .expect("load chapter");
            let layout_a = layout_chapter(&doc, &vp, &measurer);
            let layout_b = layout_chapter(&doc, &vp, &measurer);

            // Bit-for-bit determinism
            assert_eq!(layout_a, layout_b);

            for page in &layout_a.pages {
                for item in &page.items {
                    match item {
                        DisplayItem::TextRun {
                            x,
                            y,
                            baseline,
                            width,
                            height,
                            text,
                            char_offset_start,
                            char_offset_end,
                            byte_offset_start,
                            byte_offset_end,
                            ..
                        } => {
                            assert!(x.is_finite() && y.is_finite() && baseline.is_finite());
                            assert!(width.is_finite() && height.is_finite());
                            if *char_offset_end > *char_offset_start {
                                // Exact slice match against ChapterDocument::plain_text!
                                assert_eq!(
                                    &doc.plain_text[*byte_offset_start..*byte_offset_end],
                                    text.as_str(),
                                    "TextRun slice mismatch in {:?} ch {}",
                                    version,
                                    spine_idx
                                );
                                assert_eq!(
                                    doc.plain_text[..*byte_offset_start].chars().count(),
                                    *char_offset_start
                                );
                                assert_eq!(
                                    text.chars().count(),
                                    *char_offset_end - *char_offset_start
                                );
                                // page_for_char_offset must map back to this page
                                assert_eq!(
                                    layout_a.page_for_char_offset(*char_offset_start),
                                    Some(page.page_index)
                                );
                            }
                        }
                        DisplayItem::Rule { .. } => saw_rule = true,
                        DisplayItem::Image { .. } => saw_image = true,
                        DisplayItem::Rect { .. } => saw_rect = true,
                    }
                }
            }
        }

        assert!(saw_rule, "{version:?} sample epub should emit Rule items");
        assert!(saw_image, "{version:?} sample epub should emit Image items");
        assert!(saw_rect, "{version:?} sample epub should emit background Rect items");
    }
}

#[test]
fn monotonic_reflow_and_degenerate_viewports() {
    let bytes = generate_sample_epub(EpubVersion::V3).unwrap();
    let book = EpubBook::from_bytes(bytes).unwrap();
    let doc = book.load_chapter(0, &ReaderStyle::default()).unwrap();
    let measurer = ProportionalMeasurer;

    let base_vp = Viewport::default();
    let base_pages = layout_chapter(&doc, &base_vp, &measurer).pages.len();

    let larger_font = Viewport {
        base_font_size: 24.0,
        ..base_vp
    };
    let narrower = Viewport {
        width: 320.0,
        ..base_vp
    };
    let shorter = Viewport {
        height: 400.0,
        ..base_vp
    };
    assert!(layout_chapter(&doc, &larger_font, &measurer).pages.len() >= base_pages);
    assert!(layout_chapter(&doc, &narrower, &measurer).pages.len() >= base_pages);
    assert!(layout_chapter(&doc, &shorter, &measurer).pages.len() >= base_pages);

    // Degenerate viewports must never panic, NaN, or infinite-loop
    let degenerates = [
        Viewport {
            width: 0.0,
            height: 0.0,
            margin_left: 500.0,
            margin_right: 500.0,
            margin_top: 500.0,
            margin_bottom: 500.0,
            base_font_size: 0.0,
            line_height: 0.0,
            orphans: 255,
            widows: 255,
        },
        Viewport {
            width: 10.0,
            height: 10.0,
            margin_left: 0.0,
            margin_right: 0.0,
            margin_top: 0.0,
            margin_bottom: 0.0,
            base_font_size: 120.0,
            line_height: 2.0,
            orphans: 2,
            widows: 2,
        },
        Viewport {
            width: f32::NAN,
            height: f32::INFINITY,
            margin_top: f32::NEG_INFINITY,
            margin_bottom: f32::NAN,
            margin_left: f32::NAN,
            margin_right: f32::NAN,
            base_font_size: f32::NAN,
            line_height: f32::NAN,
            orphans: 2,
            widows: 2,
        },
    ];

    for vp in degenerates {
        let layout = layout_chapter(&doc, &vp, &measurer);
        assert!(!layout.pages.is_empty());
        for p in &layout.pages {
            assert!(p.width.is_finite() && p.height.is_finite());
            for item in &p.items {
                if let DisplayItem::TextRun {
                    x,
                    y,
                    baseline,
                    width,
                    height,
                    ..
                } = item
                {
                    assert!(
                        x.is_finite()
                            && y.is_finite()
                            && baseline.is_finite()
                            && width.is_finite()
                            && height.is_finite()
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Hit-Testing & Selection Rectangles
// ---------------------------------------------------------------------------

#[test]
fn hit_test_and_selection_rects_multiline_and_links() {
    let measurer = ProportionalMeasurer;
    let doc = make_doc(
        0,
        vec![para(
            "Hello café world! Here is 日本語 and an emoji 📖 spanning across multiple lines for selection testing.",
            ComputedBlockStyle::default(),
        )],
    );
    let vp = Viewport {
        width: 240.0,
        height: 600.0,
        margin_left: 20.0,
        margin_right: 20.0,
        ..Default::default()
    };
    let layout = layout_chapter(&doc, &vp, &measurer);
    let page = &layout.pages[0];

    // Outside margins -> None
    assert!(page.hit_test(2.0, 2.0, &measurer).is_none());
    assert!(page.hit_test(100.0, 590.0, &measurer).is_none());

    // Hit center of first TextRun
    let first_run = page
        .items
        .iter()
        .find_map(|it| match it {
            DisplayItem::TextRun { x, y, width, height, char_offset_start, char_offset_end, .. }
                if char_offset_end > char_offset_start =>
            {
                Some((*x, *y, *width, *height, *char_offset_start, *char_offset_end))
            }
            _ => None,
        })
        .unwrap();
    let hit = page
        .hit_test(first_run.0 + first_run.2 * 0.5, first_run.1 + first_run.3 * 0.5, &measurer)
        .expect("should hit text run");
    assert!(hit.char_offset >= first_run.4 && hit.char_offset < first_run.5);

    // Multi-line selection rects
    let rects = page.selection_rects(6, doc.total_chars - 5, &measurer);
    assert!(rects.len() >= 2, "expected multi-line selection rects, got {}", rects.len());
    for pair in rects.windows(2) {
        assert!(pair[1].y >= pair[0].y + pair[0].height - 0.5);
    }
    // Reversed range produces identical rects
    assert_eq!(rects, page.selection_rects(doc.total_chars - 5, 6, &measurer));
    // Empty range produces empty vec
    assert!(page.selection_rects(10, 10, &measurer).is_empty());
}

// ---------------------------------------------------------------------------
// 6. Locator Ordering, EPUB CFI Round-Trip & Resilience, 4-Tier HighlightAnchor
// ---------------------------------------------------------------------------

#[test]
fn locator_total_order_and_cfi_round_trip() {
    let bytes = generate_sample_epub(EpubVersion::V3).unwrap();
    let book = EpubBook::from_bytes(bytes).unwrap();
    let doc = book.load_chapter(0, &ReaderStyle::default()).unwrap();

    // Locator total ordering in BTreeSet
    let mut set = BTreeSet::new();
    set.insert(Locator::from_chapter(&doc, 50));
    set.insert(Locator::new(0, 50)); // duplicate position without CFI -> deduplicated!
    set.insert(Locator::from_chapter(&doc, 10));
    set.insert(Locator::new(1, 0));
    let ordered: Vec<_> = set.into_iter().collect();
    assert_eq!(ordered.len(), 3);
    assert_eq!((ordered[0].chapter_index, ordered[0].char_offset), (0, 10));
    assert_eq!((ordered[1].chapter_index, ordered[1].char_offset), (0, 50));
    assert_eq!((ordered[2].chapter_index, ordered[2].char_offset), (1, 0));

    // CFI round-trip on every block in chapter 0 (including headings with id, blockquotes, lists, tables, asides)
    fn verify_block_cfis(blocks: &[Block], doc: &ChapterDocument) {
        for b in blocks {
            if b.children.is_empty() && b.char_len > 0 {
                let target = b.char_offset + (b.char_len / 2);
                let cfi = generate_cfi(doc, target);
                let resolved = resolve_cfi(&cfi, doc).expect("CFI should resolve");
                assert_eq!(resolved, target, "CFI {cfi} resolved to {resolved}, expected {target}");
            }
            verify_block_cfis(&b.children, doc);
        }
    }
    verify_block_cfis(&doc.blocks, &doc);

    // Verify spine_index = 49 encodes /6/100!
    let mut doc49 = make_doc(49, vec![heading(2, Some("sec1-1"), "Section 1.1")]);
    doc49.spine_index = 49;
    let cfi49 = generate_cfi(&doc49, 4);
    assert!(cfi49.starts_with("epubcfi(/6/100!/4/2[sec1-1]/1:4)"), "got {cfi49}");
    assert_eq!(resolve_cfi(&cfi49, &doc49), Ok(4));

    // Malformed CFI errors
    assert_eq!(parse_cfi("not-a-cfi"), Err(CfiError::MissingWrapper));
    assert_eq!(parse_cfi("epubcfi(/6/2/4/2)"), Err(CfiError::MissingIndirection));
}

#[test]
fn four_tier_highlight_anchor_resolution() {
    let measurer = ProportionalMeasurer;

    let orig_doc = make_doc(
        0,
        vec![
            heading(1, Some("ch-title"), "The Art of Typography"),
            para(
                "First mention: optimal line breaking improves readability across every page.",
                ComputedBlockStyle::default(),
            ),
            Block {
                id: Some("sec-target".to_string()),
                ..para(
                    "Second mention: optimal line breaking improves readability in digital books.",
                    ComputedBlockStyle::default(),
                )
            },
            para(
                "Third mention: optimal line breaking improves readability for long novels.",
                ComputedBlockStyle::default(),
            ),
        ],
    );

    let phrase = "optimal line breaking improves readability";
    let second_byte = orig_doc
        .plain_text
        .match_indices(phrase)
        .nth(1)
        .expect("second occurrence")
        .0;
    let start_char = orig_doc.plain_text[..second_byte].chars().count();
    let end_char = start_char + phrase.chars().count();

    let anchor = HighlightAnchor::from_char_range(&orig_doc, start_char, end_char)
        .expect("create anchor");

    // Tier 1: ExactOffset (and survives viewport reflow unchanged!)
    let _reflowed = layout_chapter(
        &orig_doc,
        &Viewport {
            width: 350.0,
            base_font_size: 20.0,
            ..Default::default()
        },
        &measurer,
    );
    let res1 = resolve_anchor(&anchor, &orig_doc);
    assert_eq!(res1.tier(), Some(ResolutionTier::ExactOffset));
    assert_eq!(res1.char_range(), Some((start_char, end_char)));

    // Tier 2: CFI with ID-assertion resilience (prepend a new paragraph shifting block indices + char offsets!)
    let shifted_doc = make_doc(
        0,
        vec![
            para("Inserted preface paragraph shifting all offsets.", ComputedBlockStyle::default()),
            heading(1, Some("ch-title"), "The Art of Typography"),
            para(
                "First mention: optimal line breaking improves readability across every page.",
                ComputedBlockStyle::default(),
            ),
            Block {
                id: Some("sec-target".to_string()),
                ..para(
                    "Second mention: optimal line breaking improves readability in digital books.",
                    ComputedBlockStyle::default(),
                )
            },
            para(
                "Third mention: optimal line breaking improves readability for long novels.",
                ComputedBlockStyle::default(),
            ),
        ],
    );
    let res2 = resolve_anchor(&anchor, &shifted_doc);
    assert_eq!(res2.tier(), Some(ResolutionTier::Cfi));
    let (s2, e2) = res2.char_range().unwrap();
    assert_eq!(&shifted_doc.plain_text[s2..e2], phrase);

    // Tier 3: TextQuote disambiguation across 3 identical occurrences when both offset and CFI are broken
    let mut no_cfi_anchor = anchor.clone();
    no_cfi_anchor.start.cfi = None;
    no_cfi_anchor.end.cfi = None;
    let res3 = resolve_anchor(&no_cfi_anchor, &shifted_doc);
    assert_eq!(res3.tier(), Some(ResolutionTier::TextQuote));
    let (s3, e3) = res3.char_range().unwrap();
    assert_eq!((s3, e3), (s2, e2), "TextQuote must pick the 2nd occurrence via prefix/suffix");

    // Tier 4a: Fuzzy normalized match (whitespace + case change)
    let norm_doc = make_doc(
        0,
        vec![para(
            "Second mention:  Optimal  Line\nBreaking Improves Readability in digital books.",
            ComputedBlockStyle::default(),
        )],
    );
    let res4a = resolve_anchor(&no_cfi_anchor, &norm_doc);
    assert_eq!(res4a.tier(), Some(ResolutionTier::Fuzzy));
    assert!(res4a.is_resolved());

    // Tier 4b: Fuzzy banded Levenshtein (2-char typo edit)
    let typo_doc = make_doc(
        0,
        vec![para(
            "Second mention: optimel line braeking improves readability in digital books.",
            ComputedBlockStyle::default(),
        )],
    );
    let res4b = resolve_anchor(&no_cfi_anchor, &typo_doc);
    assert_eq!(res4b.tier(), Some(ResolutionTier::Fuzzy));
    match res4b {
        AnchorResolution::Resolved { confidence, .. } => {
            assert!(confidence >= 0.75, "expected confidence >= 0.75, got {confidence}");
        }
        AnchorResolution::Unresolved => panic!("expected Fuzzy resolution on minor typo"),
    }

    // Unresolved when passage is deleted
    let deleted_doc = make_doc(
        0,
        vec![para("Completely unrelated chapter text.", ComputedBlockStyle::default())],
    );
    assert_eq!(resolve_anchor(&anchor, &deleted_doc), AnchorResolution::Unresolved);
}

// ---------------------------------------------------------------------------
// 7. Release-Mode Performance Budget Test (< 10 ms for 10,000-word chapter)
// ---------------------------------------------------------------------------

#[test]
fn stress_chapter_10k_words_under_10ms_in_release() {
    let epub_bytes = generate_stress_epub(&StressConfig {
        chapters: 1,
        words_per_chapter: 10_000,
        ..Default::default()
    })
    .expect("generate stress epub");
    let book = EpubBook::from_bytes(epub_bytes).expect("open stress epub");
    let reader_style = ReaderStyle::default();
    let viewport = Viewport::default();
    let measurer = ProportionalMeasurer;

    // Warm up once
    let warm_doc = book.load_chapter(0, &reader_style).expect("warm load");
    let warm_layout = layout_chapter(&warm_doc, &viewport, &measurer);
    assert!(
        warm_layout.pages.len() >= 15,
        "expected >= 15 pages for 10k-word chapter, got {}",
        warm_layout.pages.len()
    );

    let mut total_timings = Vec::with_capacity(5);
    let mut layout_timings = Vec::with_capacity(5);

    for _ in 0..5 {
        let t0 = Instant::now();
        let doc = book.load_chapter(0, &reader_style).expect("load chapter");
        let t1 = Instant::now();
        let layout = layout_chapter(&doc, &viewport, &measurer);
        let t2 = Instant::now();
        assert_eq!(layout.pages.len(), warm_layout.pages.len());
        total_timings.push(t2 - t0);
        layout_timings.push(t2 - t1);
    }

    total_timings.sort();
    layout_timings.sort();
    let median_total = total_timings[total_timings.len() / 2];
    let median_layout = layout_timings[layout_timings.len() / 2];

    println!(
        "[bench] 10,000-word chapter ({} pages): total parse+layout median = {:.2} ms (layout-only = {:.2} ms)",
        warm_layout.pages.len(),
        median_total.as_secs_f64() * 1000.0,
        median_layout.as_secs_f64() * 1000.0,
    );

    #[cfg(not(debug_assertions))]
    assert!(
        median_total < Duration::from_millis(10),
        "10k-word chapter parse+layout exceeded 10ms budget: {:?}",
        median_total
    );
}

// ---------------------------------------------------------------------------
// 8. Iteration 2 Regression Tests (Challenger Findings 1-5)
// ---------------------------------------------------------------------------

#[test]
fn regression_leading_soft_hyphen_does_not_panic_in_kp() {
    let text = "\u{00AD}abcdefghij klmnopqrst";
    let doc = make_doc(
        0,
        vec![para(
            text,
            ComputedBlockStyle {
                text_align: TextAlign::Justify,
                text_indent_em: 4.0,
                ..Default::default()
            },
        )],
    );
    let vp = Viewport {
        width: 140.0,
        margin_left: 10.0,
        margin_right: 10.0,
        ..Default::default()
    };
    let layout = layout_chapter(&doc, &vp, &ProportionalMeasurer);
    assert!(!layout.pages.is_empty());
    let mut reconstructed = String::new();
    for page in &layout.pages {
        for item in &page.items {
            if let DisplayItem::TextRun {
                x,
                y,
                width,
                text,
                char_offset_start,
                char_offset_end,
                ..
            } = item
            {
                assert!(x.is_finite() && y.is_finite() && width.is_finite());
                assert!(char_offset_start <= char_offset_end);
                assert!(*char_offset_end <= doc.total_chars);
                reconstructed.push_str(text);
            }
        }
    }
    assert!(reconstructed.contains("abcdefghij"));
    assert!(reconstructed.contains("klmnopqrst"));
}

#[test]
fn regression_non_finite_float_inputs_sanitized() {
    let inf_spec = FontSpec::new(
        FontFamily::Serif,
        f32::INFINITY,
        FontWeight::Normal,
        FontStyle::Normal,
    );
    assert!(inf_spec.size_px.is_finite());
    assert_eq!(inf_spec.size_px, 16.0);
    assert!(ProportionalMeasurer.measure_str("hello\u{00AD}", &inf_spec).is_finite());
    assert!(ProportionalMeasurer.font_metrics(&inf_spec).ascent.is_finite());
    assert!(MonospaceMeasurer.measure_str("hello\u{00AD}", &inf_spec).is_finite());

    let nan_spec = FontSpec::new(
        FontFamily::SansSerif,
        f32::NAN,
        FontWeight::Bold,
        FontStyle::Italic,
    );
    assert_eq!(nan_spec.size_px, 16.0);

    let inlines = vec![
        Inline::Image {
            src: "img.png".to_string(),
            alt: "alt".to_string(),
            width: None,
            height: None,
            char_offset: 0,
            byte_offset: 0,
        },
        Inline::Text {
            text: " hello world".to_string(),
            style: ComputedInlineStyle::default(),
            link: None,
            char_offset: 0,
            byte_offset: 0,
        },
    ];
    let style = ComputedBlockStyle::default();
    let cfg = KnuthPlassConfig::default();
    let mut items = Vec::new();
    tokenize_inlines(
        &inlines,
        &style,
        f32::INFINITY,
        f32::NAN,
        &ProportionalMeasurer,
        &cfg,
        &mut items,
    );
    assert!(!items.is_empty());
    for item in &items {
        match *item {
            kruthi_layout::KpItem::Box { width, .. } => assert!(width.is_finite()),
            kruthi_layout::KpItem::Glue {
                width,
                stretch,
                shrink,
                ..
            } => {
                assert!(width.is_finite() && stretch.is_finite() && shrink.is_finite());
            }
            kruthi_layout::KpItem::Penalty { width, penalty, .. } => {
                assert!(width.is_finite() && penalty.is_finite());
            }
        }
    }

    let mut scratch = KpScratch::new();
    let kp_lines = break_items(&items, f32::INFINITY, f32::NAN, &cfg, &mut scratch);
    assert!(!kp_lines.is_empty());
    for line in &kp_lines {
        assert!(line.natural_width.is_finite());
        assert!(line.target_width.is_finite());
        assert!(line.adjustment_ratio.is_finite());
    }

    let greedy_lines = greedy_break_items(&items, f32::NAN, f32::INFINITY);
    assert!(!greedy_lines.is_empty());
    for line in &greedy_lines {
        assert!(line.natural_width.is_finite());
        assert!(line.target_width.is_finite());
        assert!(line.adjustment_ratio.is_finite());
    }
}

#[test]
fn regression_highlight_anchor_context_overflow_saturates() {
    let doc = make_doc(
        0,
        vec![para("café 日本語 🚀 end", ComputedBlockStyle::default())],
    );
    let anchor = HighlightAnchor::from_char_range_with_context(&doc, 2, 5, usize::MAX)
        .expect("saturating context must not overflow or return None");
    assert_eq!(anchor.quote.prefix, "ca");
    assert_eq!(anchor.quote.exact, "fé ");
    assert_eq!(anchor.quote.suffix, "日本語 🚀 end");
}

#[test]
fn regression_cfi_roundtrip_escaped_semicolon_id() {
    let special_id = "a[b]c!d,e;f=g(h)^i";
    let doc = make_doc(
        0,
        vec![Block {
            id: Some(special_id.to_string()),
            ..para("Hello special ID world.", ComputedBlockStyle::default())
        }],
    );
    let cfi = generate_cfi(&doc, 6);
    let parsed = parse_cfi(&cfi).expect("parse escaped special ID CFI");
    assert_eq!(
        parsed.block_path[0].id.as_deref(),
        Some(special_id),
        "escaped ^; must be preserved in parsed ID"
    );
    assert_eq!(resolve_cfi(&cfi, &doc), Ok(6));

    // Unescaped ';' still separates CFI parameters while escaped '^;' remains in the ID.
    let with_param = parse_cfi("epubcfi(/6/2!/4/2[my^;id;s=a]/1:6)").expect("parse ID with param");
    assert_eq!(with_param.block_path[0].id.as_deref(), Some("my;id"));
}

#[test]
fn regression_parse_cfi_validates_trailing_offset_assertions() {
    assert_eq!(
        parse_cfi("epubcfi(/6/2!/4/2/1:12[unclosed)"),
        Err(CfiError::UnclosedAssertion)
    );
    assert!(matches!(
        parse_cfi("epubcfi(/6/2!/4/2/1:12[;s=a]TRAILING)"),
        Err(CfiError::InvalidCharOffset(_))
    ));
    let valid = parse_cfi("epubcfi(/6/2!/4/2/1:12[;s=a])").expect("valid offset assertion");
    assert_eq!(valid.spine_index, 0);
    assert_eq!(valid.char_offset, 12);
}

// ---------------------------------------------------------------------------
// 9. Iteration 3 Regression Tests (Challenger Defects 1-4)
// ---------------------------------------------------------------------------

#[test]
fn regression_highlight_anchor_zero_context_non_ascii() {
    let text = "Hello world! café 日本語 📖 end.";
    let doc = make_doc(0, vec![para(text, ComputedBlockStyle::default())]);

    let anchor = HighlightAnchor::from_char_range_with_context(&doc, 2, 5, 0)
        .expect("zero-context anchor on non-ASCII text must not panic");
    assert_eq!(anchor.quote.prefix, "");
    assert_eq!(anchor.quote.exact, "llo");
    assert_eq!(anchor.quote.suffix, "");

    // Also verify zero-context spanning multi-byte UTF-8 characters and at string end.
    let multibyte = HighlightAnchor::from_char_range_with_context(&doc, 13, 21, 0)
        .expect("zero-context anchor on multibyte slice");
    assert_eq!(multibyte.quote.prefix, "");
    assert_eq!(multibyte.quote.exact, "café 日本語");
    assert_eq!(multibyte.quote.suffix, "");

    let total_chars = doc.total_chars;
    let at_end = HighlightAnchor::from_char_range_with_context(&doc, total_chars - 4, total_chars, 0)
        .expect("zero-context anchor at end of non-ASCII string");
    assert_eq!(at_end.quote.prefix, "");
    assert_eq!(at_end.quote.exact, "end.");
    assert_eq!(at_end.quote.suffix, "");
}

#[test]
fn regression_non_finite_block_styles_produce_finite_display_items() {
    let hostile_para_style = ComputedBlockStyle {
        text_indent_em: f32::NAN,
        padding_top_em: f32::INFINITY,
        padding_bottom_em: f32::NAN,
        padding_left_em: f32::INFINITY,
        padding_right_em: f32::MAX,
        margin_top_em: f32::INFINITY,
        margin_bottom_em: f32::MAX,
        margin_left_em: f32::NAN,
        margin_right_em: f32::INFINITY,
        font_size_em: f32::MAX,
        ..Default::default()
    };
    let hostile_quote_style = ComputedBlockStyle {
        text_indent_em: f32::NAN,
        padding_top_em: f32::MAX,
        margin_top_em: f32::NAN,
        font_size_em: f32::MAX,
        ..Default::default()
    };
    let quote_block = Block {
        kind: BlockKind::Blockquote,
        style: hostile_quote_style,
        ..para("Nested blockquote leaf with NaN indent and huge font_size_em.", ComputedBlockStyle::default())
    };
    let doc = make_doc(
        0,
        vec![
            para(
                "Hostile CSS block with NaN text-indent, infinite margins/padding, and f32::MAX font-size.",
                hostile_para_style,
            ),
            quote_block,
        ],
    );

    let layout = layout_chapter(&doc, &Viewport::default(), &ProportionalMeasurer);
    assert!(!layout.pages.is_empty());

    let mut text_runs = 0_usize;
    for page in &layout.pages {
        for item in &page.items {
            match item {
                DisplayItem::TextRun {
                    x,
                    y,
                    baseline,
                    width,
                    height,
                    font_size_px,
                    ..
                } => {
                    text_runs += 1;
                    assert!(
                        x.is_finite()
                            && y.is_finite()
                            && baseline.is_finite()
                            && width.is_finite()
                            && height.is_finite()
                            && font_size_px.is_finite(),
                        "non-finite TextRun: x={x}, y={y}, baseline={baseline}, w={width}, h={height}, size={font_size_px}"
                    );
                }
                DisplayItem::Rect {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    assert!(
                        x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite(),
                        "non-finite Rect: x={x}, y={y}, w={width}, h={height}"
                    );
                }
                DisplayItem::Rule {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    assert!(
                        x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite(),
                        "non-finite Rule: x={x}, y={y}, w={width}, h={height}"
                    );
                }
                DisplayItem::Image {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    assert!(
                        x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite(),
                        "non-finite Image: x={x}, y={y}, w={width}, h={height}"
                    );
                }
            }
        }
    }
    assert!(text_runs >= 2, "expected rendered text runs, got {text_runs}");
}

#[test]
fn regression_font_spec_from_inline_overflow_clamped_finite() {
    let style = ComputedInlineStyle {
        font_size_em: f32::MAX,
        ..Default::default()
    };
    let spec = FontSpec::from_inline(&style, 16.0);
    assert!(spec.size_px.is_finite(), "size_px must be finite, got {}", spec.size_px);
    assert_eq!(spec.size_px, 16.0);

    for measurer in [&ProportionalMeasurer as &dyn TextMeasurer, &MonospaceMeasurer] {
        let fm = measurer.font_metrics(&spec);
        assert!(fm.ascent.is_finite());
        assert!(fm.descent.is_finite());
        assert!(fm.line_gap.is_finite());
        assert!(fm.space_width.is_finite());
        assert!(fm.hyphen_width.is_finite());
        assert!(fm.x_height.is_finite());
        assert!(measurer.measure_str("Hello café 日本語", &spec).is_finite());
    }
}

#[test]
fn regression_extreme_font_size_clamped_to_max_and_finite() {
    // 1. Viewport { base_font_size: 1.0 } + ComputedBlockStyle { font_size_em: f32::MAX }
    let extreme_style = ComputedBlockStyle {
        font_size_em: f32::MAX,
        font_family: FontFamily::SansSerif,
        font_weight: FontWeight::Bold,
        ..Default::default()
    };
    let doc = make_doc(
        0,
        vec![para(
            "Extreme font_size_em with base_font_size = 1.0 must stay finite.",
            extreme_style,
        )],
    );
    let vp = Viewport {
        base_font_size: 1.0,
        ..Default::default()
    };
    let layout = layout_chapter(&doc, &vp, &ProportionalMeasurer);
    assert!(!layout.pages.is_empty());
    let mut saw_text = false;
    for page in &layout.pages {
        for item in &page.items {
            match item {
                DisplayItem::TextRun {
                    x,
                    y,
                    baseline,
                    width,
                    height,
                    font_size_px,
                    ..
                } => {
                    saw_text = true;
                    assert!(
                        x.is_finite()
                            && y.is_finite()
                            && baseline.is_finite()
                            && width.is_finite()
                            && height.is_finite()
                            && font_size_px.is_finite()
                            && *font_size_px <= MAX_FONT_SIZE_PX,
                        "non-finite or unclamped TextRun: x={x}, y={y}, baseline={baseline}, w={width}, h={height}, size={font_size_px}"
                    );
                }
                DisplayItem::Rect {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | DisplayItem::Rule {
                    x,
                    y,
                    width,
                    height,
                    ..
                }
                | DisplayItem::Image {
                    x,
                    y,
                    width,
                    height,
                    ..
                } => {
                    assert!(
                        x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite()
                    );
                }
            }
        }
    }
    assert!(saw_text, "expected at least one TextRun");

    // 2. FontSpec::from_inline with (f32::MAX, 1.0) and (1e37, 16.0) + Bold/SansSerif
    let assert_measurers_finite = |spec: &FontSpec| {
        for measurer in [&ProportionalMeasurer as &dyn TextMeasurer, &MonospaceMeasurer] {
            let fm = measurer.font_metrics(spec);
            assert!(fm.ascent.is_finite());
            assert!(fm.descent.is_finite());
            assert!(fm.line_gap.is_finite());
            assert!(fm.space_width.is_finite());
            assert!(fm.hyphen_width.is_finite());
            assert!(fm.x_height.is_finite());
            assert!(measurer.measure_str("Hello café 日本語", spec).is_finite());
        }
    };

    for (em, base) in [(f32::MAX, 1.0_f32), (1e37_f32, 16.0_f32)] {
        let style = ComputedInlineStyle {
            font_family: FontFamily::SansSerif,
            font_size_em: em,
            font_weight: FontWeight::Bold,
            font_style: FontStyle::Normal,
            ..Default::default()
        };
        let spec = FontSpec::from_inline(&style, base);
        assert!(spec.size_px.is_finite());
        assert!(
            spec.size_px <= MAX_FONT_SIZE_PX,
            "expected size_px <= {MAX_FONT_SIZE_PX}, got {}",
            spec.size_px
        );
        assert_measurers_finite(&spec);
    }

    // 3. Direct struct literal with size_px = f32::MAX
    let direct_spec = FontSpec {
        family: FontFamily::SansSerif,
        size_px: f32::MAX,
        weight: FontWeight::Bold,
        style: FontStyle::Normal,
        spacing: Default::default(),
    };
    assert_measurers_finite(&direct_spec);
}

#[test]
fn adversarial_fuzzy_anchor_repetitive_text_bounded_latency() {
    let text = "a".repeat(30_000);
    let doc = make_doc(0, vec![para(&text, ComputedBlockStyle::default())]);

    let mut exact = "a".repeat(80);
    exact.push('b');
    let anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 0,
            href: Some(doc.href.clone()),
            char_offset: 100,
            cfi: None,
        },
        end: Locator {
            chapter_index: 0,
            href: Some(doc.href.clone()),
            char_offset: 181,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: "aaaa".to_string(),
            exact,
            suffix: "aaaa".to_string(),
        },
    };

    let t0 = Instant::now();
    let res = resolve_anchor(&anchor, &doc);
    let elapsed = t0.elapsed();

    assert!(
        elapsed.as_millis() < 250,
        "repetitive-text fuzzy anchor resolution took {:?} (expected < 250ms)",
        elapsed
    );
    match res {
        AnchorResolution::Resolved {
            tier, confidence, ..
        } => {
            assert_eq!(tier, ResolutionTier::Fuzzy);
            assert!(
                confidence >= 0.95,
                "expected high similarity on 1-edit repetitive match, got {confidence}"
            );
        }
        AnchorResolution::Unresolved => {
            panic!("expected Fuzzy resolution on 1-edit repetitive match");
        }
    }
}

#[test]
fn adversarial_deeply_nested_block_tree_layout_and_cfi_no_overflow() {
    // Construct a 500-deep Block::Container chain directly (simulating an external BookSource).
    let leaf_text = "Deeply nested leaf paragraph.";
    let mut node = para(leaf_text, ComputedBlockStyle::default());
    node.id = Some("deep-leaf".to_string());
    for _ in 0..500 {
        node = Block {
            id: None,
            kind: BlockKind::Container,
            style: ComputedBlockStyle::default(),
            inlines: Vec::new(),
            children: vec![node],
            char_offset: 0,
            byte_offset: 0,
            char_len: leaf_text.chars().count(),
        };
    }

    let top_text = "Top-level sibling paragraph.";
    let top_block = para(top_text, ComputedBlockStyle::default());
    let doc = ChapterDocument {
        spine_index: 0,
        href: "deep.xhtml".to_string(),
        title: None,
        blocks: vec![top_block, node],
        plain_text: format!("{top_text}\n{leaf_text}"),
        total_chars: top_text.chars().count() + 1 + leaf_text.chars().count(),
    };

    // Layout must not overflow the stack and must still lay out top-level content cleanly.
    let layout = layout_chapter(&doc, &Viewport::default(), &ProportionalMeasurer);
    assert!(!layout.pages.is_empty());

    // CFI generation & resolution must not overflow the stack.
    let cfi = generate_cfi(&doc, 5);
    assert!(cfi.starts_with("epubcfi("));
    let _ = resolve_cfi("epubcfi(/6/2!/4/2[deep-leaf]/1:0)", &doc);
}

#[test]
fn adversarial_tier3_and_tier4a_non_ascii_repetitive_chapter_linear_latency() {
    // 1. Tier 3 (resolve_tier3_text_quote): non-ASCII prefix + 100,000 repeated 'a's.
    // Force Tier 1 (exact offset) to miss by placing anchor.start.char_offset at 0 ('é'),
    // while exact = "a" with target near offset 50_000.
    let mut tier3_text = String::with_capacity(100_004);
    tier3_text.push('é');
    for _ in 0..100_000 {
        tier3_text.push('a');
    }
    let tier3_doc = make_doc(0, vec![para(&tier3_text, ComputedBlockStyle::default())]);

    let tier3_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 0,
            href: Some(tier3_doc.href.clone()),
            char_offset: 0, // points at 'é', so Tier 1 fails and falls through to Tier 3
            cfi: None,
        },
        end: Locator {
            chapter_index: 0,
            href: Some(tier3_doc.href.clone()),
            char_offset: 1,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: "aaa".to_string(),
            exact: "a".to_string(),
            suffix: "aaa".to_string(),
        },
    };

    let t3_start = Instant::now();
    let res3 = resolve_anchor(&tier3_anchor, &tier3_doc);
    let t3_elapsed = t3_start.elapsed();
    assert!(
        t3_elapsed.as_millis() < 100,
        "Tier 3 non-ASCII 100k repetitive resolution took {:?} (expected < 100ms)",
        t3_elapsed
    );
    assert_eq!(res3.tier(), Some(ResolutionTier::TextQuote));
    // Earliest position where both 3-char prefix "aaa" and 3-char suffix "aaa" match is char 4 ("éaaa[a]aaa...").
    assert_eq!(res3.char_range(), Some((4, 5)));

    // 2. Tier 4a (resolve_tier4_fuzzy Stage 4a): non-ASCII prefix + 100,000 repeated 'A's,
    // queried with lowercase "a" so Tier 3 misses and Stage 4a normalized exact match runs.
    let mut tier4_text = String::with_capacity(100_004);
    tier4_text.push('é');
    for _ in 0..100_000 {
        tier4_text.push('A');
    }
    let tier4_doc = make_doc(0, vec![para(&tier4_text, ComputedBlockStyle::default())]);

    let tier4_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 0,
            href: Some(tier4_doc.href.clone()),
            char_offset: 50_000,
            cfi: None,
        },
        end: Locator {
            chapter_index: 0,
            href: Some(tier4_doc.href.clone()),
            char_offset: 50_001,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: "aaa".to_string(),
            exact: "a".to_string(),
            suffix: "aaa".to_string(),
        },
    };

    let t4_start = Instant::now();
    let res4 = resolve_anchor(&tier4_anchor, &tier4_doc);
    let t4_elapsed = t4_start.elapsed();
    assert!(
        t4_elapsed.as_millis() < 100,
        "Tier 4a non-ASCII 100k repetitive resolution took {:?} (expected < 100ms)",
        t4_elapsed
    );
    assert_eq!(res4.tier(), Some(ResolutionTier::Fuzzy));
    // All interior positions tie on context score, so distance tie-breaker picks exact char 50_000.
    assert_eq!(res4.char_range(), Some((50_000, 50_001)));
}

#[test]
fn adversarial_long_context_prefix_suffix_bounded_latency() {
    #[cfg(not(debug_assertions))]
    let budget_ms: u128 = 100;
    #[cfg(debug_assertions)]
    let budget_ms: u128 = 2_500;

    let chapter_text = "a".repeat(30_000);
    let doc = make_doc(0, vec![para(&chapter_text, ComputedBlockStyle::default())]);

    let long_prefix = "é".repeat(5_000);
    let long_suffix = "ü".repeat(5_000);

    // 1. Tier 3 (resolve_tier3_text_quote): bypass Tier 1 via mismatched chapter_index.
    let tier3_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 15_000,
            cfi: None,
        },
        end: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 15_001,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: long_prefix.clone(),
            exact: "a".to_string(),
            suffix: long_suffix.clone(),
        },
    };

    let t3_start = Instant::now();
    let res3 = resolve_anchor(&tier3_anchor, &doc);
    let t3_elapsed = t3_start.elapsed();
    assert_eq!(res3.tier(), Some(ResolutionTier::TextQuote));
    assert_eq!(res3.char_range(), Some((15_000, 15_001)));
    assert!(
        t3_elapsed.as_millis() < budget_ms,
        "Tier 3 long-context resolution took {:?} (expected < {}ms)",
        t3_elapsed,
        budget_ms
    );

    // 2. Tier 4a (resolve_tier4_fuzzy Stage 4a): uppercase exact misses Tier 3 and hits Stage 4a.
    let tier4_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 15_000,
            cfi: None,
        },
        end: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 15_001,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: long_prefix,
            exact: "A".to_string(),
            suffix: long_suffix,
        },
    };

    let t4_start = Instant::now();
    let res4 = resolve_anchor(&tier4_anchor, &doc);
    let t4_elapsed = t4_start.elapsed();
    assert_eq!(res4.tier(), Some(ResolutionTier::Fuzzy));
    assert_eq!(res4.char_range(), Some((15_000, 15_001)));
    assert!(
        t4_elapsed.as_millis() < budget_ms,
        "Tier 4a long-context resolution took {:?} (expected < {}ms)",
        t4_elapsed,
        budget_ms
    );

    // 3. UTF-8 safe slicing keeps the nearest tail of prefix and head of suffix for disambiguation.
    let disambig_text = format!(
        "{}XaY{} {}ZaW{}",
        "é".repeat(300),
        "ü".repeat(300),
        "é".repeat(300),
        "ü".repeat(300),
    );
    let disambig_doc = make_doc(0, vec![para(&disambig_text, ComputedBlockStyle::default())]);
    let disambig_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 0, // closer to 1st occurrence, so context MUST disambiguate to 2nd
            cfi: None,
        },
        end: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 1,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: format!("{}Z", "é".repeat(500)),
            exact: "a".to_string(),
            suffix: format!("W{}", "ü".repeat(500)),
        },
    };
    let res_disambig = resolve_anchor(&disambig_anchor, &disambig_doc);
    assert_eq!(res_disambig.tier(), Some(ResolutionTier::TextQuote));
    // 1st occurrence is at char 301; 2nd occurrence is at char 300 + 3 + 300 + 1 + 300 + 1 = 905.
    assert_eq!(res_disambig.char_range(), Some((905, 906)));
}

// ---------------------------------------------------------------------------
// 10. Iteration 4 Regression Tests (Stage 4b Long Query & Nested Table Depth)
// ---------------------------------------------------------------------------

#[test]
fn adversarial_fuzzy_stage4b_long_query_bounded_latency() {
    let chapter_text = "a".repeat(120_000);
    let doc = make_doc(0, vec![para(&chapter_text, ComputedBlockStyle::default())]);

    // Near-miss 60,001-char quote misses Tiers 1-4a and hits Stage 4b's query-length guard.
    let mut near_miss = "a".repeat(60_000);
    near_miss.push('b');
    let anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 0,
            cfi: None,
        },
        end: Locator {
            chapter_index: 99,
            href: None,
            char_offset: near_miss.len(),
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: String::new(),
            exact: near_miss,
            suffix: String::new(),
        },
    };

    let t0 = Instant::now();
    let res = resolve_anchor(&anchor, &doc);
    let elapsed = t0.elapsed();

    assert!(
        elapsed.as_millis() < 100,
        "Stage 4b long-query fuzzy anchor resolution took {:?} (expected < 100ms)",
        elapsed
    );
    assert_eq!(res, AnchorResolution::Unresolved);

    // Long quotes that match after normalization must still resolve via Stage 4a.
    let long_upper = "A".repeat(4_000);
    let stage4a_anchor = HighlightAnchor {
        start: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 10_000,
            cfi: None,
        },
        end: Locator {
            chapter_index: 99,
            href: None,
            char_offset: 14_000,
            cfi: None,
        },
        quote: kruthi_layout::TextQuoteSelector {
            prefix: String::new(),
            exact: long_upper,
            suffix: String::new(),
        },
    };
    let res4a = resolve_anchor(&stage4a_anchor, &doc);
    assert_eq!(res4a.tier(), Some(ResolutionTier::Fuzzy));
}

#[test]
fn adversarial_deeply_nested_table_blocks_no_stack_overflow() {
    let leaf_text = "Deeply nested table leaf.";
    let mut node = para(leaf_text, ComputedBlockStyle::default());
    for _ in 0..20_000 {
        node = Block {
            id: None,
            kind: BlockKind::Table,
            style: ComputedBlockStyle::default(),
            inlines: Vec::new(),
            children: vec![node],
            char_offset: 0,
            byte_offset: 0,
            char_len: leaf_text.chars().count(),
        };
    }

    let top_text = "Top-level sibling paragraph.";
    let top_block = para(top_text, ComputedBlockStyle::default());
    let mut doc = ChapterDocument {
        spine_index: 0,
        href: "deep_table.xhtml".to_string(),
        title: None,
        blocks: vec![top_block, node],
        plain_text: format!("{top_text}\n{leaf_text}"),
        total_chars: top_text.chars().count() + 1 + leaf_text.chars().count(),
    };

    let layout = layout_chapter(&doc, &Viewport::default(), &ProportionalMeasurer);
    assert!(
        !layout.pages.is_empty(),
        "top-level sibling content must still lay out cleanly"
    );

    // Iteratively dismantle the 20,000-deep test tree so dropping it does not overflow
    // the default test-thread stack in debug builds.
    let mut stack = std::mem::take(&mut doc.blocks);
    while let Some(mut b) = stack.pop() {
        stack.extend(std::mem::take(&mut b.children));
    }
}


fn layout_html(body: &str) -> kruthi_layout::ChapterLayout {
    let html = format!("<html><body>{body}</body></html>");
    let style = kruthi_epub::ReaderStyle::default();
    let doc = kruthi_epub::html::html_to_chapter_document(0, "c.xhtml", &html, &style, |_| None).unwrap();
    layout_chapter(&doc, &Viewport::default(), &ProportionalMeasurer)
}

#[test]
fn small_text_in_a_large_list_item_does_not_panic() {
    let layout = layout_html(
        "<ul><li style='font-size:3em'><p style='font-size:0.2em'>hello</p></li></ul>",
    );
    assert_eq!(layout.pages.len(), 1);
}

#[test]
fn long_runs_of_headings_fill_their_pages() {
    let layout = layout_html(&"<h6>a</h6>".repeat(20_000));
    assert!(layout.pages.len() < 2_000, "{} pages", layout.pages.len());
}

#[test]
fn words_of_one_link_share_its_target() {
    let target = "x".repeat(10_000);
    let words = "word ".repeat(2_000);
    let layout = layout_html(&format!(
        "<p style='text-align:justify'><a href='http://{target}'>{words}</a></p>"
    ));
    let links: Vec<_> = layout
        .pages
        .iter()
        .flat_map(|page| &page.items)
        .filter_map(|item| match item {
            DisplayItem::TextRun { link_href, .. } => link_href.clone(),
            _ => None,
        })
        .collect();
    assert!(links.len() > 1_000);
    assert!(links.iter().all(|link| std::sync::Arc::ptr_eq(link, &links[0])));
}

#[test]
fn text_stays_within_the_margin_after_many_line_breaks() {
    let style = kruthi_epub::ReaderStyle::default();
    // Short and long words, so that some lines need their spaces stretched a lot.
    let prose = "so it is as we go on by an incomprehensibilities to me or ".repeat(20);
    let breaks = "line<br/>".repeat(300);
    let docs = ["justify", "left"].map(|align| {
        let html = format!("<p style='text-align:{align}'>{breaks}{prose}</p>");
        kruthi_epub::html::html_to_chapter_document(0, "c", &html, &style, |_| None).unwrap()
    });
    for (doc, width) in docs.iter().flat_map(|doc| (300..600).step_by(10).map(move |w| (doc, w))) {
        let viewport = Viewport {
            width: width as f32,
            ..Viewport::default()
        };
        let right = viewport.width - viewport.margin_right;
        let layout = layout_chapter(doc, &viewport, &ProportionalMeasurer);
        for item in layout.pages.iter().flat_map(|page| &page.items) {
            if let DisplayItem::TextRun { x, width, .. } = item {
                assert!(x + width <= right + 0.5, "{} > {right}", x + width);
            }
        }
    }
}

#[test]
fn endless_places_to_break_do_not_take_quadratic_time() {
    let word = "w".repeat(30);
    let text = format!("{} {word} {word}", "\u{200B}\u{AD}".repeat(60_000));
    let start = std::time::Instant::now();
    assert!(!layout_html(&format!("<p>{text}</p>")).pages.is_empty());
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[test]
fn deeply_nested_groups_are_measured_once() {
    let mut body = "a<br/>".repeat(100_000);
    for _ in 0..100 {
        let headings = "<h6 style='font-size:0.05em;margin:0'>a</h6>".repeat(20);
        body = format!("{headings}<div style='break-inside:avoid'>{body}</div>");
    }
    let start = std::time::Instant::now();
    assert!(!layout_html(&body).pages.is_empty());
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

/// Every text run and picture ends inside its page, and every character is there once.
fn assert_all_is_shown(layout: &kruthi_layout::ChapterLayout, expected: usize) {
    let viewport = Viewport::default();
    let mut shown = 0;
    for page in &layout.pages {
        for item in &page.items {
            let (x, y, width, height) = match item {
                DisplayItem::TextRun { x, y, width, height, char_offset_start, char_offset_end, .. } => {
                    shown += char_offset_end - char_offset_start;
                    (*x, *y, *width, *height)
                }
                DisplayItem::Image { x, y, width, height, .. } => (*x, *y, *width, *height),
                _ => continue,
            };
            assert!(y + height <= viewport.height - viewport.margin_bottom + 0.5, "page {}", page.page_index);
            assert!(x + width <= viewport.width - viewport.margin_right + 0.5, "page {}", page.page_index);
        }
    }
    assert!(shown >= expected, "{shown} of {expected} characters");
    assert!(layout.pages.windows(2).all(|p| p[0].char_offset_end <= p[1].char_offset_end));
}

#[test]
fn table_rows_taller_than_a_page_go_on_over_the_next_ones() {
    let paragraph = format!("<p>{}</p>", "word ".repeat(100).trim_end());
    for (what, row) in [
        ("one cell", format!("<td>{}</td>", paragraph.repeat(20))),
        ("two cells", format!("<td>{0}</td><td>{0}</td>", paragraph.repeat(10))),
        ("words alone", format!("<td>{0}</td><td>{0}</td>", "word ".repeat(1000))),
        ("a table in it", format!("<td><table><tr><td>{}</td></tr></table></td>", paragraph.repeat(20))),
    ] {
        let layout = layout_html(&format!("<p>before</p><table><tr>{row}</tr></table><p>after</p>"));
        assert!(layout.pages.len() >= 3, "{what}: {} pages", layout.pages.len());
        // Spaces where a line ends are not drawn.
        assert_all_is_shown(&layout, 2000 * 4);
    }
    // One that fits stays a row.
    let layout = layout_html("<table><tr><td>one</td><td>two</td></tr></table>");
    let places: Vec<(f32, f32)> = layout.pages[0].items.iter().filter_map(|item| match item {
        DisplayItem::TextRun { x, y, .. } => Some((*x, *y)),
        _ => None,
    }).collect();
    assert!(places[0].0 < places[1].0 && places[0].1 == places[1].1);
}

fn pictures(layout: &kruthi_layout::ChapterLayout) -> Vec<(f32, f32)> {
    let items = layout.pages.iter().flat_map(|page| &page.items);
    items.filter_map(|item| match item {
        DisplayItem::Image { width, height, .. } => Some((*width, *height)),
        _ => None,
    }).collect()
}

#[test]
fn pictures_keep_their_shape() {
    for (w, h) in [(600, 900), (3000, 400), (300, 5000), (40, 20)] {
        let picture = format!("<img src='p.png' width='{w}' height='{h}'/>");
        for body in [
            format!("<div>{picture}</div>"),
            format!("<p>words {picture} words</p>"),
            format!("<p style='padding:2em 1em'>words {picture}</p>"),
            format!("<table><tr><td>{picture}</td><td>words</td></tr></table>"),
        ] {
            let layout = layout_html(&body);
            let (width, height) = pictures(&layout)[0];
            let ratio = width / height * h as f32 / w as f32;
            assert!((0.97..1.03).contains(&ratio), "{body}: {width}x{height}");
            assert_all_is_shown(&layout, 0);
        }
    }
}

#[test]
fn a_long_first_word_stays_within_the_margin() {
    let word = "W".repeat(45);
    let layout = layout_html(&format!("<p style='text-indent:3em'>{word} and more words</p>"));
    assert_all_is_shown(&layout, 45);
}

#[test]
fn a_page_can_be_found_by_the_picture_it_begins_with() {
    let picture = "<div><img src='p.png' width='600' height='900'/></div>";
    let words = format!("<p>{}</p>", "word ".repeat(300));
    let layout = layout_html(&format!("{0}{1}{0}{0}{0}<p>short</p>{0}{1}", picture.repeat(2), words));
    assert!(layout.pages.len() > 8);
    for (index, page) in layout.pages.iter().enumerate() {
        let found = match layout.image_at_top(index) {
            Some((offset, skip)) => layout.page_for_image(offset, skip),
            None => layout.page_for_char_offset(page.char_offset_start),
        };
        assert_eq!(found, Some(index));
    }
}

/// Every page of a chapter with tables, whose words are all shown once and inside the page.
fn check_table_pages(rows: &str) -> usize {
    let html = format!("<html><body><p>Before.</p><table>{rows}</table><p>After.</p></body></html>");
    let doc = kruthi_epub::html::html_to_chapter_document(0, "a.xhtml", &html, &ReaderStyle::default(), |_| None).unwrap();
    let viewport = Viewport { width: 360.0, height: 640.0, ..Viewport::default() };
    let layout = layout_chapter(&doc, &viewport, &ProportionalMeasurer);
    let mut shown = Vec::new();
    for page in &layout.pages {
        for item in &page.items {
            if let DisplayItem::TextRun { y, height, char_offset_start, char_offset_end, .. } = item {
                assert!(y + height <= page.height - viewport.margin_bottom + 1.0, "below the page: {y}");
                shown.extend(*char_offset_start..*char_offset_end);
            }
        }
    }
    let count = shown.len();
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(shown.len(), count, "shown twice");
    let is_shown: BTreeSet<usize> = shown.into_iter().collect();
    for (i, c) in doc.plain_text.chars().enumerate() {
        assert!(c.is_whitespace() || is_shown.contains(&i), "{c} at {i} is not shown");
    }
    layout.pages.len()
}

#[test]
fn tall_table_cells_go_on_over_several_pages() {
    let long = |n: usize| "<p>Several words that fill a line or two of the page.</p>".repeat(n);
    assert!(check_table_pages(&format!("<tr><td>{}</td></tr>", long(40))) >= 3);
    assert!(check_table_pages(&format!("<tr><td>{}</td><td>{}</td></tr>", long(30), long(30))) >= 3);
    let inner = format!("<table><tr><td>{}</td><td>b</td></tr></table>", long(30));
    let mut nested = inner;
    for _ in 0..12 {
        nested = format!("<table><tr><td>{nested}</td><td>c</td></tr></table>");
    }
    check_table_pages(&format!("<tr><td>{nested}</td></tr>"));
    // A small one stays as it is.
    assert_eq!(check_table_pages("<tr><td>a</td><td>b</td></tr>"), 1);
}
