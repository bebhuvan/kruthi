//! Following links, footnotes and entries of the table of contents.

use std::io::{Cursor, Write};

use kruthi_core::{DisplayItemDto, KruthiEngine, LinkTargetDto, NoteTextDto, PlaceDto, Viewport};
use zip::write::SimpleFileOptions;

const BOOK: &str = "book";

/// An open book with these chapter bodies in `text/0.xhtml` and so on, and an extra file
/// that is not a chapter.
struct Reader(KruthiEngine);

impl Reader {
    fn open(chapters: &[&str]) -> Self {
        Self::open_with_nav(chapters, "")
    }

    fn open_with_nav(chapters: &[&str], nav: &str) -> Self {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut add = |name: &str, data: &str| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data.as_bytes()).unwrap();
        };
        add("mimetype", "application/epub+zip");
        add(
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
        );
        let (mut items, mut spine) = (String::new(), String::new());
        for (i, body) in chapters.iter().enumerate() {
            let head = "<head><style>.gone { display: none }</style></head>";
            add(
                &format!("text/{i}.xhtml"),
                &format!(r#"<html xmlns:epub="http://www.idpf.org/2007/ops">{head}<body>{body}</body></html>"#),
            );
            items += &format!(
                r#"<item id="c{i}" href="text/{i}.xhtml" media-type="application/xhtml+xml"/>"#
            );
            spine += &format!(r#"<itemref idref="c{i}"/>"#);
        }
        add("map.png", "png");
        add(
            "nav.xhtml",
            &format!(r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol>{nav}</ol></nav></body></html>"#),
        );
        add(
            "c.opf",
            &format!(
                r#"<package version="3.0"><metadata/><manifest>{items}<item id="n" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="p" href="map.png" media-type="image/png"/></manifest><spine>{spine}</spine></package>"#
            ),
        );
        let bytes = zip.finish().unwrap().into_inner();
        let mut engine = KruthiEngine::open_in_memory().unwrap();
        engine.open_book_bytes(BOOK, bytes).unwrap();
        Self(engine)
    }

    fn page_items(&mut self, chapter: u32, page: u32) -> Vec<DisplayItemDto> {
        self.0
            .get_page(BOOK, chapter, page, Viewport::default())
            .unwrap()
            .items
    }

    /// Tap the first link in a chapter with this text.
    fn tap(&mut self, chapter: u32, label: &str) -> LinkTargetDto {
        let viewport = Viewport::default();
        let pages = self.0.paginate_chapter(BOOK, chapter, viewport).unwrap().page_count;
        for page in 0..pages {
            for item in self.page_items(chapter, page) {
                let DisplayItemDto::TextRun {
                    x,
                    y,
                    width,
                    height,
                    text,
                    link_href: Some(_),
                    ..
                } = item
                else {
                    continue;
                };
                if text.trim() == label {
                    let (x, y) = (x + width / 2.0, y + height / 2.0);
                    let hit = self
                        .0
                        .hit_test(BOOK, chapter, page, viewport, x, y)
                        .unwrap()
                        .unwrap();
                    let target = self.0.follow_link(BOOK, chapter, hit.char_offset, viewport);
                    return target.unwrap().unwrap();
                }
            }
        }
        panic!("no link {label:?}");
    }

    fn place(&mut self, chapter: u32, label: &str) -> PlaceDto {
        match self.tap(chapter, label) {
            LinkTargetDto::Place { place, .. } => place,
            other => panic!("{label:?} leads to {other:?}"),
        }
    }

    fn note(&mut self, chapter: u32, label: &str) -> Option<NoteTextDto> {
        match self.tap(chapter, label) {
            LinkTargetDto::Place { note, .. } => note,
            other => panic!("{label:?} leads to {other:?}"),
        }
    }

    fn note_text(&mut self, chapter: u32, label: &str) -> Option<String> {
        self.note(chapter, label).map(|note| note.text)
    }

    /// The text of a chapter from an offset, up to the end of the page.
    fn text_at(&mut self, place: PlaceDto) -> String {
        let mut text = String::new();
        for item in self.page_items(place.chapter_index, place.page_index) {
            if let DisplayItemDto::TextRun {
                text: run,
                char_offset_start,
                char_offset_end,
                ..
            } = item
            {
                if char_offset_end > place.char_offset.max(char_offset_start) {
                    let skipped = place.char_offset.saturating_sub(char_offset_start);
                    text.extend(run.chars().skip(skipped as usize));
                    text.push(' ');
                }
            }
        }
        text
    }
}

fn long_text() -> String {
    "<p>Some words to fill the page before what comes next in this chapter.</p>".repeat(100)
}

#[test]
fn links_lead_to_the_page_with_the_named_element() {
    let long = long_text();
    let target = format!(
        r#"{long}<p id="block">Alpha here.</p>{long}<p>Words <span id="inline">Beta here</span>.</p>
        {long}<p><a name="old"></a>Gamma here.</p>{long}<a id="between"></a><div><p>Delta here.</p></div>
        {long}<table><tr id="row"><td>Epsilon here.</td></tr></table>
        <ul><li id="caf&#233; 1">Zeta here.</li></ul><p class="gone" id="hidden">No.</p><p>Eta here.</p>"#
    );
    let source = r##"<p><a href="1.xhtml#block">one</a> <a href="1.xhtml#inline">two</a>
        <a href="../text/1.xhtml#old">three</a> <a href="1.xhtml#between">four</a>
        <a href="1.xhtml#row">five</a> <a href="1.xhtml#caf%C3%A9%201">six</a>
        <a href="1.xhtml#hidden">seven</a></p>"##;
    let mut reader = Reader::open(&[source, &target]);
    let mut last_page = 0;
    for (label, word) in [
        ("one", "Alpha"),
        ("two", "Beta"),
        ("three", "Gamma"),
        ("four", "Delta"),
        ("five", "Epsilon"),
        ("six", "Zeta"),
        ("seven", "Eta"),
    ] {
        let place = reader.place(0, label);
        assert!(place.is_exact, "{label}");
        assert_eq!(place.chapter_index, 1);
        assert!(place.page_index > 0 && place.page_index >= last_page, "{label}");
        last_page = place.page_index;
        assert!(reader.text_at(place).starts_with(word), "{label}: {}", reader.text_at(place));
        assert_eq!(reader.note(0, label), None);
    }
}

#[test]
fn links_without_an_exact_place_lead_to_the_start() {
    let long = long_text();
    let first = format!(
        r##"{long}<p><a href="#">up</a> <a href="#top">top</a> <a href="0.xhtml">self</a>
        <a href="1.xhtml">next</a> <a href="1.xhtml#nowhere">lost</a></p>"##
    );
    let mut reader = Reader::open(&[&first, "<p>Two</p>"]);
    for (label, chapter_index, is_exact) in [
        ("up", 0, true),
        ("top", 0, true),
        ("self", 0, true),
        ("next", 1, true),
        ("lost", 1, false),
    ] {
        let expected = PlaceDto {
            chapter_index,
            char_offset: 0,
            page_index: 0,
            is_exact,
        };
        assert_eq!(reader.place(0, label), expected, "{label}");
    }
}

#[test]
fn links_that_leave_the_book_are_told_apart() {
    let mut reader = Reader::open(&[r#"<p><a href="https://example.org/a?b#c">web</a>
        <a href="mailto:a@example.org">mail</a> <a href="tel:+100">phone</a>
        <a href="javascript:alert(1)">script</a> <a href="file:///etc/passwd">file</a>
        <a href="../map.png">map</a> <a href="gone.xhtml#x">gone</a> plain</p>"#]);
    for (label, address) in [
        ("web", "https://example.org/a?b#c"),
        ("mail", "mailto:a@example.org"),
        ("phone", "tel:+100"),
    ] {
        let url = address.to_string();
        assert_eq!(reader.tap(0, label), LinkTargetDto::External { url });
    }
    for label in ["script", "file", "map", "gone"] {
        let target = reader.tap(0, label);
        assert!(matches!(target, LinkTargetDto::Missing { .. }), "{label}: {target:?}");
    }
    let viewport = Viewport::default();
    for item in reader.page_items(0, 0) {
        let DisplayItemDto::TextRun {
            char_offset_start,
            char_offset_end,
            link_href,
            ..
        } = item
        else {
            continue;
        };
        for offset in char_offset_start..char_offset_end {
            let target = reader.0.follow_link(BOOK, 0, offset, viewport).unwrap();
            assert_eq!(target.is_some(), link_href.is_some(), "{offset}");
        }
    }
    assert_eq!(reader.0.follow_link(BOOK, 0, 10_000, viewport).unwrap(), None);
    assert!(reader.0.follow_link(BOOK, 9, 0, viewport).is_err());
    assert!(reader.0.follow_link("other", 0, 0, viewport).is_err());
}

#[test]
fn images_are_found_on_their_own_page() {
    let image = |id: &str| format!(r#"<img id="{id}" src="../map.png" width="500" height="700"/>"#);
    let target = format!("<p>Plates</p>{}{}{}<p>After</p>", image("a"), image("b"), image("c"));
    let source = r#"<p><a href="1.xhtml#a">A1</a> <a href="1.xhtml#b">B1</a> <a href="1.xhtml#c">C1</a></p>"#;
    let mut reader = Reader::open(&[source, &target]);
    let pages: Vec<u32> = ["A1", "B1", "C1"]
        .map(|label| reader.place(0, label).page_index)
        .to_vec();
    assert_eq!(pages, [pages[0], pages[0] + 1, pages[0] + 2]);
    for page in pages {
        let items = reader.page_items(1, page);
        assert!(items.iter().any(|item| matches!(item, DisplayItemDto::Image { .. })));
    }
}

#[test]
fn marked_notes_are_shown_even_if_the_page_hides_them() {
    let mut reader = Reader::open(&[r##"<p>Word<a epub:type="noteref" href="#n1">1</a> and
        <a role="doc-noteref" href="#n2">see here</a> and <a href="#n3">the third note</a>.</p>
        <aside epub:type="footnote" id="n1" hidden="hidden"><p>First <i>note</i>.</p><p>More of it.</p></aside>
        <aside role="doc-footnote" id="n2" class="gone">Second note.</aside>
        <ol epub:type="endnotes"><li epub:type="endnote"><p id="n3">Third note.
        <a href="#x" role="doc-backlink">Back</a></p></li></ol>"##]);
    let first = NoteTextDto {
        label: "1".to_string(),
        text: "First note.\nMore of it.".to_string(),
        is_truncated: false,
    };
    assert_eq!(reader.note(0, "1"), Some(first));
    assert_eq!(reader.note_text(0, "see here").unwrap(), "Second note.");
    assert_eq!(reader.note_text(0, "the third note").unwrap(), "Third note.");
    assert_eq!(reader.note(0, "Back"), None);
}

/// The ways that books without marked notes write them. The source has the link `mark`.
#[test]
fn unmarked_notes_are_recognised() {
    for (style, mark, source, notes, text) in [
        (
            "Project Gutenberg",
            "[1]",
            r##"<p>Word<a name="FNanchor_1_1" id="FNanchor_1_1"></a><a href="1.xhtml#Footnote_1_1" class="fnanchor">[1]</a> more.</p>"##,
            r##"<div class="footnotes"><h3>FOOTNOTES:</h3><div class="footnote"><p><a name="Footnote_1_1" id="Footnote_1_1"></a><a href="0.xhtml#FNanchor_1_1"><span class="label">[1]</span></a> The note.</p><p>Its end.</p></div><div class="footnote"><p>Other</p></div></div>"##,
            "The note.\nIts end.",
        ),
        (
            "Pandoc",
            "1",
            r##"<p>Word<a href="1.xhtml#fn1" id="ref1"><sup>1</sup></a> more.</p>"##,
            r##"<ol><li id="fn1"><p>The note. <a href="0.xhtml#ref1">&#8617;&#65038;</a></p></li><li id="fn2"><p>Other</p></li></ol>"##,
            "The note.",
        ),
        (
            "Word processors",
            "1",
            r##"<p>Word<sup><a id="ref1" href="1.xhtml#fn1">1</a></sup> more.</p>"##,
            r##"<h2>Notes</h2><p><sup><a id="fn1" href="0.xhtml#ref1">1</a></sup> The note.</p><p>Other</p>"##,
            "The note.",
        ),
        (
            "No link back",
            "*",
            r##"<p>Word<sup><a href="1.xhtml#fn1">*</a></sup> more.</p>"##,
            r##"<p id="fn1">* The note.</p><p>Other</p>"##,
            "The note.",
        ),
        (
            "Empty anchor before the paragraph",
            "(1)",
            r##"<p>Word <a href="1.xhtml#fn1">(1)</a> more.</p>"##,
            r##"<p>Other</p><a id="fn1"></a> <p>1. The note.</p><p>Other</p>"##,
            "The note.",
        ),
        (
            "Lines of one paragraph",
            "2",
            r##"<p>Word<sup><a href="1.xhtml#fn2">2</a></sup> more.</p>"##,
            r##"<p><a id="fn1">1</a> Other<br/><a id="fn2">2</a> The note<br/>goes on.<br/><a id="fn3">3</a> Other</p>"##,
            "The note\ngoes on.",
        ),
        (
            "Lines of the page",
            "2",
            r##"<p>Word<sup><a href="1.xhtml#fn2">2</a></sup> more.</p>"##,
            r##"<a id="fn1">1</a> Other<br/><a id="fn2">2</a> The note<p>Other</p>"##,
            "The note",
        ),
        (
            "Table",
            "1",
            r##"<p>Word<a id="ref1" href="1.xhtml#fn1">1</a> more.</p>"##,
            r##"<table><tr><td><a id="fn1" href="0.xhtml#ref1">1</a></td><td>The note.</td></tr><tr><td>Other</td></tr></table>"##,
            "The note.",
        ),
        (
            "Hard spaces around a number of its own",
            "1",
            r##"<p>Word<sup><a href="1.xhtml#fn1">1</a></sup> more.</p>"##,
            r##"<p id="fn1">&#160;1&#160;</p><p>The note.</p><p>Other</p>"##,
            "The note.",
        ),
        (
            "Definition list",
            "1",
            r##"<p id="p">Word<a href="1.xhtml#fn1">1</a> more.</p>"##,
            r##"<dl><dt id="fn1"><a href="0.xhtml#p">1</a></dt><dd>The note.</dd><dt>2</dt><dd>Other</dd></dl>"##,
            "The note.",
        ),
        (
            "Note that starts with a number",
            "1",
            r##"<p>Word<a id="ref1" href="1.xhtml#fn1">1</a> more.</p>"##,
            r##"<ol><li id="fn1">1 Kings 3. <a href="0.xhtml#ref1">^</a></li></ol>"##,
            "1 Kings 3.",
        ),
    ] {
        let mut reader = Reader::open(&[source, notes]);
        let note = reader.note(0, mark);
        assert_eq!(note.map(|note| note.text).as_deref(), Some(text), "{style}");
    }
}

#[test]
fn other_links_are_not_shown_as_notes() {
    let body = r##"<p>Word<sup><a id="ref1" href="1.xhtml#fn1">1</a></sup> and more.</p>"##;
    let notes = r##"<p><a id="fn1" href="0.xhtml#ref1">1</a> The note. <a href="0.xhtml#ref1">Back</a></p>"##;
    let mut reader = Reader::open(&[body, notes]);
    // The way back from a note, which looks just like the way there.
    assert_eq!(reader.note(1, "1"), None);
    assert_eq!(reader.note(1, "Back"), None);

    // Contents and cross-references.
    let contents = r##"<p>Chapters: <a id="c1" href="1.xhtml#one">1</a> <a href="1.xhtml#two">2</a>
        <a href="1.xhtml#verse">3</a> <a href="1.xhtml#wrap">4</a> <a href="1.xhtml#verse">verse</a></p>"##;
    let chapter = r##"<h2 id="one"><a href="0.xhtml#c1">1</a></h2><p>Text</p><h2><a id="two" href="0.xhtml#c1">2</a></h2>
        <p id="verse">3 In the beginning.</p><div id="wrap"><h2>4</h2><p>4 <a href="0.xhtml#c1">up</a></p></div>"##;
    let mut reader = Reader::open(&[contents, chapter]);
    for label in ["1", "2", "3", "4", "verse"] {
        assert_eq!(reader.note(0, label), None, "{label}");
    }
}

#[test]
fn very_long_notes_are_cut() {
    let body = format!(
        r##"<p>Word<a epub:type="noteref" href="#n">1</a></p><div id="n">{}</div>"##,
        "<p>Many words.</p>".repeat(50_000)
    );
    let note = Reader::open(&[&body]).note(0, "1").unwrap();
    assert!(note.is_truncated);
    assert!(note.text.chars().count() <= 20_000);
}

#[test]
fn contents_entries_lead_to_the_named_section() {
    let long = long_text();
    let chapter = format!(r#"{long}<h2 id="s2">Section two</h2><p>Text</p>"#);
    let nav = r#"<li><a href="text/0.xhtml">Start</a></li><li><a href="text/0.xhtml#s2">Two</a></li>
        <li><a href="text/9.xhtml">Gone</a></li>"#;
    let mut reader = Reader::open_with_nav(&[&chapter], nav);
    let toc = reader.0.book_toc(BOOK).unwrap();
    let viewport = Viewport::default();
    let mut resolve = |index: usize| reader.0.resolve_toc_entry(BOOK, &toc[index], viewport).unwrap();
    assert_eq!(resolve(0).unwrap().page_index, 0);
    let two = resolve(1).unwrap();
    assert!(two.is_exact && two.page_index > 0);
    if let Some(gone) = toc.iter().position(|entry| entry.title == "Gone") {
        assert_eq!(resolve(gone), None);
    }
    assert!(reader.text_at(two).starts_with("Section"));
}
