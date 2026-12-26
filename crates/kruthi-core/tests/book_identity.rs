//! Books keep their identity, and highlights stay with the right text.

use std::io::{Cursor, Write};
use std::path::PathBuf;

use kruthi_core::{AskBookOptions, BookSummary, CoreLocator, KruthiEngine};
use kruthi_store::{BookRecord, Store};
use zip::write::SimpleFileOptions;

/// A scratch folder that is removed when the test ends.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("kruthi-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_string()
    }

    fn add(&self, name: &str, book: &Book) -> String {
        let path = self.path(name);
        std::fs::write(&path, book.to_epub()).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct Book {
    title: &'static str,
    identifier: Option<&'static str>,
    chapters: Vec<String>,
    image: &'static [u8],
    image_properties: &'static str,
    /// How many chapters are in the reading order, if not all.
    linear_chapters: Option<usize>,
}

impl Book {
    fn new(title: &'static str, identifier: Option<&'static str>, chapters: &[&str]) -> Self {
        Self {
            title,
            identifier,
            chapters: chapters.iter().map(|c| c.to_string()).collect(),
            image: b"image",
            image_properties: "",
            linear_chapters: None,
        }
    }

    fn to_epub(&self) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut add = |name: &str, data: &[u8]| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        };
        add("mimetype", b"application/epub+zip");
        add(
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#,
        );
        let identifier = self
            .identifier
            .map(|id| format!("<dc:identifier>{id}</dc:identifier>"))
            .unwrap_or_default();
        let (mut items, mut spine) = (String::new(), String::new());
        for (i, text) in self.chapters.iter().enumerate() {
            add(
                &format!("{i}.xhtml"),
                format!("<html><body><p>{text}</p></body></html>").as_bytes(),
            );
            items += &format!(
                r#"<item id="c{i}" href="{i}.xhtml" media-type="application/xhtml+xml"/>"#
            );
            if self.linear_chapters.is_none_or(|count| i < count) {
                spine += &format!(r#"<itemref idref="c{i}"/>"#);
            }
        }
        add("picture.png", self.image);
        add(
            "c.opf",
            format!(
                r#"<package version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>{}</dc:title><dc:creator>Author</dc:creator>{identifier}</metadata><manifest>{items}<item id="p" href="picture.png" media-type="image/png" properties="{}"/></manifest><spine>{spine}</spine></package>"#,
                self.title, self.image_properties
            )
            .as_bytes(),
        );
        zip.finish().unwrap().into_inner()
    }
}

const ONE: &str = "It was the best of times and the worst of times, as everyone kept saying.";
const TWO: &str = "Meanwhile the ship had sailed at dawn, and nobody on the quay was sorry.";
const THREE: &str = "In the end the letter arrived, but the house was already empty and cold.";
const FOREWORD: &str = "A foreword to the second edition, in which the editor thanks the readers.";

fn novel() -> Book {
    Book::new("Novel", Some("urn:novel"), &[ONE, TWO, THREE])
}

/// Highlight `text` and return the highlight's ID.
fn highlight(
    engine: &mut KruthiEngine,
    book: &BookSummary,
    chapter: u32,
    body: &str,
    text: &str,
) -> String {
    let start = body.find(text).unwrap() as u32;
    engine
        .create_highlight_from_range(
            &book.book_id,
            chapter,
            start,
            start + text.len() as u32,
            "yellow",
        )
        .unwrap()
        .id
}

/// The chapter and text range where a highlight is shown now.
fn shown_at(engine: &mut KruthiEngine, book_id: &str, id: &str) -> Option<(u32, usize, usize)> {
    let found = engine.resolve_highlight(book_id, id, None).unwrap();
    found.resolved.then(|| {
        (
            found.chapter_index,
            found.start_char.unwrap() as usize,
            found.end_char.unwrap() as usize,
        )
    })
}

