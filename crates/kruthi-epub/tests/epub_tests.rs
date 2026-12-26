use std::io::{Cursor, Write};
use std::time::Instant;

use kruthi_epub::css::{parse_stylesheet, CascadeIndex};
use kruthi_epub::dom::parse_html;
use kruthi_epub::html::html_to_chapter_document;
use kruthi_epub::{
    generate_sample_epub, generate_stress_epub, write_stress_epub, Block, BlockKind, BookSource,
    BreakBehavior, ChapterDocument, Color, EpubBook, EpubError, EpubVersion, FontFamily,
    FontStyle, FontWeight, Inline, PageProgressionDirection, ReaderStyle, StressConfig, TextAlign,
    STRESS_SENTINELS,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

/// Assert all hard offset invariants on every Block and Inline in a ChapterDocument.
fn assert_chapter_invariants(doc: &ChapterDocument) {
    assert_eq!(
        doc.total_chars,
        doc.plain_text.chars().count(),
        "total_chars mismatch in {}",
        doc.href
    );
    for block in &doc.blocks {
        assert_block_invariants(doc, block);
    }
}

fn assert_block_invariants(doc: &ChapterDocument, block: &Block) {
    assert!(
        doc.plain_text.is_char_boundary(block.byte_offset),
        "block byte_offset {} not char boundary",
        block.byte_offset
    );
    assert_eq!(
        doc.plain_text[..block.byte_offset].chars().count(),
        block.char_offset,
        "block char_offset mismatch"
    );
    assert!(
        block.char_offset + block.char_len <= doc.total_chars,
        "block char_offset + char_len exceeds total_chars"
    );

    for inline in &block.inlines {
        match inline {
            Inline::Text {
                text,
                char_offset,
                byte_offset,
                ..
            } => {
                assert_eq!(
                    &doc.plain_text[*byte_offset..*byte_offset + text.len()],
                    text.as_str(),
                    "Inline::Text slice mismatch at byte_offset={byte_offset}"
                );
                assert_eq!(
                    doc.plain_text[..*byte_offset].chars().count(),
                    *char_offset,
                    "Inline::Text char_offset mismatch"
                );
            }
            Inline::LineBreak {
                char_offset,
                byte_offset,
            } => {
                assert_eq!(&doc.plain_text[*byte_offset..*byte_offset + 1], "\n");
                assert_eq!(
                    doc.plain_text[..*byte_offset].chars().count(),
                    *char_offset
                );
            }
            Inline::Image {
                char_offset,
                byte_offset,
                ..
            } => {
                assert!(doc.plain_text.is_char_boundary(*byte_offset));
                assert_eq!(
                    doc.plain_text[..*byte_offset].chars().count(),
                    *char_offset
                );
            }
        }
    }

    for child in &block.children {
        assert_block_invariants(doc, child);
    }
}

fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (i, (name, data)) in entries.iter().enumerate() {
            let opts = if i == 0 && *name == "mimetype" {
                stored
            } else {
                deflated
            };
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }
    cursor.into_inner()
}

fn assert_send<T: Send>() {}

#[test]
fn epub_book_and_book_source_are_send() {
    assert_send::<EpubBook<std::fs::File>>();
    assert_send::<EpubBook<Cursor<Vec<u8>>>>();
    assert_send::<Box<dyn BookSource>>();
}

#[test]
fn sample_epub_v2_and_v3_full_pipeline() {
    for version in [EpubVersion::V2, EpubVersion::V3] {
        let bytes = generate_sample_epub(version).expect("generate sample epub");
        let book = EpubBook::from_bytes(bytes).expect("open sample epub");

        assert_eq!(book.version(), version);
        assert_eq!(book.metadata().title, "The Kruthi Specimen");
        assert_eq!(
            book.metadata().authors,
            vec!["Ada Lovelace".to_string(), "Donald Knuth".to_string()]
        );
        assert_eq!(book.metadata().language.as_deref(), Some("en"));
        assert_eq!(book.metadata().publisher.as_deref(), Some("Kruthi Press"));
        assert_eq!(
            book.metadata().subjects,
            vec!["Typography".to_string(), "Systems".to_string()]
        );
        assert_eq!(book.page_progression_direction(), PageProgressionDirection::Ltr);
        assert_eq!(book.chapter_count(), 3);

        // Cover image
        let cover = book.cover_image().unwrap().expect("cover image");
        assert_eq!(cover.media_type, "image/png");
        assert!(cover.data.starts_with(&[0x89, 0x50, 0x4E, 0x47]));

        // Nested TOC with #fragment and spine_index
        let toc = book.toc();
        assert_eq!(toc.len(), 3);
        assert_eq!(toc[0].title, "Chapter 1: Foundations");
        assert_eq!(toc[0].spine_index, Some(0));
        assert_eq!(toc[0].children.len(), 1);
        assert_eq!(toc[0].children[0].title, "Section 1.1: Craft");
        assert_eq!(toc[0].children[0].fragment.as_deref(), Some("sec1-1"));
        assert_eq!(toc[0].children[0].spine_index, Some(0));
        assert_eq!(toc[2].spine_index, Some(2));

        // Chapter 1: rich inlines, UTF-8 offsets, stripping, footnote
        let ch1 = book.load_chapter(0, &ReaderStyle::default()).unwrap();
        assert_chapter_invariants(&ch1);
        assert_eq!(ch1.title.as_deref(), Some("Chapter 1: Foundations"));
        assert!(ch1.plain_text.contains("café"));
        assert!(ch1.plain_text.contains("日本語"));
        assert!(ch1.plain_text.contains("📖"));
        assert!(!ch1.plain_text.contains("must be stripped"));
        assert!(!ch1.plain_text.contains("hidden CSS paragraph"));
        assert!(!ch1.plain_text.contains("hidden-attribute paragraph"));
        assert!(ch1
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Aside { is_footnote: true })));
        assert!(ch1
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Blockquote)));

        // Chapter 2: lists, table, figure/image, pre, hr
        let ch2 = book.load_chapter(1, &ReaderStyle::default()).unwrap();
        assert_chapter_invariants(&ch2);
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::List { ordered: false, .. })));
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::List { ordered: true, start: 3 })));
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Table)));
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Figure)));
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Preformatted)));
        assert!(ch2
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::ThematicBreak)));

        // Chapter 3: inline style override
        let ch3 = book.load_chapter(2, &ReaderStyle::default()).unwrap();
        assert_chapter_invariants(&ch3);
        let callout = ch3
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Container))
            .expect("callout container");
        assert_eq!(callout.style.text_align, TextAlign::Right);
        assert_eq!(callout.style.background_color, Some(Color::rgb(0xf4, 0xf1, 0xea)));

        // BookSource search_document 100% parity
        let src: &dyn BookSource = &book;
        let sdoc = src.search_document(0).unwrap();
        assert_eq!(sdoc.chapter_index, 0);
        assert_eq!(sdoc.plain_text, ch1.plain_text);

        // Out-of-bounds spine index
        assert!(matches!(
            book.load_chapter(99, &ReaderStyle::default()),
            Err(EpubError::SpineIndexOutOfBounds { index: 99, len: 3 })
        ));
    }
}

#[test]
fn container_error_and_hygiene_cases() {
    // 1. A ZIP that is not an EPUB is recognised by its missing container.xml
    let not_an_epub = build_zip(&[("mimetype", b"text/plain")]);
    assert!(matches!(
        EpubBook::from_bytes(not_an_epub),
        Err(EpubError::MissingEntry(_))
    ));

    // 2. Missing container.xml
    let no_container = build_zip(&[("mimetype", b"application/epub+zip")]);
    assert!(matches!(
        EpubBook::from_bytes(no_container),
        Err(EpubError::MissingEntry(_))
    ));

    // 3. Path traversal in container.xml
    let traversal = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="../../etc/passwd"/></rootfiles></container>"#,
        ),
    ]);
    assert!(matches!(
        EpubBook::from_bytes(traversal),
        Err(EpubError::InvalidPath(_))
    ));

    // 4. Malformed XML in container.xml
    let bad_xml = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", b"<container><unclosed>"),
    ]);
    assert!(matches!(
        EpubBook::from_bytes(bad_xml),
        Err(EpubError::XmlParse { .. })
    ));

    // 5. Missing mimetype tolerated when container.xml is valid + UTF-8 BOM + case-insensitive + percent-encoding
    let bom = b"\xEF\xBB\xBF";
    let mut container_with_bom = bom.to_vec();
    container_with_bom.extend_from_slice(
        br#"<container version="1.0"><rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#,
    );
    let mut opf_with_bom = bom.to_vec();
    opf_with_bom.extend_from_slice(
        br#"<package version="3.0">
          <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
            <dc:title>Edge Case Book</dc:title>
          </metadata>
          <manifest>
            <item id="nav" href="nav/nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
            <item id="c1" href="Text/Chapter%201%20caf%C3%A9.xhtml" media-type="application/xhtml+xml"/>
            <item id="c2" href="Text/Bonus.xhtml" media-type="application/xhtml+xml"/>
          </manifest>
          <spine>
            <itemref idref="c1"/>
            <itemref idref="c2" linear="no"/>
          </spine>
        </package>"#,
    );
    let nav_in_subdir = br#"<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
      <body>
        <nav epub:type="toc">
          <ol><li><a href="../Text/Chapter%201%20caf%C3%A9.xhtml#p1">Intro</a></li></ol>
        </nav>
      </body>
    </html>"#;
    let mut ch_with_bom = bom.to_vec();
    ch_with_bom.extend_from_slice(b"<html><body><p id='p1'>Hello BOM!</p></body></html>");

    // Store chapter under lowercase path to exercise case-insensitive lookup fallback
    let edge_zip = build_zip(&[
        ("META-INF/container.xml", &container_with_bom),
        ("OEBPS/content.opf", &opf_with_bom),
        ("OEBPS/nav/nav.xhtml", nav_in_subdir),
        ("oebps/text/chapter 1 café.xhtml", &ch_with_bom),
        ("oebps/text/bonus.xhtml", b"<html><body><p>Non-linear bonus</p></body></html>"),
    ]);

    let book = EpubBook::from_bytes(edge_zip).expect("open edge-case epub");
    assert_eq!(book.metadata().title, "Edge Case Book");
    assert_eq!(book.toc().len(), 1);
    assert_eq!(book.toc()[0].spine_index, Some(0));
    assert_eq!(book.toc()[0].fragment.as_deref(), Some("p1"));
    assert!(book.spine()[0].linear);
    assert!(!book.spine()[1].linear);

    let ch0 = book.load_chapter(0, &ReaderStyle::default()).unwrap();
    assert_eq!(ch0.plain_text, "Hello BOM!");
    assert_chapter_invariants(&ch0);

    // Path traversal via read_resource must be rejected
    assert!(matches!(
        book.read_resource("../../etc/passwd"),
        Err(EpubError::InvalidPath(_))
    ));
}

