//! Text set with real fonts: Tiro Kannada, and EB Garamond cut down to Latin.

use kruthi_epub::{
    Block, BlockKind, ChapterDocument, ComputedBlockStyle, ComputedInlineStyle, FontFamily,
    FontStyle, FontWeight, Inline, Spacing, TextAlign, WhiteSpace,
};
use kruthi_layout::{
    layout_chapter, set_line, ChapterLayout, DisplayItem, FontError, FontId, FontSet, FontSpec,
    PageDisplayList, ProportionalMeasurer, TextMeasurer, Viewport,
};

const TIRO: &[u8] = include_bytes!("fonts/TiroKannada-Regular.ttf");
const GARAMOND: &[u8] = include_bytes!("fonts/EBGaramond-Latin.ttf");

/// From the novel ಮಾಲತಿ (1913).
const PROSE: &str = "ಸೊಗಸಾಗಿ ಅಲಂಕರಿಸಲ್ಪಟ್ಟಿದ್ದ ಕೊಠಡಿಯಲ್ಲಿ ವಿಧವಿಧವಾದ ದೀಪಗಳು ಉರಿಯುತ್ತ ಬೆಳಕಾಗಿದೆ. \
ಶೋಭನೆಯು ಕಲ್ಲಿನ ಮೇಜಿನ ಬಳಿ ಇದ್ದ ಒಂದು ಸೋಫಾದಮೇಲೆ ಕುಳಿತುಕೊಂಡು ಜಪಾನ ದೇಶದ ಪಾನದಾನದಿಂದ ಚಿಗರು \
ವೀಳ್ಯದೆಲೆಯನ್ನು ತೆಗೆದು ಗಂಡನಿಗೋಸ್ಕರ ಮಡಿಸಿಡುತ್ತಾಳೆ. ಪಾರ್ಶ್ವದಲ್ಲಿ ಮತ್ತೊಂದು ಸೋಫಾದಮೇಲೆ ರಮೇಶನು \
ಅರ್ಧ ಶಾಯಿತನಾಗಿ ಒರಗಿಕೊಂಡು ಸಂಸ್ಕೃತದ ರತ್ನಾವಳಿ ನಾಟಕವನ್ನು ಓದುತ್ತ ಹೆಂಡತಿಗೆ ಅದರ ಅರ್ಥವನ್ನು ಹೇಳುತ್ತಾನೆ. \
ರಮೇಶನು ವಿಲಾಯತಿಯಿಂದ ಹಿಂದಿರಿಗಿ ಬಂದವನಾದರೂ ಸಂಸ್ಕೃತಾಭ್ಯಾಸವನ್ನು ಬಿಟ್ಟಿರಲಿಲ್ಲ.";

fn fonts() -> FontSet {
    let mut fonts = FontSet::new();
    fonts.add(GARAMOND.to_vec(), 0, FontFamily::Serif).unwrap();
    fonts.add(TIRO.to_vec(), 0, FontFamily::Serif).unwrap();
    fonts
}

fn spec(size: f32) -> FontSpec {
    FontSpec::new(FontFamily::Serif, size, FontWeight::Normal, FontStyle::Normal)
}

/// A chapter of one paragraph for each list of inline texts.
fn chapter(paragraphs: &[&[(&str, ComputedInlineStyle)]], style: ComputedBlockStyle) -> ChapterDocument {
    let mut plain = String::new();
    let mut blocks = Vec::new();
    for parts in paragraphs {
        let (char_offset, byte_offset) = (plain.chars().count(), plain.len());
        let mut inlines = Vec::new();
        for (text, inline_style) in *parts {
            inlines.push(Inline::Text {
                text: (*text).to_string(),
                style: inline_style.clone(),
                link: None,
                char_offset: plain.chars().count(),
                byte_offset: plain.len(),
            });
            plain.push_str(text);
        }
        blocks.push(Block {
            id: None,
            kind: BlockKind::Paragraph,
            style: style.clone(),
            inlines,
            children: vec![],
            char_offset,
            byte_offset,
            char_len: plain.chars().count() - char_offset,
        });
        plain.push('\n');
    }
    ChapterDocument {
        spine_index: 0,
        href: "c.xhtml".into(),
        title: None,
        blocks,
        total_chars: plain.chars().count(),
        plain_text: plain,
    }
}