#[test]
fn different_books_with_the_same_identifier_stay_apart() {
    let folder = Folder::new("shared-id");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let emma = engine
        .open_book(&folder.add("emma.epub", &Book::new("Emma", Some("id-1"), &[ONE])))
        .unwrap();
    highlight(&mut engine, &emma, 0, ONE, "best of times");
    let dracula = engine
        .open_book(&folder.add("dracula.epub", &Book::new("Dracula", Some("id-1"), &[TWO])))
        .unwrap();

    assert_ne!(emma.book_id, dracula.book_id);
    assert_eq!(engine.list_library().unwrap().len(), 2);
    assert_eq!(engine.list_highlights(&emma.book_id).unwrap().len(), 1);
    assert!(engine.list_highlights(&dracula.book_id).unwrap().is_empty());
}

#[test]
fn picture_books_with_identical_pages_stay_apart() {
    let folder = Folder::new("pictures");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let page = r#"<img src="picture.png"/>"#;
    let mut first = Book::new("Volume 1", None, &[page]);
    let mut second = Book::new("Volume 2", None, &[page]);
    (first.image, second.image) = (b"one", b"two");
    let first = engine.open_book(&folder.add("1.epub", &first)).unwrap();
    let second = engine.open_book(&folder.add("2.epub", &second)).unwrap();
    assert_ne!(first.book_id, second.book_id);
}

#[test]
fn moved_and_relabelled_file_is_the_same_book() {
    let folder = Folder::new("moved");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let mut book = Book::new("Untidy title", None, &[ONE, TWO]);
    let before = engine.open_book(&folder.add("old.epub", &book)).unwrap();
    let id = highlight(&mut engine, &before, 1, TWO, "sailed at dawn");

    book.title = "Tidy Title";
    book.identifier = Some("urn:added-by-a-library-tool");
    let new_path = folder.add("new.epub", &book);
    let after = engine.open_book(&new_path).unwrap();

    assert_eq!(after.book_id, before.book_id);
    assert!(!after.edition_changed && !after.restored);
    assert_eq!(after.metadata.title, "Tidy Title");
    let library = engine.list_library().unwrap();
    assert_eq!(library.len(), 1);
    assert_eq!(library[0].file_path.as_deref(), Some(new_path.as_str()));
    assert!(shown_at(&mut engine, &after.book_id, &id).is_some());

    // The same file gives the same ID in an unrelated library.
    let mut other_device = KruthiEngine::open_in_memory().unwrap();
    assert_eq!(
        other_device.open_book(&new_path).unwrap().book_id,
        before.book_id
    );
}

#[test]
fn deleted_book_comes_back_with_its_highlights() {
    let folder = Folder::new("deleted");
    let path = folder.add("novel.epub", &novel());
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let book = engine.open_book(&path).unwrap();
    engine.index_book(&book.book_id).unwrap();
    let id = highlight(&mut engine, &book, 1, TWO, "sailed at dawn");
    engine
        .set_reading_progress(&book.book_id, CoreLocator::new(2, 5), 0.8)
        .unwrap();

    for _ in 0..2 {
        assert!(engine.delete_book(&book.book_id).unwrap());
        assert!(engine.list_library().unwrap().is_empty());
        assert!(engine.search_library("quay", 5).unwrap().is_empty());

        let again = engine.open_book(&path).unwrap();
        assert!(again.restored);
        assert_eq!(again.book_id, book.book_id);
        assert_eq!(engine.list_highlights(&book.book_id).unwrap()[0].id, id);
        let progress = engine.get_reading_progress(&book.book_id).unwrap().unwrap();
        assert_eq!(progress.locator.chapter_index, 2);
        assert!(!again.indexed);
        engine.index_book(&book.book_id).unwrap();
        assert_eq!(engine.search_library("quay", 5).unwrap().len(), 1);
    }
    assert!(!engine.open_book(&path).unwrap().restored);
}