#[test]
fn cover_three_step_resolution_and_spine_fallback_toc() {
    let container = br#"<container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#;

    // Heuristic cover fallback + no nav/ncx -> spine fallback TOC
    let opf = br#"<package version="2.0">
      <metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Heuristic Cover</dc:title></metadata>
      <manifest>
        <item id="img1" href="images/my_cover_art.jpg" media-type="image/jpeg"/>
        <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
      </manifest>
      <spine><itemref idref="c1"/></spine>
    </package>"#;

    let bytes = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container),
        ("content.opf", opf),
        ("images/my_cover_art.jpg", b"\xFF\xD8\xFF"),
        ("ch1.xhtml", b"<html><body><p>Body</p></body></html>"),
    ]);
    let book = EpubBook::from_bytes(bytes).unwrap();
    assert_eq!(book.metadata().cover_href.as_deref(), Some("images/my_cover_art.jpg"));
    assert_eq!(book.toc().len(), 1);
    assert_eq!(book.toc()[0].title, "Chapter 1");
    assert_eq!(book.toc()[0].spine_index, Some(0));
}

#[test]
fn html5_arena_sink_malformed_and_svg_cover() {
    // Malformed unclosed tags + adoption agency + <template> + SVG <image>
    let html = "\u{FEFF}<html><body>\
        <p>One<p>Two <b><i>nested</b></i></p>\
        <template><p>Ignored template</p></template>\
        <div><svg><image xlink:href=\"../images/cover.png\" width=\"600\" height=\"800\"/></svg></div>\
        </body></html>";
    let arena = parse_html(html).unwrap();
    assert!(!arena.nodes.is_empty());

    let doc = html_to_chapter_document(0, "OEBPS/text/cover.xhtml", html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&doc);
    assert!(doc.plain_text.contains("One"));
    assert!(doc.plain_text.contains("Two nested"));
    assert!(!doc.plain_text.contains("Ignored template"));
    assert!(doc.blocks.iter().any(|b| matches!(
        &b.kind,
        BlockKind::Image { src, width: Some(600), height: Some(800), .. } if src == "OEBPS/images/cover.png"
    )));
}