fn paragraph(text: &str, text_align: TextAlign) -> ChapterDocument {
    let style = ComputedBlockStyle { text_align, ..Default::default() };
    chapter(&[&[(text, ComputedInlineStyle::default())]], style)
}

fn viewport(width: f32) -> Viewport {
    Viewport { width, height: 900.0, ..Viewport::default() }
}

struct Run<'a> {
    x: f32,
    y: f32,
    width: f32,
    text: &'a str,
    start: usize,
    end: usize,
}

fn runs(page: &PageDisplayList) -> Vec<Run<'_>> {
    page.items
        .iter()
        .filter_map(|item| match item {
            DisplayItem::TextRun { x, y, width, text, char_offset_start, char_offset_end, .. } => {
                Some(Run {
                    x: *x,
                    y: *y,
                    width: *width,
                    text,
                    start: *char_offset_start,
                    end: *char_offset_end,
                })
            }
            _ => None,
        })
        .collect()
}

/// Text and right edge of each line.
fn lines(layout: &ChapterLayout) -> Vec<(String, f32)> {
    let mut out: Vec<(String, f32)> = Vec::new();
    for page in &layout.pages {
        let mut last_y = f32::NEG_INFINITY;
        for run in runs(page) {
            if run.y != last_y {
                out.push((String::new(), 0.0));
                last_y = run.y;
            }
            let line = out.last_mut().unwrap();
            line.0.push_str(run.text);
            line.1 = run.x + run.width;
        }
    }
    out
}

/// The runs hold exactly the chapter's text, apart from spaces, which may be between runs.
fn assert_text_kept(layout: &ChapterLayout, doc: &ChapterDocument) {
    let chars: Vec<char> = doc.plain_text.chars().collect();
    let mut at = 0;
    for page in &layout.pages {
        for run in runs(page) {
            assert!(chars[at..run.start].iter().all(|c| c.is_whitespace() || *c == '\u{AD}'));
            if run.end > run.start {
                let source: String = chars[run.start..run.end].iter().collect();
                assert_eq!(source, run.text);
                at = run.end;
            }
        }
    }
    assert!(chars[at..].iter().all(|c| c.is_whitespace() || *c == '\u{AD}'));
}

#[test]
fn kannada_letters_join() {
    let fonts = fonts();
    let glyphs = |text: &str| fonts.shape_word(text, &spec(16.0)).unwrap().glyphs.len();
    // ಕ್ಷ is three characters and one glyph. ಸ್ತ್ರೀ is six characters and three.
    assert_eq!(glyphs("ಕ್ಷ"), 1);
    assert_eq!(glyphs("ಸ್ತ್ರೀ"), 3);
    // A zero-width non-joiner keeps the letters apart, and draws nothing itself.
    assert_eq!(glyphs("ಕ್\u{200C}ಷ"), 2);

    // The reph of ರ್ಕ is written after the letter that follows it.
    let reph = fonts.shape_word("ರ್ಕ", &spec(16.0)).unwrap();
    let ka = fonts.shape_word("ಕ", &spec(16.0)).unwrap();
    assert_eq!(reph.glyphs[0].glyph_id, ka.glyphs[0].glyph_id);

    // Every character of the sample exists in the fonts.
    for word in PROSE.split(' ') {
        let shaped = fonts.shape_word(word, &spec(16.0)).unwrap();
        assert!(shaped.glyphs.iter().all(|g| g.glyph_id != 0), "{word}");
    }
}

#[test]
fn carets_cover_whole_syllables() {
    let fonts = fonts();
    let starts = |text: &str| -> Vec<usize> {
        let word = fonts.shape_word(text, &spec(16.0)).unwrap();
        let mut at = 0.0;
        for caret in &word.carets {
            assert!((caret.x0 - at).abs() < 1e-4, "{text}: gap in {:?}", word.carets);
            at = caret.x1;
        }
        assert!((at - word.width).abs() < 1e-4);
        word.carets.iter().map(|c| c.byte as usize).collect()
    };
    assert_eq!(starts("ಸ್ತ್ರೀ"), [0]);
    assert_eq!(starts("ಕನ್ನಡ"), [0, 3, 12]);
    // Kerning and ligatures still leave each Latin letter selectable.
    assert_eq!(starts("office"), [0, 1, 2, 3, 4, 5]);
    assert_eq!(starts("a\u{AD}b"), [0, 1, 3]);
    assert_eq!(starts(""), [0; 0]);
}

