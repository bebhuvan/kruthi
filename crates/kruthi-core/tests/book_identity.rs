//! Books keep their identity, and highlights stay with the right text.

use std::io::{Cursor, Write};
use std::path::PathBuf;

use kruthi_core::{BookSummary, CoreLocator, KruthiEngine};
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
}

impl Book {
    fn new(title: &'static str, identifier: Option<&'static str>, chapters: &[&str]) -> Self {
        Self {
            title,
            identifier,
            chapters: chapters.iter().map(|c| c.to_string()).collect(),
            image: b"image",
            image_properties: "",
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
            spine += &format!(r#"<itemref idref="c{i}"/>"#);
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
        assert_eq!(engine.list_library().unwrap()[0].word_count, 0);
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