#[test]
fn css_cascade_specificity_important_and_reader_overrides() {
    let css = r#"
        @page { margin: 2em; }
        @media print { p { color: red; } }
        @media screen { p.note { color: #008000; } }
        p::before, p.ok { text-indent: 2em; }
        p { text-align: left; color: #111111; margin: 1em 2em; }
        .lead { text-align: justify; color: #222222; }
        #hero { text-align: center; page-break-before: always; orphans: 3; widows: 4; }
        div > p.imp { color: #ff0000 !important; }
    "#;
    let sheet = parse_stylesheet(css);
    let _index = CascadeIndex::from_stylesheets(&[&sheet]);

    let html = format!(
        r#"<html><head><style>{css}</style></head><body>
        <div>
          <p id="hero" class="lead ok">Hero paragraph</p>
          <p class="imp" style="color: #0000ff;">Important wins over inline</p>
          <p class="note" style="font-size: 150%; font-weight: 700;">Inline style</p>
          <h1>Centered Title</h1>
          <pre>code()</pre>
        </div>
        </body></html>"#
    );

    let doc = html_to_chapter_document(0, "ch.xhtml", &html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&doc);

    // #hero beats .lead and p
    assert_eq!(doc.blocks[0].style.text_align, TextAlign::Center);
    assert_eq!(doc.blocks[0].style.break_before, BreakBehavior::Always);
    assert_eq!(doc.blocks[0].style.orphans, 3);
    assert_eq!(doc.blocks[0].style.widows, 4);
    assert!((doc.blocks[0].style.text_indent_em - 2.0).abs() < 1e-4);
    assert!((doc.blocks[0].style.margin_top_em - 1.0).abs() < 1e-4);
    assert!((doc.blocks[0].style.margin_left_em - 2.0).abs() < 1e-4);

    // !important author beats normal inline style
    assert_eq!(doc.blocks[1].style.color, Some(Color::rgb(255, 0, 0)));

    // Inline style + @media screen
    assert_eq!(doc.blocks[2].style.color, Some(Color::rgb(0, 0x80, 0)));
    assert!((doc.blocks[2].style.font_size_em - 1.5).abs() < 1e-4);
    assert_eq!(doc.blocks[2].style.font_weight, FontWeight::Bold);

    // ReaderStyle with force_override = true
    let reader = ReaderStyle {
        font_family: Some(FontFamily::SansSerif),
        font_size_scale: 1.0,
        line_height: Some(1.8),
        text_align: Some(TextAlign::Left),
        margin_scale: 1.0,
        text_color: Some(Color::rgb(240, 240, 240)),
        background_color: Some(Color::rgb(20, 20, 20)),
        force_override: true,
        spacing: Default::default(),
    };
    let doc_override = html_to_chapter_document(0, "ch.xhtml", &html, &reader, |_| None).unwrap();
    assert_eq!(doc_override.blocks[0].style.font_family, FontFamily::SansSerif);
    assert!((doc_override.blocks[0].style.line_height - 1.8).abs() < 1e-4);
    assert_eq!(doc_override.blocks[0].style.color, Some(Color::rgb(240, 240, 240)));
    // Preformatted preserves Monospace even under force_override
    let pre = doc_override
        .blocks
        .iter()
        .find(|b| matches!(b.kind, BlockKind::Preformatted))
        .unwrap();
    assert_eq!(pre.style.font_family, FontFamily::Monospace);
    assert_eq!(doc_override.blocks[0].style.font_style, FontStyle::Normal);
}

#[test]
fn stress_epub_determinism_sentinels_and_lazy_open_performance() {
    // 1. Determinism check on small config
    let small_cfg = StressConfig {
        chapters: 4,
        words_per_chapter: 200,
        seed: 42,
        version: EpubVersion::V3,
    };
    let a = generate_stress_epub(&small_cfg).unwrap();
    let b = generate_stress_epub(&small_cfg).unwrap();
    assert_eq!(a, b, "stress EPUB generation must be deterministic");

    // 2. Full-scale 100-chapter x 10,000-word (~1M words / ~3,000 pages) stress EPUB
    let full_cfg = StressConfig::default();
    let tmp_path = std::env::temp_dir().join(format!(
        "kruthi_m1_stress_test_{}.epub",
        std::process::id()
    ));
    write_stress_epub(&full_cfg, &tmp_path).expect("write stress epub");

    let t_open = Instant::now();
    let book = EpubBook::open(&tmp_path).expect("open stress epub");
    let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

    assert_eq!(book.chapter_count(), 100);
    assert_eq!(book.toc().len(), 100);

    // Load chapter 0 (cold CSS cache) and chapter 49 (warm CSS cache) + verify sentinels
    let t_ch0 = Instant::now();
    let ch0 = book.load_chapter(0, &ReaderStyle::default()).unwrap();
    let ch0_ms = t_ch0.elapsed().as_secs_f64() * 1000.0;
    assert_chapter_invariants(&ch0);
    assert!(ch0.plain_text.contains(STRESS_SENTINELS[0].0));

    let t_ch49 = Instant::now();
    let ch49 = book.load_chapter(49, &ReaderStyle::default()).unwrap();
    let ch49_ms = t_ch49.elapsed().as_secs_f64() * 1000.0;
    assert_chapter_invariants(&ch49);
    assert!(ch49.plain_text.contains(STRESS_SENTINELS[1].0));

    let ch99 = book.load_chapter(99, &ReaderStyle::default()).unwrap();
    assert!(ch99.plain_text.contains(STRESS_SENTINELS[2].0));

    let _ = std::fs::remove_file(&tmp_path);

    eprintln!(
        "[stress 100ch x 10k words] open={open_ms:.2}ms, ch0(cold)={ch0_ms:.2}ms, ch49(warm)={ch49_ms:.2}ms"
    );
}

#[test]
fn reader_style_font_size_scale_does_not_compound_across_dom_depth() {
    let html = r#"<!DOCTYPE html>
    <html><body>
      <div><div><p id="nested"><span>Nested text</span></p></div></div>
      <h1 id="title">Heading One</h1>
      <p id="abs_px" style="font-size: 16px;">Absolute sixteen px</p>
      <p id="rel_em" style="font-size: 1.2em;">Relative em</p>
    </body></html>"#;

    let reader_15 = ReaderStyle {
        font_size_scale: 1.5,
        ..ReaderStyle::default()
    };
    let doc = html_to_chapter_document(0, "scale.xhtml", html, &reader_15, |_| None).unwrap();
    assert_chapter_invariants(&doc);

    let find_block = |id: &str| -> &Block {
        doc.blocks
            .iter()
            .find(|b| b.id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("missing block #{id}"))
    };

    // body > div > div > p > span must stay at 1.5 (not compound to 1.5^depth == 4.0)
    let nested = find_block("nested");
    assert!(
        (nested.style.font_size_em - 1.5).abs() < 1e-4,
        "expected nested block font_size_em=1.5, got {}",
        nested.style.font_size_em
    );
    match &nested.inlines[0] {
        Inline::Text { style, .. } => {
            assert!(
                (style.font_size_em - 1.5).abs() < 1e-4,
                "expected nested inline font_size_em=1.5, got {}",
                style.font_size_em
            );
        }
        other => panic!("expected Inline::Text, got {other:?}"),
    }

    // UA <h1> is 1.8 * 1.5 = 2.7
    let title = find_block("title");
    assert!(
        (title.style.font_size_em - 2.7).abs() < 1e-4,
        "expected h1 font_size_em=2.7, got {}",
        title.style.font_size_em
    );

    // Absolute 16px = 1.0em * 1.5 = 1.5
    let abs_px = find_block("abs_px");
    assert!(
        (abs_px.style.font_size_em - 1.5).abs() < 1e-4,
        "expected 16px font_size_em=1.5, got {}",
        abs_px.style.font_size_em
    );

    // Relative 1.2em on scaled parent (1.5) = 1.8
    let rel_em = find_block("rel_em");
    assert!(
        (rel_em.style.font_size_em - 1.8).abs() < 1e-4,
        "expected 1.2em font_size_em=1.8, got {}",
        rel_em.style.font_size_em
    );

    // Downscaling (0.8) also must not compound across nesting depth
    let reader_08 = ReaderStyle {
        font_size_scale: 0.8,
        ..ReaderStyle::default()
    };
    let doc_small = html_to_chapter_document(0, "scale.xhtml", html, &reader_08, |_| None).unwrap();
    let nested_small = doc_small
        .blocks
        .iter()
        .find(|b| b.id.as_deref() == Some("nested"))
        .unwrap();
    assert!(
        (nested_small.style.font_size_em - 0.8).abs() < 1e-4,
        "expected nested block font_size_em=0.8, got {}",
        nested_small.style.font_size_em
    );
}

#[test]
fn table_sections_with_display_none_are_stripped() {
    let html = r#"<!DOCTYPE html>
    <html>
      <head><style>.gone { display: none; }</style></head>
      <body>
        <table>
          <thead style="display: none"><tr><th>SECRET_THEAD_HIDDEN</th></tr></thead>
          <tbody class="gone"><tr><td>SECRET_TBODY_HIDDEN</td></tr></tbody>
          <tbody><tr><td>VISIBLE_CELL_CONTENT</td></tr></tbody>
          <tfoot style="display: none"><tr><td>SECRET_TFOOT_HIDDEN</td></tr></tfoot>
        </table>
      </body>
    </html>"#;

    let doc = html_to_chapter_document(0, "table.xhtml", html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&doc);
    assert!(!doc.plain_text.contains("SECRET_THEAD_HIDDEN"));
    assert!(!doc.plain_text.contains("SECRET_TBODY_HIDDEN"));
    assert!(!doc.plain_text.contains("SECRET_TFOOT_HIDDEN"));
    assert!(doc.plain_text.contains("VISIBLE_CELL_CONTENT"));
}

#[test]
fn container_rejects_percent_encoded_traversal_entry() {
    let container_xml = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">id-1</dc:identifier>
    <dc:title>Traversal Test</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    let ch1 = br#"<html><body><p>Safe chapter</p></body></html>"#;

    let bytes = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container_xml),
        ("OEBPS/content.opf", opf),
        ("OEBPS/ch1.xhtml", ch1),
        ("%2e%2e/escape.xhtml", b"SECRET_ENCODED"),
    ]);

    let book = EpubBook::from_bytes(bytes).expect("valid book should open");
    let err = book
        .read_resource("%2e%2e/escape.xhtml")
        .expect_err("percent-encoded traversal entry must be rejected");
    assert!(
        matches!(err, EpubError::InvalidPath(_)),
        "expected InvalidPath, got {err:?}"
    );
}

#[test]
fn container_resolves_literal_percent_encoded_zip_entry_from_opf() {
    let container_xml = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">id-2</dc:identifier>
    <dc:title>Encoded Entry Test</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="c1" href="chap%201%20%C3%A9.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    let ch1 = "<html><body><h1>Café Chapter</h1><p>Loaded from literal percent-encoded entry.</p></body></html>".as_bytes();

    let bytes = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container_xml),
        ("OEBPS/content.opf", opf),
        ("OEBPS/chap%201%20%C3%A9.xhtml", ch1),
    ]);

    let book = EpubBook::from_bytes(bytes).expect("book should open");
    let doc = book
        .load_chapter(0, &ReaderStyle::default())
        .expect("literal percent-encoded ZIP entry should resolve cleanly");
    assert_chapter_invariants(&doc);
    assert!(doc.plain_text.contains("Café Chapter"));
    assert!(doc
        .plain_text
        .contains("Loaded from literal percent-encoded entry."));
}

#[test]
fn adversarial_deeply_nested_html_and_spans_do_not_overflow_stack() {
    // 1. <div> nested 3,000 times
    let mut div_html = String::from("<!DOCTYPE html><html><body>");
    for _ in 0..3_000 {
        div_html.push_str("<div>");
    }
    div_html.push_str("<p>Deep div payload</p>");
    for _ in 0..3_000 {
        div_html.push_str("</div>");
    }
    div_html.push_str("</body></html>");

    let div_doc = html_to_chapter_document(0, "divs.xhtml", &div_html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&div_doc);

    // 2. <span> nested 10,000 times
    let mut span_html = String::from("<!DOCTYPE html><html><body><p>Prefix ");
    for _ in 0..10_000 {
        span_html.push_str("<span>");
    }
    span_html.push_str("Deep span payload");
    for _ in 0..10_000 {
        span_html.push_str("</span>");
    }
    span_html.push_str("</p></body></html>");

    let span_doc = html_to_chapter_document(0, "spans.xhtml", &span_html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&span_doc);
    assert!(span_doc.plain_text.contains("Prefix"));

    // 3. EPUB 3 Nav <ol><li> nested 3,000 times (with unclosed <meta> to exercise html5ever fallback)
    let mut nav_html = String::from(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body><nav epub:type=\"toc\">",
    );
    for i in 0..3_000 {
        nav_html.push_str(&format!("<ol><li><a href=\"ch1.xhtml\">Level {i}</a>"));
    }
    for _ in 0..3_000 {
        nav_html.push_str("</li></ol>");
    }
    nav_html.push_str("</nav></body></html>");

    let container_xml = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">deep-nav</dc:identifier>
    <dc:title>Deep Nav Test</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
    let ch1 = br#"<html><body><p>Chapter 1</p></body></html>"#;

    let bytes = build_zip(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", container_xml),
        ("OEBPS/content.opf", opf),
        ("OEBPS/nav.xhtml", nav_html.as_bytes()),
        ("OEBPS/ch1.xhtml", ch1),
    ]);

    let book = EpubBook::from_bytes(bytes).expect("deeply nested EPUB 3 Nav should open cleanly");
    assert!(!book.toc().is_empty(), "top-level TOC entries should still parse");
}