#[test]
fn each_script_uses_its_font() {
    let fonts = fonts();
    let used = |text: &str| -> Vec<FontId> {
        let mut ids: Vec<_> =
            fonts.shape_word(text, &spec(16.0)).unwrap().glyphs.iter().map(|g| g.font).collect();
        ids.dedup();
        ids
    };
    let latin = used("hello")[0];
    let kannada = used("ಕನ್ನಡ")[0];
    assert_ne!(latin, kannada);
    assert_eq!(fonts.face(latin).unwrap().file, 0);
    assert_eq!(fonts.face(kannada).unwrap().file, 1);
    assert_eq!(used("helloಕನ್ನಡ"), [latin, kannada]);
    // Punctuation matches the letters it stands next to.
    assert_eq!(used("“ಕನ್ನಡ,”"), [kannada]);
    assert_eq!(used("“hello,”"), [latin]);

    // Bold comes from the variable font's weight axis.
    let bold = FontSpec { weight: FontWeight::Bold, ..spec(16.0) };
    let id = fonts.shape_word("hello", &bold).unwrap().glyphs[0].font;
    assert_eq!(fonts.face(id).unwrap().weight_axis, Some(700.0));
    assert!(fonts.measure_str("hello", &bold) > fonts.measure_str("hello", &spec(16.0)));
}

#[test]
fn fonts_can_be_asked_for_by_name() {
    let fonts = fonts();
    let width = |family: &str| {
        let font = FontSpec { family: FontFamily::Custom(family.into()), ..spec(16.0) };
        fonts.measure_str("hello", &font)
    };
    assert_eq!(width("No Such Font"), fonts.measure_str("hello", &spec(16.0)));
    assert_ne!(width("tiro kannada"), width("No Such Font"));
}

#[test]
fn bad_fonts_are_refused_and_an_empty_set_still_works() {
    let mut fonts = FontSet::new();
    for data in [vec![], b"not a font".to_vec(), TIRO[..200].to_vec()] {
        assert_eq!(fonts.add(data, 0, FontFamily::Serif), Err(FontError::NotAFont));
    }
    assert_eq!(fonts.add(TIRO.to_vec(), 7, FontFamily::Serif), Err(FontError::NotAFont));
    let doc = paragraph(PROSE, TextAlign::Left);
    let empty = layout_chapter(&doc, &viewport(400.0), &fonts);
    assert_eq!(empty, layout_chapter(&doc, &viewport(400.0), &ProportionalMeasurer));
    assert!(empty.pages[0].glyph_runs(&fonts).is_empty());
}

#[test]
fn kannada_prose_fits_and_divides_between_syllables() {
    let fonts = fonts();
    let mut divided = 0;
    for width in [200.0, 240.0, 300.0, 360.0, 420.0, 600.0] {
        for align in [TextAlign::Left, TextAlign::Justify] {
            let doc = paragraph(PROSE, align);
            let layout = layout_chapter(&doc, &viewport(width), &fonts);
            assert_text_kept(&layout, &doc);
            let lines = lines(&layout);
            for (i, (text, right)) in lines.iter().enumerate() {
                assert!(*right <= width - 40.0 + 0.05, "{width}: {text} ends at {right}");
                if align == TextAlign::Justify && i + 1 < lines.len() && text.contains(' ') {
                    assert!(*right > width - 40.05, "{width}: {text} ends at {right}");
                }
                // No line starts with a sign that belongs to the letter before it.
                let first = text.chars().next().unwrap() as u32;
                assert!((0x0C85..=0x0CB9).contains(&first), "{text}");
                divided += usize::from(text.ends_with('-'));
            }
        }
    }
    assert!(divided > 10, "only {divided} words divided");
}

#[test]
fn justified_lines_reach_the_margin_without_fonts_too() {
    let text = "The unquestionably straightforward characterization of extraordinary \
        circumstances notwithstanding, it nevertheless remained uncomfortable throughout.";
    let doc = paragraph(text, TextAlign::Justify);
    for width in [220.0, 260.0, 300.0] {
        let layout = layout_chapter(&doc, &viewport(width), &ProportionalMeasurer);
        let page = &layout.pages[0];
        let mut by_line: Vec<Vec<Run>> = Vec::new();
        for run in runs(page) {
            match by_line.last_mut() {
                Some(line) if line[0].y == run.y => line.push(run),
                _ => by_line.push(vec![run]),
            }
        }
        by_line.pop();
        for line in by_line.iter().filter(|l| l.len() > 1) {
            let last = line.last().unwrap();
            assert!((last.x + last.width - (width - 40.0)).abs() < 0.05, "{width}: {}", last.text);
        }
    }
}