#[test]
fn highlights_and_position_follow_the_text_into_a_new_edition() {
    let folder = Folder::new("edition");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    engine.index_book(&old.book_id).unwrap();
    let ids = [
        highlight(&mut engine, &old, 0, ONE, "worst of times"),
        highlight(&mut engine, &old, 1, TWO, "the"),
        highlight(&mut engine, &old, 2, THREE, "letter arrived"),
    ];
    let position = THREE.find("the house").unwrap() as u32;
    engine
        .set_reading_progress(&old.book_id, CoreLocator::new(2, position), 0.9)
        .unwrap();

    let mut second = novel();
    second.chapters.insert(0, FOREWORD.to_string());
    second.chapters[3] = format!("New opening. {THREE}");
    let new = engine.open_book(&folder.add("2.epub", &second)).unwrap();

    assert_eq!(new.book_id, old.book_id);
    assert!(new.edition_changed);
    for (id, (chapter, text)) in
        ids.iter()
            .zip([(1, "worst of times"), (2, "the"), (3, "letter arrived")])
    {
        let (found, start, end) = shown_at(&mut engine, &new.book_id, id).unwrap();
        assert_eq!(found, chapter, "{text}");
        assert_eq!(&second.chapters[chapter as usize][start..end], text);
    }
    let progress = engine.get_reading_progress(&new.book_id).unwrap().unwrap();
    assert_eq!(progress.locator.chapter_index, 3);
    assert_eq!(
        progress.locator.char_offset,
        position + "New opening. ".len() as u32
    );

    // The old index described the old chapters.
    assert!(engine
        .search_book(&new.book_id, "quay", None, 5)
        .unwrap()
        .is_empty());
    engine.index_book(&new.book_id).unwrap();
    assert_eq!(
        engine.search_book(&new.book_id, "quay", None, 5).unwrap()[0].chapter_index,
        2
    );
    assert!(
        !engine
            .open_book(&folder.path("2.epub"))
            .unwrap()
            .edition_changed
    );
}

#[test]
fn removed_passage_is_reported_missing_rather_than_misplaced() {
    let folder = Folder::new("removed");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    let id = highlight(&mut engine, &old, 1, TWO, "the ship");

    // The words appear elsewhere, but in unrelated sentences.
    let mut second = novel();
    second.chapters[1] = "Rain fell for a week.".into();
    second.chapters[0] = "He sold the ship to a stranger.".into();
    let new = engine.open_book(&folder.add("2.epub", &second)).unwrap();
    assert_eq!(new.book_id, old.book_id);
    assert_eq!(shown_at(&mut engine, &new.book_id, &id), None);
}

#[test]
fn libraries_from_before_fingerprints_keep_their_books() {
    let folder = Folder::new("legacy");
    let with_id = folder.add("novel.epub", &novel());
    let without_id = folder.add("plain.epub", &Book::new("Plain", None, &[TWO]));
    let legacy_path_id = format!(
        "file:{}",
        std::fs::canonicalize(&without_id).unwrap().display()
    );
    let db = folder.path("library.sqlite");
    {
        let mut store = Store::open(&db).unwrap();
        for (id, title, identifier, chapters) in [
            ("urn:novel", "Novel", Some("urn:novel"), 3),
            (legacy_path_id.as_str(), "Plain", None, 1),
        ] {
            let mut record = BookRecord::new(id, title, 1);
            record.authors = vec!["Author".into()];
            record.identifier = identifier.map(str::to_string);
            record.chapter_count = chapters;
            record.word_count = 10;
            store.upsert_book(&record).unwrap();
        }
    }
    let mut engine = KruthiEngine::open(&db).unwrap();
    for (path, id) in [
        (&with_id, "urn:novel"),
        (&without_id, legacy_path_id.as_str()),
    ] {
        let book = engine.open_book(path).unwrap();
        assert_eq!(book.book_id, id);
        assert!(!book.edition_changed);
    }
    // Now that they have fingerprints, moving the file is safe too.
    let moved = folder.path("moved.epub");
    std::fs::rename(&without_id, &moved).unwrap();
    assert_eq!(engine.open_book(&moved).unwrap().book_id, legacy_path_id);
    assert_eq!(engine.list_library().unwrap().len(), 2);
}