#[test]
fn adversarial_zip_bomb_entry_rejected_with_bounded_memory() {
    use std::io::Write;
    use kruthi_epub::container::MAX_ENTRY_BYTES;
    use kruthi_epub::limits::MAX_TEXT_BYTES;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    let container_xml = br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
    let opf = br#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="uid">zip-bomb</dc:identifier>
    <dc:title>Zip Bomb Test</dc:title>
    <dc:language>en</dc:language>
  </metadata>
  <manifest>
    <item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;

    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut cursor);
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        zw.start_file("mimetype", stored).unwrap();
        zw.write_all(b"application/epub+zip").unwrap();
        zw.start_file("META-INF/container.xml", deflated).unwrap();
        zw.write_all(container_xml).unwrap();
        zw.start_file("OEBPS/content.opf", deflated).unwrap();
        zw.write_all(opf).unwrap();

        // Write a tiny deflated chapter that expands to MAX_ENTRY_BYTES + 1 MiB.
        zw.start_file("OEBPS/ch1.xhtml", deflated).unwrap();
        zw.write_all(b"<html><body><p>").unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        let target_chunks = (MAX_ENTRY_BYTES as usize / chunk.len()) + 1;
        for _ in 0..target_chunks {
            zw.write_all(&chunk).unwrap();
        }
        zw.write_all(b"</p></body></html>").unwrap();
        zw.finish().unwrap();
    }

    let bytes = cursor.into_inner();
    assert!(
        bytes.len() < 1024 * 1024,
        "compressed zip bomb fixture should be tiny (<1 MiB), got {} bytes",
        bytes.len()
    );

    let book = EpubBook::from_bytes(bytes).expect("lazy open should succeed without reading bomb");
    let err = book
        .read_resource("OEBPS/ch1.xhtml")
        .expect_err("oversized deflated entry must be rejected");
    assert!(
        matches!(err, EpubError::EntryTooLarge { limit, .. } if limit == MAX_ENTRY_BYTES),
        "expected EntryTooLarge, got {err:?}"
    );

    let ch_err = book
        .load_chapter(0, &ReaderStyle::default())
        .expect_err("load_chapter must also reject oversized entry");
    assert!(
        matches!(ch_err, EpubError::EntryTooLarge { limit, .. } if limit == MAX_TEXT_BYTES),
        "expected EntryTooLarge from load_chapter, got {ch_err:?}"
    );
}

#[test]
fn adversarial_css_descendant_selector_no_exponential_backtracking() {
    let mut selector = String::from("span");
    for _ in 0..20 {
        selector.push_str(" div");
    }
    selector.push_str(" p");

    let mut html = format!("<!DOCTYPE html><html><head><style>{selector} {{ color: #ff0000; }}</style></head><body>");
    for _ in 0..40 {
        html.push_str("<div>");
    }
    html.push_str("<p id=\"leaf\">No exponential hang</p>");
    for _ in 0..40 {
        html.push_str("</div>");
    }
    html.push_str("</body></html>");

    let t0 = Instant::now();
    let doc = html_to_chapter_document(0, "backtrack.xhtml", &html, &ReaderStyle::default(), |_| None).unwrap();
    let elapsed = t0.elapsed();

    assert_chapter_invariants(&doc);
    assert!(
        elapsed.as_millis() < 50,
        "pathological descendant selector took {:?} (expected < 50ms)",
        elapsed
    );
    let leaf = doc
        .blocks
        .iter()
        .find(|b| b.id.as_deref() == Some("leaf"))
        .expect("leaf paragraph should exist");
    assert_eq!(
        leaf.style.color, None,
        "non-matching span ancestor must not apply red color"
    );
}

#[test]
fn css_mixed_child_and_descendant_selectors_match_accurately() {
    let html = r#"<!DOCTYPE html>
    <html>
      <head>
        <style>
          section > div p { font-style: italic; }
          section > div > p { font-weight: bold; }
          main > section div > article p { text-align: center; }
        </style>
      </head>
      <body>
        <main>
          <section>
            <div class="outer">
              <article>
                <div class="inner">
                  <p id="nested_hit">Matched by outer section &gt; div, not section &gt; div &gt; p</p>
                </div>
              </article>
              <p id="direct_hit">Matched by both section &gt; div p and section &gt; div &gt; p</p>
            </div>
          </section>
          <article>
            <div>
              <p id="no_section">No section ancestor</p>
            </div>
          </article>
        </main>
      </body>
    </html>"#;

    let doc = html_to_chapter_document(0, "mixed.xhtml", html, &ReaderStyle::default(), |_| None).unwrap();
    assert_chapter_invariants(&doc);

    let find_block = |id: &str| -> &Block {
        doc.blocks
            .iter()
            .find(|b| b.id.as_deref() == Some(id))
            .unwrap_or_else(|| panic!("missing block #{id}"))
    };

    // #nested_hit: inner <div> does NOT have parent <section>, but outer <div> DOES.
    // Must match `section > div p` (italic) and `main > section div > article p` (center),
    // and must NOT match `section > div > p` (bold).
    let nested = find_block("nested_hit");
    assert_eq!(nested.style.font_style, FontStyle::Italic);
    assert_eq!(nested.style.font_weight, FontWeight::Normal);
    assert_eq!(nested.style.text_align, TextAlign::Center);

    // #direct_hit: <section> > <div> > <p> matches both `section > div p` and `section > div > p`,
    // and does NOT have an <article> ancestor.
    let direct = find_block("direct_hit");
    assert_eq!(direct.style.font_style, FontStyle::Italic);
    assert_eq!(direct.style.font_weight, FontWeight::Bold);
    assert_ne!(direct.style.text_align, TextAlign::Center);

    // #no_section: no <section> ancestor at all -> none of the rules apply.
    let no_sec = find_block("no_section");
    assert_eq!(no_sec.style.font_style, FontStyle::Normal);
    assert_eq!(no_sec.style.font_weight, FontWeight::Normal);
    assert_ne!(no_sec.style.text_align, TextAlign::Center);
}




// ── Damaged but readable books ───────────────────────────────────────────────

const DAMAGED_CONTAINER: &str = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>"#;

fn package(title: &str, extra_items: &str, spine: &str) -> String {
    format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{title}</dc:title></metadata><manifest><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/><item id="c1" href="c1.xhtml" media-type="application/xhtml+xml"/><item id="c2" href="c2.xhtml" media-type="application/xhtml+xml"/>{extra_items}</manifest><spine toc="ncx">{spine}</spine></package>"#
    )
}

const TWO_CHAPTERS: &str = r#"<itemref idref="c1"/><itemref idref="c2"/>"#;

fn contents(prolog: &str, label: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>{prolog}<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1"><navMap><navPoint id="a"><navLabel><text>{label}</text></navLabel><content src="c1.xhtml#p1"/></navPoint></navMap></ncx>"#
    )
}

fn chapter(head: &str, body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?><!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd"><html xmlns="http://www.w3.org/1999/xhtml"><head>{head}</head><body>{body}</body></html>"#
    )
}

/// A two-chapter EPUB 2 book with some entries replaced, or removed with `None`.
fn damaged_book(changes: &[(&str, Option<&[u8]>)]) -> Result<EpubBook<Cursor<Vec<u8>>>, EpubError> {
    let mut entries: Vec<(&str, Vec<u8>)> = vec![
        ("mimetype", b"application/epub+zip".to_vec()),
        ("META-INF/container.xml", DAMAGED_CONTAINER.into()),
        ("OEBPS/content.opf", package("Book", "", TWO_CHAPTERS).into()),
        ("OEBPS/toc.ncx", contents("", "One").into()),
        ("OEBPS/c1.xhtml", chapter("<title>T</title>", "<p id='p1'>First</p>").into()),
        ("OEBPS/c2.xhtml", chapter("<title>T</title>", "<p>Second</p>").into()),
    ];
    for &(name, data) in changes {
        entries.retain(|(n, _)| *n != name);
        if let Some(data) = data {
            entries.push((name, data.to_vec()));
        }
    }
    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(n, d)| (*n, d.as_slice())).collect();
    EpubBook::from_bytes(build_zip(&borrowed))
}

fn chapter_text(book: &EpubBook<Cursor<Vec<u8>>>, index: usize) -> String {
    let doc = book.load_chapter(index, &ReaderStyle::default()).unwrap();
    assert_chapter_invariants(&doc);
    doc.plain_text
}

#[test]
fn undamaged_book_has_no_warnings() {
    assert!(damaged_book(&[]).unwrap().warnings().is_empty());
}

#[test]
fn standard_doctypes_are_accepted_without_warnings() {
    let ncx = contents(
        r#"<!DOCTYPE ncx PUBLIC "-//NISO//DTD ncx 2005-1//EN" "http://www.daisy.org/z3986/2005/ncx-2005-1.dtd">"#,
        "One",
    );
    let opf = format!(
        r#"<?xml version="1.0"?><!DOCTYPE package PUBLIC "+//ISBN 0-9673008-1-9//DTD OEB 1.2 Package//EN" "http://openebook.org/dtds/oeb-1.2/oebpkg12.dtd">{}"#,
        package("Book", "", TWO_CHAPTERS)
    );
    let book = damaged_book(&[
        ("OEBPS/toc.ncx", Some(ncx.as_bytes())),
        ("OEBPS/content.opf", Some(opf.as_bytes())),
    ])
    .unwrap();
    assert_eq!(book.toc()[0].title, "One");
    assert_eq!(book.toc()[0].fragment.as_deref(), Some("p1"));
    assert_eq!(book.toc()[0].spine_index, Some(0));
    assert!(book.warnings().is_empty(), "{:?}", book.warnings());
}