#[test]
fn publisher_hyphens_win_and_headings_are_not_divided() {
    let fonts = fonts();
    let word = "ಸಂಸ್ಕೃತಾಭ್ಯಾಸವನ್ನು";
    let hyphenated = word.replace("ವನ್ನು", "\u{AD}ವನ್ನು");
    let widest = fonts.measure_str("ಸಂಸ್ಕೃತಾಭ್ಯಾಸ-", &spec(16.0)) + 82.0;
    let doc = paragraph(&hyphenated, TextAlign::Left);
    let layout = layout_chapter(&doc, &viewport(widest), &fonts);
    let texts: Vec<String> = lines(&layout).into_iter().map(|l| l.0).collect();
    assert_eq!(texts, ["ಸಂಸ್ಕೃತಾಭ್ಯಾಸ-", "ವನ್ನು"]);

    // On one line, the unused hyphen does not split the word or show.
    let layout = layout_chapter(&doc, &viewport(600.0), &fonts);
    let whole = runs(&layout.pages[0]);
    assert_eq!(whole.len(), 1);
    assert!((whole[0].width - fonts.measure_str(word, &spec(16.0))).abs() < 0.01);

    let mut doc = paragraph(&format!("{word} {word}"), TextAlign::Left);
    doc.blocks[0].kind = BlockKind::Heading { level: 1 };
    let layout = layout_chapter(&doc, &viewport(250.0), &fonts);
    assert_eq!(lines(&layout).iter().map(|l| l.0.trim_end()).collect::<Vec<_>>(), [word, word]);
}

#[test]
fn taps_find_the_syllable_that_is_drawn_there() {
    let fonts = fonts();
    for align in [TextAlign::Left, TextAlign::Justify] {
        let doc = paragraph(PROSE, align);
        let layout = layout_chapter(&doc, &viewport(330.0), &fonts);
        let page = &layout.pages[0];
        let chars: Vec<char> = doc.plain_text.chars().collect();
        let mut tapped = 0;
        for offset in 0..chars.len() - 1 {
            for rect in page.selection_rects(offset, offset + 1, &fonts) {
                let (x, y) = (rect.x + rect.width * 0.5, rect.y + rect.height * 0.5);
                let hit = page.hit_test(x, y, &fonts).unwrap();
                // The tap gives the start of the syllable, whose highlight is the same.
                assert!(hit.char_offset <= offset);
                assert_eq!(page.selection_rects(hit.char_offset, offset + 1, &fonts), [rect]);
                assert!(!chars[hit.char_offset..offset].contains(&' '));
                let byte: usize = chars[..hit.char_offset].iter().map(|c| c.len_utf8()).sum();
                assert_eq!(hit.byte_offset, byte);
                tapped += 1;
            }
        }
        assert!(tapped > 300, "{tapped}");
    }
}

#[test]
fn glyphs_are_drawn_where_the_text_is() {
    let fonts = fonts();
    for align in [TextAlign::Left, TextAlign::Justify] {
        let doc = paragraph(PROSE, align);
        let layout = layout_chapter(&doc, &viewport(330.0), &fonts);
        let page = &layout.pages[0];
        let glyph_runs = page.glyph_runs(&fonts);
        let mut drawn = vec![false; page.items.len()];
        for run in &glyph_runs {
            drawn[run.item_index as usize] = true;
            let DisplayItem::TextRun { x, y, baseline, width, height, .. } =
                &page.items[run.item_index as usize]
            else {
                panic!("glyphs for something that is not text");
            };
            for glyph in &run.glyphs {
                assert!(glyph.x >= *x - 8.0 && glyph.x <= x + width + 0.1);
                assert!((glyph.y - baseline).abs() < 16.0);
                assert!(glyph.y > *y && glyph.y < y + height);
            }
        }
        assert!(drawn.iter().all(|&d| d));
    }
}