#[test]
fn a_new_cover_does_not_make_a_new_edition() {
    let folder = Folder::new("cover");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let mut book = novel();
    book.image_properties = "cover-image";
    engine.open_book(&folder.add("1.epub", &book)).unwrap();
    book.image = b"a nicer cover";
    let again = engine.open_book(&folder.add("2.epub", &book)).unwrap();
    assert!(!again.edition_changed);
    assert_eq!(engine.list_library().unwrap().len(), 1);
}

/// Send everything one device knows to another.
fn sync(from: &mut KruthiEngine, to: &mut KruthiEngine) {
    let ops = from.export_sync_ops(None).unwrap();
    to.merge_sync_ops(&ops).unwrap();
}

/// The text at the saved reading position.
fn text_at_position(engine: &KruthiEngine, book_id: &str, book: &Book) -> String {
    let locator = engine
        .get_reading_progress(book_id)
        .unwrap()
        .unwrap()
        .locator;
    let chapter = &book.chapters[locator.chapter_index as usize];
    chapter
        .chars()
        .skip(locator.char_offset as usize)
        .take(12)
        .collect()
}

fn with_foreword() -> Book {
    let mut book = novel();
    book.chapters.insert(0, FOREWORD.to_string());
    book
}

#[test]
fn book_whose_deletion_arrived_alone_can_still_be_opened() {
    let folder = Folder::new("tombstone");
    let path = folder.add("novel.epub", &novel());
    let mut a = KruthiEngine::open_in_memory().unwrap();
    let mut b = KruthiEngine::open_in_memory().unwrap();
    let id = a.open_book(&path).unwrap().book_id;
    a.delete_book(&id).unwrap();
    let mut ops = a.export_sync_ops(None).unwrap();
    ops.retain(|op| op.op_kind == kruthi_store::OpKind::Delete);
    b.merge_sync_ops(&ops).unwrap();

    assert!(b.open_book(&path).unwrap().restored);
    assert_eq!(b.list_library().unwrap().len(), 1);
}

#[test]
fn devices_with_different_editions_do_not_disturb_each_other() {
    let folder = Folder::new("two-devices");
    let (old, new) = (novel(), with_foreword());
    let (old_path, new_path) = (folder.add("1.epub", &old), folder.add("2.epub", &new));
    let mut a = KruthiEngine::open_in_memory().unwrap();
    let mut b = KruthiEngine::open_in_memory().unwrap();
    let id = a.open_book(&old_path).unwrap().book_id;
    a.index_book(&id).unwrap();
    b.open_book(&old_path).unwrap();
    b.index_book(&id).unwrap();
    let position = CoreLocator::new(1, TWO.find("nobody").unwrap() as u32);
    a.set_reading_progress(&id, position, 0.5).unwrap();

    a.open_book(&new_path).unwrap();
    a.index_book(&id).unwrap();
    assert_eq!(text_at_position(&a, &id, &new), "nobody on th");
    sync(&mut a, &mut b);

    // The same old file is no change on this device, and the position, which belongs
    // to the new edition, is not reinterpreted.
    let still_old = b.open_book(&old_path).unwrap();
    assert!(!still_old.edition_changed && still_old.indexed);
    assert_eq!(text_at_position(&b, &id, &new), "nobody on th");
    sync(&mut b, &mut a);
    let still_new = a.open_book(&new_path).unwrap();
    assert!(!still_new.edition_changed && still_new.indexed);

    // The new file replaces the old index even though its fingerprint was synced.
    sync(&mut a, &mut b);
    let updated = b.open_book(&new_path).unwrap();
    assert!(updated.edition_changed && !updated.indexed);
    assert_eq!(text_at_position(&b, &id, &new), "nobody on th");
}