#[test]
fn damaged_table_of_contents_is_repaired_or_replaced() {
    for (label, expected) in [
        ("Tom & Jerry", "Tom & Jerry"),
        ("Caf&eacute;&nbsp;x", "Café x"),
        ("<b:i>One</b:i>", "One"),
    ] {
        let ncx = contents("", label);
        let book = damaged_book(&[("OEBPS/toc.ncx", Some(ncx.as_bytes()))]).unwrap();
        assert_eq!(book.toc()[0].title, expected);
        assert_eq!(book.warnings().len(), 1);
    }
    // Nothing usable left: fall back to one entry per chapter.
    for useless in [Some(&b"not xml at all"[..]), None] {
        let book = damaged_book(&[("OEBPS/toc.ncx", useless)]).unwrap();
        assert_eq!(book.toc().len(), 2);
        assert_eq!(book.warnings().len(), 1);
    }
}

#[test]
fn damaged_package_files_still_open() {
    let utf16: Vec<u8> = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>{}"#,
        package("Café", "", TWO_CHAPTERS)
    )
    .encode_utf16()
    .flat_map(u16::to_le_bytes)
    .collect();
    let latin1: Vec<u8> = format!(
        r#"<?xml version="1.0" encoding="ISO-8859-1"?>{}"#,
        package("Café", "", TWO_CHAPTERS)
    )
    .chars()
    .map(|c| c as u8)
    .collect();
    let cases: [(&str, Vec<u8>); 7] = [
        ("Tom & Jerry", package("Tom & Jerry", "", TWO_CHAPTERS).into()),
        ("Café", package("Caf&eacute;", "", TWO_CHAPTERS).into()),
        ("Café", utf16),
        ("Café", latin1),
        (
            "Book",
            format!("\n <?xml version='1.0'?>{}", package("Book", "", TWO_CHAPTERS)).into(),
        ),
        (
            "Book",
            package("Book</dc:title><calibre:series>S</calibre:series><dc:title>", "", TWO_CHAPTERS)
                .into(),
        ),
        (
            "Book",
            package("Book", r#"<item id="z" href="../../a.ttf" media-type="font/ttf"/>"#, TWO_CHAPTERS)
                .into(),
        ),
    ];
    for (title, opf) in cases {
        let book = damaged_book(&[("OEBPS/content.opf", Some(&opf))]).unwrap();
        assert_eq!(book.metadata().title, title);
        assert_eq!(book.chapter_count(), 2);
        assert_eq!(chapter_text(&book, 1), "Second");
    }
}

#[test]
fn wrong_mimetype_is_only_a_warning() {
    for mimetype in [Some(&b"application/zip"[..]), Some(b""), Some(b"\xFF"), None] {
        let book = damaged_book(&[("mimetype", mimetype)]).unwrap();
        assert_eq!(book.chapter_count(), 2);
        assert_eq!(book.warnings().len(), 1);
    }
}

#[test]
fn spine_entries_missing_from_the_manifest_are_skipped() {
    let opf = package("Book", "", r#"<itemref idref="ghost"/><itemref idref="c2"/>"#);
    let book = damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes()))]).unwrap();
    assert_eq!(book.chapter_count(), 1);
    assert_eq!(chapter_text(&book, 0), "Second");
    assert_eq!(book.warnings().len(), 1);

    let opf = package("Book", "", r#"<itemref idref="ghost"/>"#);
    assert!(matches!(
        damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes()))]),
        Err(EpubError::InvalidOpf(_))
    ));
}

#[test]
fn self_closed_elements_do_not_swallow_the_chapter() {
    let spacers: String = (0..300)
        .map(|i| format!("<div class='sp'/><p>para{i}</p>"))
        .collect();
    for (head, body, expected) in [
        ("<title/>", "<p>Text</p>", "Text"),
        ("<script src='a.js'/>", "<p>Text</p>", "Text"),
        ("<style type='text/css'/>", "<p>Text</p>", "Text"),
        ("", "<p>a</p><iframe src='v'/><p>b</p>", "a\nb"),
        ("", spacers.as_str(), "para299"),
    ] {
        let xhtml = chapter(head, body);
        let book = damaged_book(&[("OEBPS/c1.xhtml", Some(xhtml.as_bytes()))]).unwrap();
        let text = chapter_text(&book, 0);
        assert!(text.ends_with(expected), "{head}{body:.40}: {text:?}");
    }

    // A page anchor must not turn the text after it into a link.
    let xhtml = chapter("", "<p>One <a id='pg1' href='x'/>two</p>");
    let book = damaged_book(&[("OEBPS/c1.xhtml", Some(xhtml.as_bytes()))]).unwrap();
    let doc = book.load_chapter(0, &ReaderStyle::default()).unwrap();
    assert!(!format!("{:?}", doc.blocks).contains("link: Some"));
}

#[test]
fn chapters_in_legacy_encodings_are_readable() {
    let cp1252 = b"<?xml version='1.0' encoding='windows-1252'?><html><body><p>\x93Ishma\xEBl\x94</p></body></html>";
    let book = damaged_book(&[("OEBPS/c1.xhtml", Some(cp1252))]).unwrap();
    assert_eq!(chapter_text(&book, 0), "“Ishmaël”");

    let mut utf16 = vec![0xFF, 0xFE];
    utf16.extend("<html><body><p>ಕೃತಿ</p></body></html>".encode_utf16().flat_map(u16::to_le_bytes));
    let book = damaged_book(&[("OEBPS/c1.xhtml", Some(&utf16))]).unwrap();
    assert_eq!(chapter_text(&book, 0), "ಕೃತಿ");
}

#[test]
fn copy_protection_is_reported_but_font_obfuscation_is_not() {
    let encrypted = |algorithm: &str, uri: &str| {
        format!(
            r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><EncryptionMethod Algorithm="{algorithm}"/><CipherData><CipherReference URI="{uri}"/></CipherData></EncryptedData></encryption>"#
        )
    };
    let open = |xml: String| damaged_book(&[("META-INF/encryption.xml", Some(xml.as_bytes()))]);
    const AES: &str = "http://www.w3.org/2001/04/xmlenc#aes128-cbc";

    assert!(matches!(
        open(encrypted(AES, "OEBPS/c1.xhtml")),
        Err(EpubError::DrmProtected)
    ));
    let fonts = open(encrypted("http://www.idpf.org/2008/embedding", "OEBPS/a.otf")).unwrap();
    assert!(fonts.warnings().is_empty());
    assert_eq!(open(encrypted(AES, "OEBPS/video.mp4")).unwrap().warnings().len(), 1);
    assert_eq!(open("garbage".into()).unwrap().warnings().len(), 1);
}

#[test]
fn copy_protection_is_found_behind_key_info_and_on_the_package_file() {
    let entry = |uri: &str| {
        format!(
            r#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><EncryptedData xmlns="http://www.w3.org/2001/04/xmlenc#"><EncryptionMethod Algorithm="http://www.w3.org/2001/04/xmlenc#aes128-cbc"/><KeyInfo xmlns="http://www.w3.org/2000/09/xmldsig#"><EncryptedKey xmlns="http://www.w3.org/2001/04/xmlenc#"><CipherData><CipherReference URI="META-INF/key.bin"/></CipherData></EncryptedKey></KeyInfo><CipherData><CipherReference URI="{uri}"/></CipherData></EncryptedData></encryption>"#
        )
    };
    assert!(matches!(
        damaged_book(&[("META-INF/encryption.xml", Some(entry("OEBPS/c1.xhtml").as_bytes()))]),
        Err(EpubError::DrmProtected)
    ));
    // The list may spell a path differently from the package file.
    for uri in ["OEBPS/%631.xhtml", "oebps/C1.XHTML"] {
        assert!(matches!(
            damaged_book(&[("META-INF/encryption.xml", Some(entry(uri).as_bytes()))]),
            Err(EpubError::DrmProtected)
        ));
    }
    assert!(matches!(
        damaged_book(&[
            ("META-INF/encryption.xml", Some(entry("OEBPS/content.opf").as_bytes())),
            ("OEBPS/content.opf", Some(b"\x8Frandom")),
        ]),
        Err(EpubError::DrmProtected)
    ));
}

#[test]
fn hostile_warnings_are_bounded_and_printable() {
    let spine = format!(
        r#"<itemref idref="c1"/><itemref idref="{}"/>{}"#,
        "x".repeat(1_000_000),
        r#"<itemref idref="ghost"/>"#.repeat(10_000)
    );
    let opf = package("Book", "", &spine);
    let book = damaged_book(&[
        ("OEBPS/content.opf", Some(opf.as_bytes())),
        ("mimetype", Some(b"\x1b[31mfake\r\nline")),
    ])
    .unwrap();
    assert!(book.warnings().len() <= 100);
    assert!(book
        .warnings()
        .iter()
        .all(|w| w.chars().count() <= 300 && !w.chars().any(char::is_control)));
}