#[test]
fn a_word_in_two_styles_keeps_its_place() {
    let fonts = fonts();
    let plain = ComputedInlineStyle::default();
    let underlined = ComputedInlineStyle { underline: true, ..plain.clone() };
    let doc = chapter(
        &[&[("ಅಂತ", plain.clone()), ("ರ್ಧಾನ", underlined), ("ವಾಗಿ ಹೋಯಿತು", plain)]],
        ComputedBlockStyle::default(),
    );
    let layout = layout_chapter(&doc, &viewport(600.0), &fonts);
    assert_text_kept(&layout, &doc);
    let runs = runs(&layout.pages[0]);
    assert_eq!(runs.len(), 3);
    for pair in runs.windows(2) {
        assert!((pair[0].x + pair[0].width - pair[1].x).abs() < 0.01);
    }
}

#[test]
fn kannada_lines_are_as_tall_as_the_font_asks() {
    let fonts = fonts();
    let height = |text: &str, line_height: f32| {
        let doc = paragraph(text, TextAlign::Left);
        let view = Viewport { line_height, ..viewport(300.0) };
        let layout = layout_chapter(&doc, &view, &fonts);
        let runs = runs(&layout.pages[0]);
        runs.iter().map(|r| r.y).find(|y| *y > runs[0].y).unwrap() - runs[0].y
    };
    let latin = "An ordinary sentence in English that is long enough for two lines or more.";
    assert!((height(latin, 1.45) - 16.0 * 1.45).abs() < 0.01);
    // Tiro Kannada recommends 1.794.
    assert!((height(PROSE, 1.45) - 16.0 * 1.794).abs() < 0.01);
    // The reader's setting still counts.
    assert!(height(PROSE, 1.2) < height(PROSE, 1.45));
    assert!(height(PROSE, 1.8) > height(PROSE, 1.45));
}

#[test]
fn hostile_text_is_handled() {
    let fonts = fonts();
    let long = "ಕ್".repeat(3_000);
    let marks = format!("ಕ{}", "\u{0CBF}".repeat(3_000));
    let texts = [
        long.as_str(),
        marks.as_str(),
        "\u{0CCD}\u{0CCD}\u{200D}\u{200C}",
        "\u{AD}\u{AD} \u{AD}",
        "-\u{301}-\u{301}-",
        "か\u{3099}か\u{3099}か\u{3099}",
        "שלום עולם ಕನ್ನಡשלום",
        "\u{E000}\u{10FFFF}😀👩‍👩‍👧",
        "a\u{A0}b\u{200B}c\u{2028}d",
    ];
    let whitespaces = [WhiteSpace::Normal, WhiteSpace::Pre, WhiteSpace::PreWrap, WhiteSpace::NoWrap];
    for text in texts {
        for white_space in whitespaces {
            for width in [81.0, 120.0, 400.0] {
                let style = ComputedBlockStyle {
                    white_space,
                    text_align: TextAlign::Justify,
                    ..Default::default()
                };
                let doc = chapter(&[&[(text, ComputedInlineStyle::default())]], style);
                let layout = layout_chapter(&doc, &viewport(width), &fonts);
                for page in &layout.pages {
                    page.glyph_runs(&fonts);
                    page.selection_rects(1, 3, &fonts);
                    for run in runs(page) {
                        assert!(run.x.is_finite() && run.width.is_finite());
                        page.hit_test(run.x + run.width * 0.7, run.y + 1.0, &fonts);
                    }
                }
            }
        }
    }
}

/// DejaVu Sans cut down to Latin and Hebrew letters with their marks.
const DEJAVU: &[u8] = include_bytes!("fonts/DejaVuSans-Hebrew.ttf");

fn with_dejavu() -> FontSet {
    let mut fonts = fonts();
    fonts.add(DEJAVU.to_vec(), 0, FontFamily::Serif).unwrap();
    fonts
}