#[test]
fn short_highlights_are_not_moved_to_lookalikes() {
    let folder = Folder::new("lookalikes");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let ending = "After a long silence he finally said yes.";
    let old = Book::new("N", Some("n"), &[ONE, ending, "Intermission", THREE]);
    let old = engine.open_book(&folder.add("1.epub", &old)).unwrap();
    let yes = highlight(&mut engine, &old, 1, ending, "yes");
    let whole = highlight(&mut engine, &old, 2, "Intermission", "Intermission");
    let the = highlight(&mut engine, &old, 3, THREE, "the");

    let new = [
        "Nobody ever answered yes.",
        "Intermission is over, and the band plays.",
        "Rain fell on the roof for a week.",
        "It stopped when the wind turned.",
    ];
    let new = engine
        .open_book(&folder.add("2.epub", &Book::new("N", Some("n"), &new)))
        .unwrap();
    assert!(new.edition_changed);
    for id in [yes, whole, the] {
        assert_eq!(shown_at(&mut engine, &new.book_id, &id), None);
    }
}

#[test]
fn reworded_highlight_is_found_once_the_shift_is_known() {
    let folder = Folder::new("reworded");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    let quote = "the letter arrived, but the house was already empty";
    let reworded = highlight(&mut engine, &old, 2, THREE, quote);
    let verbatim = highlight(&mut engine, &old, 1, TWO, "sailed at dawn");
    let mut new = with_foreword();
    new.chapters[3] = THREE.replace("already empty", "already emptied");
    let new = engine.open_book(&folder.add("2.epub", &new)).unwrap();

    assert_eq!(shown_at(&mut engine, &new.book_id, &reworded), None);
    assert_eq!(shown_at(&mut engine, &new.book_id, &verbatim).unwrap().0, 2);
    assert_eq!(shown_at(&mut engine, &new.book_id, &reworded).unwrap().0, 3);
}

#[test]
fn ai_context_leaves_out_highlights_that_moved_past_the_reader() {
    let folder = Folder::new("spoilers");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    highlight(&mut engine, &old, 2, THREE, "the letter arrived");
    let new = engine
        .open_book(&folder.add("2.epub", &with_foreword()))
        .unwrap();
    let mut included = |chapter, offset| {
        engine
            .set_reading_progress(&new.book_id, CoreLocator::new(chapter, offset), 0.5)
            .unwrap();
        engine
            .build_spoiler_free_context(&new.book_id, &AskBookOptions::default())
            .unwrap()
            .included_highlights
    };
    assert_eq!(included(2, 70), 0);
    assert_eq!(included(3, 70), 1);
}

#[test]
fn position_is_kept_anywhere_in_a_long_chapter() {
    let folder = Folder::new("long");
    let words: Vec<String> = (0..2000).map(|i| format!("word{i}")).collect();
    let long = words.join(" ");
    // The first search chunk ends after 750 words, and this space is in neither chunk.
    let gap = long.find(" word750 ").unwrap();
    for offset in [0, gap - 3, gap, gap + 1, long.len() - 4, long.len()] {
        let mut engine = KruthiEngine::open_in_memory().unwrap();
        let old = Book::new("Long", Some("long"), &[&long]);
        let old = engine.open_book(&folder.add("1.epub", &old)).unwrap();
        engine.index_book(&old.book_id).unwrap();
        engine
            .set_reading_progress(&old.book_id, CoreLocator::new(0, offset as u32), 0.5)
            .unwrap();
        let new = Book::new("Long", Some("long"), &[FOREWORD, &long]);
        engine.open_book(&folder.add("2.epub", &new)).unwrap();
        let locator = engine
            .get_reading_progress(&old.book_id)
            .unwrap()
            .unwrap()
            .locator;
        assert_eq!(
            (locator.chapter_index, locator.char_offset),
            (1, offset as u32)
        );
    }
}

#[test]
fn untitled_books_from_earlier_versions_are_recognised() {
    let folder = Folder::new("untitled");
    let db = folder.path("library.sqlite");
    let path = folder.add(
        "untitled.epub",
        &Book::new("", Some("urn:untitled"), &[ONE]),
    );
    let mut record = BookRecord::new("urn:untitled", "urn:untitled", 1);
    record.authors = vec!["Author".into()];
    record.identifier = Some("urn:untitled".into());
    Store::open(&db).unwrap().upsert_book(&record).unwrap();
    let mut engine = KruthiEngine::open(&db).unwrap();
    assert_eq!(engine.open_book(&path).unwrap().book_id, "urn:untitled");
}