#[test]
fn warnings_describe_what_happened_to_the_table_of_contents() {
    let book = damaged_book(&[("OEBPS/toc.ncx", Some(b"<ncx><broken"))]).unwrap();
    assert_eq!(book.toc().len(), 2);
    assert_eq!(book.warnings().len(), 1);
    assert!(!book.warnings()[0].contains("repaired"), "{:?}", book.warnings());

    let nav = r#"<item id="nav" href="missing.xhtml" properties="nav" media-type="application/xhtml+xml"/>"#;
    let opf = package("Book", nav, TWO_CHAPTERS);
    let book = damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes()))]).unwrap();
    assert_eq!(book.toc()[0].title, "One");
    assert_eq!(book.warnings().len(), 1);

    let container = DAMAGED_CONTAINER.replace("<rootfiles>", "<rootfiles>&");
    let book = damaged_book(&[("META-INF/container.xml", Some(container.as_bytes()))]).unwrap();
    assert_eq!(book.warnings().len(), 1);
}

// ── Limits on hostile books ──────────────────────────────────────────────────

fn load_body(head: &str, body: &str) -> Result<ChapterDocument, EpubError> {
    let html = chapter(head, body);
    let book = damaged_book(&[("OEBPS/c1.xhtml", Some(html.as_bytes()))]).unwrap();
    let result = book.load_chapter(0, &ReaderStyle::default());
    // Whatever happens to one chapter, the others stay readable.
    assert_eq!(chapter_text(&book, 1), "Second");
    result
}

#[test]
fn oversized_chapters_are_refused_and_the_rest_stay_readable() {
    let attributes: String = (0..4_000).map(|i| format!(" a{i}=''")).collect();
    let unclosed_bold: String = (0..20_000).map(|i| format!("<b a{i}=''>")).collect();
    for (what, body) in [
        ("elements", "<p>a".repeat(800_000)),
        ("unclosed bold text", unclosed_bold),
        ("attributes", format!("<p{attributes}>a</p>")),
        ("attributes that start with =", format!("<p{}>a</p>", attributes.replace(" a", " ="))),
        ("attributes on an end tag", format!("<p>a</p{attributes}>")),
        ("copied attribute names", format!("<p><b {}>{}", "a".repeat(1 << 20), "<p>x".repeat(500))),
        ("copied class names", format!("<p><b class=\"{}\">{}", "a ".repeat(50_000), "<p>x".repeat(500))),
        ("text", format!("<p>{}</p>", "word ".repeat(650_000)).repeat(5)),
        ("one paragraph", "word ".repeat(810_000)),
        ("one Chinese paragraph", "\u{4E2D}".repeat(1_100_000)),
        ("line breaks", "a<br/>".repeat(401_000)),
    ] {
        let result = load_body("", &body);
        assert!(matches!(result, Err(EpubError::LimitExceeded(_))), "{what}");
    }
}

#[test]
fn large_ordinary_chapters_still_open() {
    let dictionary = "<p class=\"e\"><b class=\"hw\">word</b> <i>n.</i> \
        <span class=\"d\">what the word means, at length</span></p>\n";
    let bible = "<p><a id=\"v\"></a><span class=\"v\">1</span> In the beginning God created \
        the heaven and the earth. And the earth was without form, and void.</p>\n";
    let verse = "A line of verse that rhymes with time<br/>\n";
    let chinese = format!("<p>{}</p>\n", "\u{4E2D}\u{6587}".repeat(50));
    // About a million characters each, far more than one chapter of a normal book.
    for (what, body) in [
        ("dictionary", dictionary.repeat(15_000)),
        ("bible", bible.repeat(10_000)),
        ("verse", verse.repeat(30_000)),
        ("chinese", chinese.repeat(11_000)),
    ] {
        let doc = load_body("<style>.hw{font-weight:bold}.d{margin:0}</style>", &body);
        assert!(doc.unwrap().total_chars > 500_000, "{what}");
    }
}

#[test]
fn oversized_styles_are_ignored_but_the_text_is_shown() {
    let red = "p{color:red}".repeat(200_000);
    let selectors = vec!["p"; 5_000].join(",");
    let declarations = "orphans:1;".repeat(5_000);
    let multiplied = format!("{selectors}{{{declarations}}}");
    for css in [red, multiplied, "p{color:red}".repeat(800_000)] {
        let doc = load_body(&format!("<style>{css}</style>"), "<p>Text</p>").unwrap();
        assert_eq!(doc.plain_text, "Text");
    }

    // Each rule is compared with each element, which has to stop at some point.
    let rules: String = (0..20_000).map(|i| format!("p:not(.a{i}) .b, div p.x{i}{{margin:0}}")).collect();
    let body = "<div><p class='x1'>a</p></div>".repeat(20_000);
    let doc = load_body(&format!("<style>{rules}</style>"), &body).unwrap();
    assert_eq!(doc.plain_text.matches('a').count(), 20_000);
}