#[test]
fn accents_come_from_a_font_that_has_them() {
    let fonts = with_dejavu();
    let glyphs = |text: &str| fonts.shape_word(text, &spec(16.0)).unwrap().glyphs.clone();
    for text in ["r\u{323}", "r\u{304}a", "ka\u{323}s\u{323}n\u{323}a"] {
        assert!(glyphs(text).iter().all(|g| g.glyph_id != 0), "{text}");
    }
    // This font has ç, but no separate cedilla.
    let mut fonts = FontSet::new();
    fonts.add(DEJAVU.to_vec(), 0, FontFamily::Serif).unwrap();
    fonts.add(TIRO.to_vec(), 0, FontFamily::Serif).unwrap();
    let word = fonts.shape_word("gac\u{327}a", &spec(16.0)).unwrap();
    assert!(word.glyphs.iter().all(|g| g.font == FontId(0) && g.glyph_id != 0));
}

#[test]
fn right_to_left_words_keep_their_width() {
    let fonts = with_dejavu();
    for text in ["שָׁל", "שָׁלוֹם", "בְּ"] {
        let word = fonts.shape_word(text, &spec(16.0)).unwrap();
        let carets: f32 = word.carets.iter().map(|c| c.x1 - c.x0).sum();
        assert!((carets - word.width).abs() < 1e-4, "{text}: {word:?}");
        assert!(word.carets.iter().all(|c| c.x1 > c.x0), "{text}: {word:?}");
        assert!(word.carets.windows(2).all(|p| p[0].byte < p[1].byte));
    }
}

#[test]
fn soft_hyphens_only_divide_words() {
    let fonts = fonts();
    let whitespaces = [WhiteSpace::Normal, WhiteSpace::PreWrap];
    let texts = [
        "\u{AD}ಕನ್ನಡ \u{AD}ಭಾಷೆ ಕನ್ನಡ\u{AD} ಭಾಷೆ\u{AD}",
        "ಕನ್ನಡ-\u{AD}ಭಾಷೆ ಕನ್ನಡ\u{AD}\u{AD}ಭಾಷೆ",
        "\u{AD}super\u{AD}cali\u{AD} fragilistic a-\u{AD}b hello\u{AD}",
        "漢\u{AD}字漢\u{AD}字",
        "ಕ\u{AD}ಾಕ\u{AD}ಾಕ\u{AD}ಾ",
        "か\u{3099}か\u{3099} a-\u{301}b-\u{301}",
    ];
    for text in texts {
        let hyphens = text.matches('-').count();
        for white_space in whitespaces {
            for width in (112..240).step_by(3) {
                let style = ComputedBlockStyle { white_space, ..Default::default() };
                let doc = chapter(&[&[(text, ComputedInlineStyle::default())]], style);
                let layout = layout_chapter(&doc, &viewport(width as f32), &fonts);
                assert_text_kept(&layout, &doc);
                let lines = lines(&layout);
                for (i, (line, _)) in lines.iter().enumerate() {
                    let seen = line.replace('\u{AD}', "");
                    assert!(!seen.contains("--") && !seen.contains(" -"), "{width}: {lines:?}");
                    assert!(!seen.trim().is_empty(), "{width}: {lines:?}");
                    assert!(!seen.starts_with(['\u{CBE}', '\u{3099}', '\u{301}']), "{lines:?}");
                    // Every added hyphen has more of its word on the next line.
                    assert!(!seen.ends_with('-') || i + 1 < lines.len(), "{width}: {lines:?}");
                }
                // A hyphen is only added inside a word that has a soft one inside it.
                let added = lines.iter().map(|l| l.0.matches('-').count()).sum::<usize>() - hyphens;
                let all: String = lines.iter().map(|l| format!("{}|", l.0)).collect();
                assert!(!all.contains("ಭಾಷೆ-") && !all.contains("cali-|") && !all.contains("hello-"), "{all}");
                assert!(added == 0 || !text.contains('漢'), "{all}");
            }
        }
    }
}

#[test]
fn a_soft_hyphen_between_styles_still_divides() {
    let fonts = fonts();
    let plain = ComputedInlineStyle::default();
    let underlined = ComputedInlineStyle { underline: true, ..plain.clone() };
    for (first, second) in [("ಸಂಸ್ಕೃತ\u{AD}", "ಭಾಷೆಯು"), ("ಸಂಸ್ಕೃತ", "\u{AD}ಭಾಷೆಯು")] {
        let parts = [(first, plain.clone()), (second, underlined.clone())];
        let doc = chapter(&[&parts], ComputedBlockStyle::default());
        let layout = layout_chapter(&doc, &viewport(150.0), &fonts);
        let texts: Vec<String> =
            lines(&layout).into_iter().map(|l| l.0.replace('\u{AD}', "")).collect();
        assert_eq!(texts, ["ಸಂಸ್ಕೃತ-", "ಭಾಷೆಯು"]);
    }
}