#[test]
fn dropping_a_page_from_the_reading_order_changes_the_edition() {
    let folder = Folder::new("spine");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let mut book = Book::new("Novel", Some("urn:novel"), &[ONE, TWO]);
    engine.open_book(&folder.add("1.epub", &book)).unwrap();
    book.linear_chapters = Some(1);
    assert!(
        engine
            .open_book(&folder.add("2.epub", &book))
            .unwrap()
            .edition_changed
    );
}

#[test]
fn position_follows_the_text_without_an_index() {
    let folder = Folder::new("edition-plain");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    let position = THREE.find("the house").unwrap() as u32;
    engine.set_reading_progress(&old.book_id, CoreLocator::new(2, position), 0.9).unwrap();
    engine.close_book(&old.book_id);
    // The book is closed, so its words cannot be read again.
    engine.set_reading_progress(&old.book_id, CoreLocator::new(2, position), 1.0).unwrap();

    let mut second = novel();
    second.chapters.insert(0, FOREWORD.to_string());
    second.chapters[3] = format!("New opening. {THREE}");
    let new = engine.open_book(&folder.add("2.epub", &second)).unwrap();
    assert_eq!(new.book_id, old.book_id);
    let place = engine.get_reading_progress(&new.book_id).unwrap().unwrap().locator;
    assert_eq!((place.chapter_index, place.char_offset), (3, position + "New opening. ".len() as u32));
}

#[test]
fn marks_on_common_words_do_not_move_to_other_ones() {
    let folder = Folder::new("refrain");
    let refrain = "Glory be to the sea, and to the wind upon it, for ever and ever";
    let verse = |n: &str, line: &str| format!("{n} {line} is where we begin to sing. {refrain}. So ends {line}.");
    let verses = [verse("One", "the harbour"), verse("Two", "the island"), verse("Six", "the return")];
    let text = verses.join(" ");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let old = engine.open_book(&folder.add("1.epub", &Book::new("Hymns", Some("hymns"), &[&text]))).unwrap();
    let second = text.find(&verses[1]).unwrap() + verses[1].find(refrain).unwrap();
    let the = text.find("the island is").unwrap();
    let mut ids = Vec::new();
    for (start, len) in [(second, refrain.len()), (the, 3)] {
        let (start, end) = (start as u32, (start + len) as u32);
        ids.push(engine.create_highlight_from_range(&old.book_id, 0, start, end, "yellow").unwrap().id);
    }

    // A verse in front that is exactly as long puts another refrain where the marked one was.
    let new_text = format!("{} {text}", verse("No", "the lantern"));
    assert_eq!(new_text.match_indices(refrain).nth(1).unwrap().0, second);
    let new = engine.open_book(&folder.add("2.epub", &Book::new("Hymns", Some("hymns"), &[&new_text]))).unwrap();
    assert!(new.edition_changed);
    let shift = new_text.len() - text.len();
    let all = engine.resolve_highlights(&new.book_id).unwrap();
    for (id, start) in ids.iter().zip([second, the]) {
        let one = engine.resolve_highlight(&new.book_id, id, None).unwrap();
        assert_eq!(one.start_char, Some((start + shift) as u32));
        let same = all.iter().find(|h| h.highlight_id == *id).unwrap();
        assert_eq!((same.start_char, same.end_char), (one.start_char, one.end_char));
    }
}

#[test]
fn text_of_a_chapter_is_read_once() {
    let folder = Folder::new("text-once");
    let mut engine = KruthiEngine::open_in_memory().unwrap();
    let book = engine.open_book(&folder.add("1.epub", &novel())).unwrap();
    let first = engine.chapter_text(&book.book_id, 1).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &engine.chapter_text(&book.book_id, 1).unwrap()));
    assert_ne!(first, engine.chapter_text(&book.book_id, 0).unwrap());
}