#[test]
fn many_linked_styles_share_one_limit() {
    let sheet = "p{color:red}".repeat(60_000);
    let names: Vec<String> = (0..30).map(|i| format!("OEBPS/s{i}.css")).collect();
    let links: String = (0..30)
        .map(|i| format!(r#"<link rel="stylesheet" href="s{i}.css"/>"#))
        .collect();
    let html = chapter(&links, "<p>Text</p>");
    let mut changes = vec![("OEBPS/c1.xhtml", Some(html.as_bytes()))];
    changes.extend(names.iter().map(|name| (name.as_str(), Some(sheet.as_bytes()))));
    let book = damaged_book(&changes).unwrap();
    assert_eq!(chapter_text(&book, 0), "Text");
}

#[test]
fn copied_link_targets_and_font_names_are_limited() {
    let long = "x".repeat(100_000);
    let body = format!("<a href=\"http://{long}\">{}</a>", "<b>a</b><i>b</i>".repeat(2_000));
    let head = format!("<style>body{{font-family:{long}}}</style>");
    let doc = load_body(&head, &body).unwrap();
    assert_eq!(doc.plain_text.len(), 4_000);
    let size = format!("{doc:?}").len();
    assert!(size < 30_000_000, "{size} bytes");
}

#[test]
fn package_and_contents_lists_are_limited() {
    use kruthi_epub::limits::{MAX_SPINE_ITEMS, MAX_TOC_ENTRIES};

    let spine = r#"<itemref idref="c1"/>"#.repeat(MAX_SPINE_ITEMS + 10);
    let points = r#"<navPoint><navLabel><text>a</text></navLabel><content src="c1.xhtml"/></navPoint>"#
        .repeat(MAX_TOC_ENTRIES + 10);
    let ncx = format!("<ncx><navMap>{points}</navMap></ncx>");
    let opf = package("Book", "", &spine);
    let book = damaged_book(&[
        ("OEBPS/content.opf", Some(opf.as_bytes())),
        ("OEBPS/toc.ncx", Some(ncx.as_bytes())),
    ])
    .unwrap();
    assert_eq!(book.chapter_count(), MAX_SPINE_ITEMS);
    assert_eq!(book.toc().len(), MAX_TOC_ENTRIES);
    assert!(book.warnings().iter().any(|w| w.contains("too many chapters")));
}

#[test]
fn nested_namespaces_do_not_multiply() {
    let nested: String = (0..50_000).map(|i| format!("<a xmlns:p{i}='x'>")).collect();
    let ncx = format!("<ncx><navMap>{nested}{}</navMap></ncx>", "</a>".repeat(50_000));
    let book = damaged_book(&[("OEBPS/toc.ncx", Some(ncx.as_bytes()))]).unwrap();
    assert_eq!(chapter_text(&book, 0), "First");

    let nav = format!("<html><body><nav>{nested}</nav></body></html>");
    let items = r#"<item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/>"#;
    let opf = package("Book", items, TWO_CHAPTERS);
    let book = damaged_book(&[
        ("OEBPS/content.opf", Some(opf.as_bytes())),
        ("OEBPS/nav.xhtml", Some(nav.as_bytes())),
    ])
    .unwrap();
    assert_eq!(chapter_text(&book, 0), "First");
}

#[test]
fn repeated_body_tags_share_the_limits() {
    let tags: String = (0..200)
        .map(|tag| {
            let attributes: String = (0..500).map(|i| format!(" a{tag}_{i}")).collect();
            format!("<body{attributes}>")
        })
        .collect();
    assert!(matches!(load_body("", &tags), Err(EpubError::LimitExceeded(_))));
}

#[test]
fn styles_stop_at_the_work_limit_within_one_rule() {
    // Each of these would take billions of steps, or run out of stack or memory.
    let first = "p:first-child".to_string() + &":first-child".repeat(100_000);
    let classes = "a ".repeat(500_000);
    for (css, body) in [
        (format!("{first}{{color:red}}"), format!("{}<p>x</p>", "<!---->".repeat(50_000))),
        (format!("{}{{color:red}}", ".a".repeat(50_000)), format!("<p class=\"{classes}\">x</p>")),
        (".a{color:red}".repeat(40_000), format!("<p class=\"{classes}\">x</p>")),
        ("@media{".repeat(100_000), "<p>x</p>".into()),
        (format!("p{{color:{}", "f(".repeat(100_000)), "<p>x</p>".into()),
        (format!("{}p{{color:red}}", "p,".repeat(500_000)), "<p>x</p>".into()),
        // Long names that differ only at the end, and long chains of parents.
        (
            format!("#{}1 > p{{color:red}}", "a".repeat(5_000_000)),
            format!("<div id=\"{}0\">{}x</div>", "a".repeat(5_000_000), "<p></p>".repeat(100_000)),
        ),
        (format!("{}p{{color:red}}", "a>".repeat(90_000)), "<p></p>".repeat(100_000) + "x"),
        (String::new(), format!("<p style=\"color:{}\">x</p>", "f(".repeat(30_000))),
    ] {
        let doc = load_body(&format!("<style>{css}</style>"), &body).unwrap();
        assert_eq!(doc.plain_text, "x", "{css:.30}");
    }
}

#[test]
fn moderately_nested_styles_still_apply() {
    let css = "@media screen{@media all{.x{font-weight:bold}}}";
    let doc = load_body(&format!("<style>{css}</style>"), "<p class='y x x'>x</p>").unwrap();
    assert_eq!(doc.blocks[0].style.font_weight, kruthi_epub::FontWeight::Bold);
}

#[test]
fn full_contents_list_keeps_parents_and_their_children() {
    use kruthi_epub::limits::MAX_TOC_ENTRIES;

    let point = |inner: &str| {
        format!(r#"<navPoint><navLabel><text>a</text></navLabel><content src="c1.xhtml"/>{inner}</navPoint>"#)
    };
    let part = point(&point("").repeat(MAX_TOC_ENTRIES / 2 + 10));
    let ncx = format!("<ncx><navMap>{part}{part}</navMap></ncx>");
    let book = damaged_book(&[("OEBPS/toc.ncx", Some(ncx.as_bytes()))]).unwrap();
    let kept: usize = book.toc().iter().map(|entry| 1 + entry.children.len()).sum();
    assert_eq!((book.toc().len(), kept), (2, MAX_TOC_ENTRIES));
}

#[test]
fn long_encryption_and_title_lists_open_quickly() {
    let encrypted: String = (0..20_000)
        .map(|i| format!(r#"<EncryptedData><CipherData><CipherReference URI="x{i}"/></CipherData></EncryptedData>"#))
        .collect();
    let encryption = format!("<encryption>{encrypted}</encryption>");
    let titles = r#"<dc:title id="t">a</dc:title>"#.repeat(20_000);
    let refined = r##"<meta property="x" refines="#t">y</meta>"##.repeat(20_000);
    let main = r##"<dc:title id="m">Main</dc:title><meta property="title-type" refines="#m">main</meta>"##;
    let opf = package("Book", "", &r#"<itemref idref="c1"/>"#.repeat(20_000))
        .replace("</metadata>", &format!("{titles}{refined}{main}</metadata>"));
    let start = std::time::Instant::now();
    let book = damaged_book(&[
        ("META-INF/encryption.xml", Some(encryption.as_bytes())),
        ("OEBPS/content.opf", Some(opf.as_bytes())),
    ])
    .unwrap();
    assert_eq!(book.metadata().title, "Main");
    assert!(start.elapsed().as_secs() < 30);
}

#[test]
fn attributes_found_only_by_the_xml_repair_are_counted() {
    let hidden: String = (0..4_000).map(|i| format!("\u{A0}a{i}")).collect();
    let opf = package("Book", "", TWO_CHAPTERS).replace("<package", &format!("<package {hidden}"));
    let result = damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes()))]);
    assert!(matches!(result, Err(EpubError::LimitExceeded(_))));
}

#[test]
fn very_long_titles_are_shortened() {
    let doc = load_body(&format!("<title>{}</title>", "é".repeat(5_000)), "<p>x</p>").unwrap();
    assert_eq!(doc.title.unwrap().chars().count(), 1_000);
}

#[test]
fn child_and_descendant_selectors_combine() {
    let css = "div > .a .b > i{color:#010203} .a > i{color:#040506}";
    let body = "<div><div class='a'><p class='b'><i>x</i></p></div></div>";
    let doc = load_body(&format!("<style>{css}</style>"), body).unwrap();
    let text = format!("{:?}", doc.blocks);
    assert!(text.contains("r: 1, g: 2, b: 3") && !text.contains("r: 4, g: 5, b: 6"), "{text}");
}

#[test]
fn chapters_cannot_be_larger_than_the_archive_says() {
    let html = chapter("", &format!("<p>x</p><!--{}-->", " ".repeat(500_000)));
    let opf = package("Book", "", r#"<itemref idref="c1"/>"#);
    let mut bytes = build_zip(&[
        ("META-INF/container.xml", DAMAGED_CONTAINER.as_bytes()),
        ("OEBPS/c1.xhtml", html.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
    ]);
    // Claim in the archive's directory that the chapter is empty.
    let record = bytes
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"PK\x01\x02")
        .map(|(at, _)| at)
        .find(|&at| bytes[at + 46..].starts_with(b"OEBPS/c1.xhtml"))
        .unwrap();
    bytes[record + 24..record + 28].fill(0);
    let book = EpubBook::from_bytes(bytes).unwrap();
    // Limits on reading a whole book rely on the size being right.
    assert_eq!(BookSource::chapter_file_size(&book, 0), 0);
    assert!(book.load_chapter(0, &ReaderStyle::default()).is_err());
}

#[test]
fn books_keep_centred_lines_and_lists_without_bullets() {
    let html = r#"<html><head><style>
        .toc { list-style: none } .far { text-align: right }
        .motto { text-align: center }
    </style></head><body>
        <h2>A Heading</h2><p>Running text.</p>
        <p class="motto">For a friend</p><p class="far">The Author</p>
        <ul class="toc"><li>One</li></ul><ul><li>Two</li></ul><ol><li>Three</li></ol>
    </body></html>"#;
    let reader = ReaderStyle {
        text_align: Some(TextAlign::Justify),
        force_override: true,
        ..ReaderStyle::default()
    };
    let doc = html_to_chapter_document(0, "ch.xhtml", html, &reader, |_| None).unwrap();
    let aligned: Vec<_> = doc.blocks[..4].iter().map(|b| b.style.text_align).collect();
    let wanted = [TextAlign::Left, TextAlign::Justify, TextAlign::Center, TextAlign::Right];
    assert_eq!(aligned, wanted);
    let markers: Vec<_> = doc.blocks[4..]
        .iter()
        .map(|list| match &list.children[0].kind {
            BlockKind::ListItem { marker } => marker.as_deref(),
            other => panic!("not an item: {other:?}"),
        })
        .collect();
    assert_eq!(markers, [None, Some("\u{2022}"), Some("1.")]);
}

#[test]
fn styles_reach_the_paragraph_right_after_a_heading() {
    let html = r#"<html><head><style>
        p { text-indent: 1em } h2 + p { text-indent: 0 } div>h2 + p + p.x { text-indent: 3em }
    </style></head><body><div>
        <h2>One</h2>
        <!-- here --> <p>First</p> text <p class="x">Second</p><p>Third</p>
    </div></body></html>"#;
    let doc = html_to_chapter_document(0, "ch.xhtml", html, &ReaderStyle::default(), |_| None);
    let doc = doc.unwrap();
    let blocks = if doc.blocks.len() == 1 { &doc.blocks[0].children } else { &doc.blocks };
    let indents: Vec<f32> = blocks
        .iter()
        .filter(|b| matches!(b.kind, BlockKind::Paragraph))
        .map(|b| b.style.text_indent_em)
        .collect();
    // The loose text is a paragraph too.
    assert_eq!(indents, [0.0, 0.0, 3.0, 1.0]);
}

#[test]
fn superscripts_stay_raised_in_books_that_shift_them_by_hand() {
    let html = r#"<html><head><style>
        sup, sub { vertical-align: baseline; position: relative; top: -0.5em }
    </style></head><body><p>m<sup>2</sup> H<sub>2</sub>O</p></body></html>"#;
    let doc = html_to_chapter_document(0, "ch.xhtml", html, &ReaderStyle::default(), |_| None);
    let styles: Vec<_> = doc.unwrap().blocks[0]
        .inlines
        .iter()
        .filter_map(|i| match i {
            Inline::Text { style, .. } => Some((style.superscript, style.subscript)),
            _ => None,
        })
        .collect();
    let plain = (false, false);
    assert_eq!(styles, [plain, (true, false), plain, (false, true), plain]);
}

#[test]
fn styles_for_other_media_are_left_out() {
    let is_used = |query: &str| !parse_stylesheet(&format!("@media {query} {{ p {{ margin: 0 }} }}")).rules.is_empty();
    for query in ["screen", "all", "only screen and (min-width: 30em)", "print, screen", "not print", "(orientation: portrait)", "not amzn-mobi", "", "(color)", "(monochrome: 0)"] {
        assert!(is_used(query), "{query}");
    }
    for query in ["print", "amzn-kf8", "amzn-mobi", "not screen", "screen and (max-width: 480px)", "(prefers-color-scheme: dark)", "speech, print", "print, ", ", print", "(color: 0)", "(min-monochrome: 1)"] {
        assert!(!is_used(query), "{query}");
    }
}

#[test]
fn unfinished_selectors_style_nothing() {
    for selector in ["h2 +", "h2 >", "div > + p", "+ p"] {
        let css = format!("{selector} {{ color: #010203 }}");
        assert!(parse_stylesheet(&css).rules.is_empty(), "{selector}");
    }
    assert_eq!(parse_stylesheet("div > p , h2 + p { color: #010203 }").rules[0].selectors.len(), 2);
}

#[test]
fn list_markers_are_hidden_only_when_asked() {
    let has_markers = |css: &str| {
        let doc = load_body(&format!("<style>ul{{{css}}}</style>"), "<ul><li>x</li></ul>").unwrap();
        !format!("{:?}", doc.blocks).contains("list_markers: false")
    };
    for css in ["list-style: disc outside none", "list-style: decimal none", "list-style-type: circle"] {
        assert!(has_markers(css), "{css}");
    }
    for css in ["list-style: none", "list-style: none inside", "list-style-type: none"] {
        assert!(!has_markers(css), "{css}");
    }
    assert!(!has_markers("list-style-type: none; list-style-type: inherit"));
}

#[test]
fn the_inner_one_of_nested_raised_and_lowered_letters_counts() {
    let doc = load_body("", "<p><sup>x<sub>1</sub></sup><sub>2<sup>a</sup></sub></p>").unwrap();
    let text = format!("{:?}", doc.blocks);
    let raised: Vec<bool> =
        text.match_indices("superscript: ").map(|(i, m)| text[i + m.len()..].starts_with("true")).collect();
    let lowered: Vec<bool> =
        text.match_indices("subscript: ").map(|(i, m)| text[i + m.len()..].starts_with("true")).collect();
    assert_eq!(raised, [true, false, false, true], "{text}");
    assert_eq!(lowered, [false, true, true, false], "{text}");
}

fn body_text(body: &str) -> String {
    let doc = load_body("", body).unwrap();
    assert_chapter_invariants(&doc);
    doc.plain_text
}

#[test]
fn no_text_of_tables_and_lists_is_left_out() {
    let table = "<table><caption>Of <i>herbs</i></caption><tr><td>cell</td></tr></table>";
    assert_eq!(body_text(table), "Of herbs\ncell");
    let hidden = "<table><caption style=\"display:none\">Of herbs</caption><tr><td>cell</td></tr></table>";
    assert_eq!(body_text(hidden), "cell");
    let list = "<ul><li>one</li><ul><li>two</li></ul><p>three</p>four<li>five</li></ul>";
    assert_eq!(body_text(list), "one\ntwo\nthree\nfour\nfive");
    assert_eq!(body_text("<ol><ol><li>verse</li></ol></ol>"), "verse");
}

#[test]
fn blocks_inside_a_line_do_not_run_together() {
    for (body, text) in [
        ("<center><p>One.</p><p>Two.</p></center>", "One.\nTwo."),
        ("<h1><div>Chapter 1</div><div>The Title</div></h1>", "Chapter 1\nThe Title"),
        ("<h2><span style=\"display:block\">Two</span><span style=\"display:block\">Name</span></h2>", "Two\nName"),
        ("<a id=\"x\"><p>One.</p><p>Two.</p></a>", "One.\nTwo."),
        ("<a href=\"y.xhtml\"><p>One.</p><p>Two.</p></a>", "One.\nTwo."),
        ("<ins><p>One.</p><p>Two.</p></ins>", "One.\nTwo."),
        ("<figure><figcaption><p>One.</p><p>Two.</p></figcaption></figure>", "One.\nTwo."),
        // These stay in their line.
        ("<p><span style=\"display:block; float:left\">O</span>nce</p>", "Once"),
        ("<p><font>On</font><nobr>ce</nobr> <big>upon</big></p>", "Once upon"),
    ] {
        assert_eq!(body_text(body), text, "{body}");
    }
}

#[test]
fn text_that_is_nested_deeply_or_literal_is_kept() {
    for tag in ["div", "blockquote", "span"] {
        let body = format!("{}deep words{}", format!("<{tag}>").repeat(400), format!("</{tag}>").repeat(400));
        assert_eq!(body_text(&body), "deep words", "{tag}");
    }
    assert_eq!(body_text("<p>a <![CDATA[<b> & c]]> d</p>"), "a <b> & c d");
}

fn picture_book(pictures: &str) -> EpubBook<Cursor<Vec<u8>>> {
    let png = [&b"\x89PNG\r\n\x1a\n\0\0\0\x0DIHDR"[..], &[0, 0, 2, 88, 0, 0, 3, 132]].concat();
    let page = chapter("", pictures);
    damaged_book(&[("OEBPS/c1.xhtml", Some(page.as_bytes())), ("OEBPS/p.png", Some(&png))]).unwrap()
}

#[test]
fn pictures_have_the_shape_of_their_files() {
    let doc = picture_book(
        "<img src=\"p.png\"/><img src=\"p.png\" width=\"300\"/><img src=\"p.png\" height=\"90px\"/>\
         <img src=\"p.png\" width=\"100%\"/><img src=\"p.png\" width=\"10\" height=\"10\"/><img src=\"none.png\"/>\
         <p>In a line <img src=\"p.png\"/></p>",
    )
    .load_chapter(0, &ReaderStyle::default())
    .unwrap();
    let mut sizes: Vec<_> = doc
        .blocks
        .iter()
        .filter_map(|block| match block.kind {
            BlockKind::Image { width, height, .. } => Some((width, height)),
            _ => None,
        })
        .collect();
    sizes.extend(doc.blocks.iter().flat_map(|block| &block.inlines).filter_map(|inline| match inline {
        Inline::Image { width, height, .. } => Some((*width, *height)),
        _ => None,
    }));
    let size = |w, h| (Some(w), Some(h));
    let whole = size(600, 900);
    assert_eq!(sizes, [whole, size(300, 450), size(60, 90), whole, size(10, 10), (None, None), whole]);
}

#[test]
fn files_are_found_however_their_names_are_stored() {
    for (listed, stored) in [
        ("caf\u{e9}.xhtml", "cafe\u{301}.xhtml"),
        ("cafe\u{301}.xhtml", "caf\u{e9}.xhtml"),
        ("ಕೊನೆ.xhtml", "ಕ\u{cc6}\u{cc2}ನೆ.xhtml"),
        ("Pr%E9face.xhtml", "Préface.xhtml"),
    ] {
        let opf = package("T", "", "<itemref idref=\"c1\"/>").replace("c1.xhtml", listed);
        let page = chapter("", "<p>found</p>");
        let stored = format!("OEBPS/{stored}");
        let book = damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes())), (&stored, Some(page.as_bytes()))]).unwrap();
        assert_eq!(chapter_text(&book, 0), "found", "{listed}");
    }
}