#[test]
fn hyphens_stay_inside_the_margin() {
    let fonts = fonts();
    let words = ["ಸಂಸ್ಕೃತಾಭ್ಯಾಸವನ್ನು", "ಅಲಂಕರಿಸಲ್ಪಟ್ಟಿದ್ದ", "ಸಂಸ್ಕೃ\u{AD}ತಾಭ್ಯಾ\u{AD}ಸವನ್ನು"];
    for text in words.iter().map(|w| w.to_string()).chain([words.join(" "), PROSE.to_string()]) {
        for align in [TextAlign::Left, TextAlign::Justify, TextAlign::Right] {
            for step in 0..60 {
                let width = 140.0 + step as f32 * 1.7;
                let doc = paragraph(&text, align);
                let layout = layout_chapter(&doc, &viewport(width), &fonts);
                for (line, right) in lines(&layout) {
                    assert!(right <= width - 40.0 + 0.05, "{width} {align:?}: {line} at {right}");
                }
                // What is drawn stays inside its run, also when the spaces were shrunk.
                for page in &layout.pages {
                    let glyph_runs = page.glyph_runs(&fonts);
                    for (i, item) in page.items.iter().enumerate() {
                        let DisplayItem::TextRun { x, width: w, .. } = item else { continue };
                        for g in glyph_runs.iter().filter(|r| r.item_index as usize == i) {
                            assert!(g.glyphs.iter().all(|g| g.x <= x + w + 0.5));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn syllables_stay_whole_in_narrow_columns_without_fonts() {
    let text = "ಸ್ತ್ರೀಸ್ತ್ರೀಶಕ್ತಿ";
    let doc = paragraph(text, TextAlign::Left);
    for width in [81.0, 90.0, 104.0, 120.0, 160.0] {
        let layout = layout_chapter(&doc, &viewport(width), &ProportionalMeasurer);
        for (line, _) in lines(&layout) {
            assert!(!line.ends_with('\u{CCD}'), "{width}: {line}");
            assert!(!line.starts_with('\u{CC0}'), "{width}: {line}");
        }
    }
}

#[test]
fn line_height_fits_every_script_in_the_text() {
    let fonts = fonts();
    let height = |text: &str| {
        let layout = layout_chapter(&paragraph(text, TextAlign::Left), &viewport(300.0), &fonts);
        let DisplayItem::TextRun { height, .. } = layout.pages[0].items[0] else { panic!() };
        height
    };
    for text in ["। ಕನ್ನಡದ ಪಠ್ಯ", "हिन्दी ಮತ್ತು ಕನ್ನಡ"] {
        assert!((height(text) - height("ಕನ್ನಡ")).abs() < 0.01, "{text}: {}", height(text));
    }
}

/// A font whose letters pull spaces in from both sides, and one that is broken.
struct Kerned {
    space: f32,
    before: f32,
    advance: f32,
}

impl TextMeasurer for Kerned {
    fn font_metrics(&self, font: &FontSpec) -> kruthi_layout::FontMetrics {
        let mut m = ProportionalMeasurer.font_metrics(font);
        m.space_width = self.space * font.size_px;
        m
    }
    fn measure_str(&self, text: &str, font: &FontSpec) -> f32 {
        ProportionalMeasurer.measure_str(text, font)
    }
    fn measure_char(&self, ch: char, font: &FontSpec) -> f32 {
        ProportionalMeasurer.measure_char(ch, font)
    }
    fn shapes(&self) -> bool {
        true
    }
    fn shape_word(&self, word: &str, _: &FontSpec) -> Option<std::sync::Arc<kruthi_layout::ShapedWord>> {
        let carets = word.char_indices().enumerate().map(|(i, (byte, _))| kruthi_layout::Caret {
            byte: byte as u32,
            x0: i as f32 * self.advance,
            x1: (i + 1) as f32 * self.advance,
        });
        Some(std::sync::Arc::new(kruthi_layout::ShapedWord {
            width: word.chars().count() as f32 * self.advance,
            carets: carets.collect(),
            space_before: self.before,
            space_after: self.space,
            ..Default::default()
        }))
    }
}

#[test]
fn words_never_overlap() {
    let font = Kerned { space: 0.1, before: -0.15, advance: 0.5 };
    for align in [TextAlign::Left, TextAlign::Justify] {
        let doc = paragraph("one two three four five six seven eight", align);
        let layout = layout_chapter(&doc, &viewport(200.0), &font);
        let page = &layout.pages[0];
        let mut last = (f32::NEG_INFINITY, 0.0);
        for offset in 0..doc.total_chars {
            for r in page.selection_rects(offset, offset + 1, &font) {
                assert!(r.width >= 0.0);
                assert!(r.y > last.0 || r.x >= last.1 - 0.01, "{offset}: {r:?} after {last:?}");
                last = (r.y, r.x + r.width);
            }
        }
    }
}

#[test]
fn letters_are_spaced_out_only_between_each_other() {
    let fonts = fonts();
    let width = |text: &str, tracking| set_line(text, &spec(20.0), &fonts, tracking).width;
    let near = |a: f32, b: f32| (a - b).abs() < 0.01;
    // Two spaces between three letters, and none after the last.
    assert!(near(width("sea", 0.1), width("sea", 0.0) + 2.0 * 2.0));
    assert!(near(width("a sea", 0.1), width("a sea", 0.0) + 4.0 * 2.0));
    // An accent stays on its letter.
    assert!(near(width("e\u{301}a", 0.1), width("e\u{301}a", 0.0) + 2.0));
    assert!(near(width("ಕಡಲು", 0.1), width("ಕಡಲು", 0.0)));
}

/// Room between letters and words is the same in measuring, in line breaking and in drawing.
#[test]
fn room_between_letters_and_words() {
    let fonts = fonts();
    let spacing = Spacing { letter: 0.1, word: 0.3 };
    let (usual, spaced) = (spec(20.0), spec(20.0).spaced(spacing));
    let wider = |text: &str| fonts.measure_str(text, &spaced) - fonts.measure_str(text, &usual);
    assert!((wider("abc") - 3.0 * 2.0).abs() < 0.01, "{}", wider("abc"));
    // Two words, with the space between them.
    assert!((wider("abc abc") - (7.0 * 2.0 + 6.0)).abs() < 0.01, "{}", wider("abc abc"));
    // Room is left between whole aksharas, and none for a soft hyphen.
    assert!((wider("ಸಂಸ್ಕೃತ") - 3.0 * 2.0).abs() < 0.01, "{}", wider("ಸಂಸ್ಕೃತ"));
    assert!((wider("ab\u{AD}c") - 3.0 * 2.0).abs() < 0.01);
    // Letters that stand apart are not drawn as one.
    let glyphs = |text: &str, font: &FontSpec| fonts.shape_word(text, font).unwrap().glyphs.len();
    assert_eq!((glyphs("fi", &usual), glyphs("fi", &spaced)), (1, 2));

    for text in ["The office of the first fjord, efficient and unhurried. ".repeat(12), PROSE.repeat(2)] {
        let style = ComputedBlockStyle { text_align: TextAlign::Justify, ..Default::default() };
        let inline = ComputedInlineStyle { spacing, ..Default::default() };
        let doc = chapter(&[&[(&text, inline)]], style);
        let layout = layout_chapter(&doc, &viewport(500.0), &fonts);
        let plain = layout_chapter(&paragraph(&text, TextAlign::Justify), &viewport(500.0), &fonts);
        let count = |l: &ChapterLayout| l.pages.iter().map(|p| runs(p).len()).sum::<usize>();
        assert!(count(&layout) > count(&plain));
        for page in &layout.pages {
            for run in runs(page) {
                assert!(run.x + run.width <= 460.5, "{} ends at {}", run.text, run.x + run.width);
            }
            // The last letter that is drawn lies inside its line.
            for run in page.glyph_runs(&fonts) {
                let last = run.glyphs.iter().map(|g| g.x).fold(0.0, f32::max);
                assert!(last < 460.0, "{last}");
            }
        }
    }
}

#[test]
fn a_word_of_a_million_letters_does_not_take_quadratic_time() {
    let started = std::time::Instant::now();
    let fonts = fonts();
    for text in ["a".repeat(1_000_000), "ಕ".repeat(200_000)] {
        layout_chapter(&paragraph(&text, TextAlign::Left), &viewport(400.0), &fonts);
    }
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}