#[test]
fn old_and_unfinished_packages_are_understood() {
    let opf = package("T", "", "");
    let book = damaged_book(&[("OEBPS/content.opf", Some(opf.as_bytes()))]).unwrap();
    assert!(book.chapter_count() > 0 && !book.warnings().is_empty());

    let old = package("T", "", "<itemref idref=\"c1\"/>")
        .replace("<dc:title>", "<dc-metadata><dc:Title>")
        .replace("</dc:title>", "</dc:Title><dc:Creator>Someone</dc:Creator></dc-metadata>");
    let book = damaged_book(&[("OEBPS/content.opf", Some(old.as_bytes()))]).unwrap();
    assert_eq!((book.metadata().title.as_str(), book.metadata().authors.len()), ("T", 1));

    let book = damaged_book(&[("OEBPS/c1.xhtml", None)]).unwrap();
    assert!(book.warnings().iter().any(|w| w.contains("missing")), "{:?}", book.warnings());
}

#[test]
fn no_text_is_left_out_or_joined() {
    let text = |body: &str| {
        let page = chapter("", body);
        let book = damaged_book(&[("OEBPS/c1.xhtml", Some(page.as_bytes()))]).unwrap();
        chapter_text(&book, 0)
    };
    let table = text("<p>Before.</p><table><caption>The <i>caption</i></caption><tr><td>a</td><td>b</td></tr></table>");
    assert!(table.starts_with("Before.\nThe caption\na\nb"), "{table}");
    let list = text("<ul><li>one</li><ul><li>inside</li></ul>loose <b>words</b><p>a paragraph</p><li>two</li></ul>");
    assert_eq!(list.trim(), "one\ninside\nloose words\na paragraph\ntwo");
    assert_eq!(text("<h1><div>Chapter 1</div><div>The Title</div></h1>").trim(), "Chapter 1\nThe Title");
    assert_eq!(text("<center><p>One.</p><p>Two.</p></center>").trim(), "One.\nTwo.");
    assert_eq!(text("<a href='#x'><h2>Name</h2><p>More</p></a>after").trim(), "Name\nMore\nafter");
    let spans = "<p><span style='display:block'>A line</span><span style='display:block'>Another</span> end</p>";
    assert_eq!(text(spans).trim(), "A line\nAnother\nend");
    // Nothing changes where there is nothing to repair.
    assert_eq!(text("<p>One <b>bold</b> <a href='#x'>link</a>.<br/>New line</p>").trim(), "One bold link.\nNew line");
}
