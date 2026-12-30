//! Faults that the review of December 2026 found.

use std::io::{Cursor, Write};

use super::*;
use crate::app::phone::{Insets, Touch};
use crate::covers;

/// A book with these chapters and pictures.
fn epub(title: &str, chapters: &[&str], pictures: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut put = |name: &str, data: &[u8]| {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    };
    put("mimetype", b"application/epub+zip");
    put("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="c.opf"/></rootfiles></container>"#);
    let (mut items, mut spine, mut contents) = (String::new(), String::new(), String::new());
    for (i, body) in chapters.iter().enumerate() {
        put(&format!("{i}.xhtml"), format!("<html><body>{body}</body></html>").as_bytes());
        items += &format!(r#"<item id="c{i}" href="{i}.xhtml" media-type="application/xhtml+xml"/>"#);
        spine += &format!(r#"<itemref idref="c{i}"/>"#);
        contents += &format!(r#"<li><a href="{i}.xhtml">Part {i}</a></li>"#);
    }
    for (name, data) in pictures {
        put(name, data);
        items += &format!(r#"<item id="{name}" href="{name}" media-type="image/png"/>"#);
    }
    put("nav.xhtml", format!(r#"<html xmlns:epub="http://www.idpf.org/2007/ops"><body><nav epub:type="toc"><ol>{contents}</ol></nav></body></html>"#).as_bytes());
    items += r#"<item id="nav" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/>"#;
    put("c.opf", format!(r#"<package version="3.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>{title}</dc:title><dc:creator>A</dc:creator><dc:identifier>urn:test:{title}</dc:identifier></metadata><manifest>{items}</manifest><spine>{spine}</spine></package>"#).as_bytes());
    zip.finish().unwrap().into_inner()
}

fn picture(w: u32, h: u32) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    image::GrayImage::new(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// The first bytes of a PNG that says it is this large, and nothing else.
fn claimed(w: u32, h: u32) -> Vec<u8> {
    let mut png = picture(1, 1);
    png[16..20].copy_from_slice(&w.to_be_bytes());
    png[20..24].copy_from_slice(&h.to_be_bytes());
    // Its checksum, over the kind of the part and what is in it.
    let mut sum = !0_u32;
    for byte in &png[12..29] {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            sum = if sum & 1 == 1 { (sum >> 1) ^ 0xEDB8_8320 } else { sum >> 1 };
        }
    }
    png[29..33].copy_from_slice(&(!sum).to_be_bytes());
    png
}

#[test]
fn pictures_that_would_fill_the_memory_are_refused() {
    let gif = b"GIF89a\xFF\xFF\xFF\xFF\x80\0\0\0\0\0\xFF\xFF\xFF,\0\0\0\0\xFF\xFF\xFF\xFF\0\x02\x01\0\0;";
    assert!(covers::decode(gif).is_none());
    assert!(covers::decode(&claimed(20_000, 20_000)).is_none());
    assert!(covers::decode(&claimed(1, 1)).is_some(), "the test makes good files");
}

#[test]
fn a_long_thin_picture_is_prepared_quickly() {
    let strip = covers::decode(&picture(200_000, 60)).unwrap();
    let start = std::time::Instant::now();
    assert!(covers::ready(&strip, 600, 1).is_some());
    assert!(start.elapsed().as_secs() < 5);
}

fn words(count: usize, name: &str) -> String {
    (0..count).map(|i| format!("{name}{i} ")).collect()
}

#[test]
fn a_new_edition_opens_at_the_same_words() {
    let home = Home::new("edition");
    let old: Vec<String> = (0..3).map(|c| format!("<p>{}</p>", words(3000, &format!("old{c}x")))).collect();
    let chapters: Vec<&str> = old.iter().map(String::as_str).collect();
    let file = home.write("one.epub", &epub("Same", &chapters, &[]));
    let mut app = read(&home, &file);
    app.go_to((1, 9000), false);
    draw(&mut app);
    let word_here = |app: &App| {
        let reader = app.reader.as_ref().unwrap();
        let text = app.engine.chapter_text(&reader.book_id, reader.place.chapter).unwrap();
        text.chars().skip(reader.place.offset as usize).take(20).collect::<String>()
    };
    let here = word_here(&app);

    // The new one has more text before it. It is added while the old one is being read.
    let longer = format!("<p>{}</p>{}", words(500, "new"), old[1]);
    let new = home.write("two.epub", &epub("Same", &[&old[0], &longer, &old[2]], &[]));
    add(&mut app, &new);
    assert_eq!(app.lib.books.len(), 1);
    let id = app.lib.books[0].id.clone();
    app.open_reader(&id, false);
    assert!(app.engine.chapter_text(&id, 1).unwrap().starts_with("new0 "), "the old text stayed");
    assert_eq!(word_here(&app), here);
}

#[test]
fn a_damaged_copy_is_repaired_by_adding_the_book_again() {
    let home = Home::new("repair");
    let file = home.long_book();
    let mut app = read(&home, &file);
    app.do_action(Action::Close, None);
    let copy = app.lib.books[0].file.clone();
    std::fs::write(&copy, b"nothing").unwrap();
    add(&mut app, &file);
    assert_eq!(std::fs::read(copy).unwrap(), std::fs::read(file).unwrap());
}

#[test]
fn a_library_that_was_moved_still_opens() {
    let home = Home::new("moved");
    let mut app = read(&home, &home.long_book());
    while app.wait_for_work() {}
    drop(app);
    std::fs::rename(home.0.join("library"), home.0.join("elsewhere")).unwrap();
    let app = App::new(Folders::new(home.0.join("elsewhere")).unwrap(), Arc::new(|| {})).unwrap();
    assert!(app.lib.books[0].file.starts_with(home.0.join("elsewhere")));
    assert!(app.lib.books[0].file.exists());
}

#[test]
fn pages_of_pictures_keep_their_place() {
    let home = Home::new("pictures");
    let all: String = (0..6).map(|i| format!(r#"<p><img src="p{}.png"/></p>"#, i % 2)).collect();
    let chapters = ["<p>First words.</p>", &format!("{all}<p>{}</p>", words(400, "w")), &all];
    let pictures = [("p0.png", picture(600, 900)), ("p1.png", picture(610, 900))];
    let mut app = read(&home, &home.write("p.epub", &epub("Pictures", &chapters, &pictures)));
    let resized = |app: &mut App, was: Option<(u32, u32)>| {
        draw_at(app, 1000, 906);
        assert_eq!(app.reading_at(), was, "another height");
        draw_at(app, 1000, 900);
        assert_eq!(app.reading_at(), was, "and back");
    };
    draw_at(&mut app, 1000, 900);
    let mut seen = Vec::new();
    loop {
        let at = app.reading_at();
        if at.is_some() {
            resized(&mut app, at);
        }
        seen.push(at);
        app.do_action(Action::TurnOn, None);
        if app.reading_at() == at {
            break;
        }
    }
    assert!(seen.len() > 12, "{seen:?}");

    // An entry of the contents leads to the picture that its chapter begins with.
    app.go_to_entry(1);
    draw_at(&mut app, 1000, 900);
    assert_eq!(app.reading_at(), Some((1, 0)));
    app.do_action(Action::TurnOn, None);
    app.do_action(Action::TurnOn, None);
    let at = app.reading_at();
    app.finish();
    drop(app);
    let mut app = home.open();
    draw_at(&mut app, 1000, 900);
    let id = app.lib.books[0].id.clone();
    app.open_reader(&id, false);
    assert_eq!(app.reading_at(), at);
}

#[test]
fn one_unknown_setting_leaves_the_others() {
    let home = Home::new("settings-unknown");
    let settings = Settings { size: Size::ALL[6], paper: Paper::Night, ..Settings::default() };
    let mut saved = serde_json::to_value(settings).unwrap();
    saved["face"] = "Papyrus".into();
    let file = home.write("settings.json", saved.to_string().as_bytes());
    assert_eq!(Settings::load(&file), settings);
}

#[test]
fn the_clock_is_looked_at_later_and_not_at_once() {
    let home = Home::new("clock");
    let mut app = home.open();
    app.settings.night = Night::Evenings;
    app.minute = || 13 * 60 + 59;
    draw(&mut app);
    std::thread::sleep(std::time::Duration::from_millis(20));
    app.tick();
    let next = app.wake_at().unwrap();
    assert!(next > std::time::Instant::now() + std::time::Duration::from_secs(59));
}

fn on_a_phone(home: &Home) -> App {
    let mut app = home.open();
    app.set_insets(Insets { top: 24.0, bottom: 24.0, keyboard: 0.0 });
    draw_at(&mut app, 411, 914);
    app.receive(vec![home.long_book()]);
    while app.is_importing() {
        assert!(app.wait_for_work());
    }
    draw_at(&mut app, 411, 914);
    app
}

#[test]
fn reading_aloud_stops_while_the_buttons_are_shown() {
    let home = Home::new("phone-stop");
    let mut app = on_a_phone(&home);
    app.go_to((1, 0), false);
    // The line for the place in the book needs the pages to be counted.
    while app.counts.is_empty() {
        std::thread::sleep(std::time::Duration::from_millis(50));
        draw_at(&mut app, 411, 914);
        app.tick();
    }
    let tap = |app: &mut App, action: &Action| {
        app.phone.has_buttons = true;
        draw_at(app, 411, 914);
        let (x, y) = find(app, action);
        app.touch(Touch::Down, x, y, 0.0);
        app.touch(Touch::Up, x, y, 0.05);
        draw_at(app, 411, 914);
    };
    app.do_action(Action::ReadAloud, None);
    let place = app.reading_at();
    tap(&mut app, &Action::Choose(Choice::Pace(crate::settings::Pace::Fast)));
    assert_eq!((app.settings.pace, app.reading_at()), (crate::settings::Pace::Fast, place));
    tap(&mut app, &Action::ReadAloud);
    assert_eq!((app.is_reading_aloud(), app.reading_at()), (false, place));
}

#[test]
fn lines_that_are_pasted_on_a_phone_stay_apart() {
    let home = Home::new("phone-paste");
    let mut app = on_a_phone(&home);
    app.go(Screen::All);
    app.field = Some(FieldId::Find);
    app.set_typed("first line\nsecond", 17);
    assert_eq!(app.field_text(FieldId::Find), "first line second");
}

/// A book made of the bodies of its chapters, with one picture of 300 by 450.
fn book_of(identifier: &str, chapters: &[&str]) -> Vec<u8> {
    book_in_order(identifier, chapters, &(0..chapters.len()).collect::<Vec<_>>())
}

/// Like [`book_of`], with the numbers of the chapters in the order they are read.
fn book_in_order(identifier: &str, chapters: &[&str], order: &[usize]) -> Vec<u8> {
    use zip::write::SimpleFileOptions;
    let items: String = (0..chapters.len())
        .map(|i| format!("<item id='c{i}' href='c{i}.xhtml' media-type='application/xhtml+xml'/>"))
        .collect();
    let spine: String = order.iter().map(|i| format!("<itemref idref='c{i}'/>")).collect();
    let links: String =
        (0..chapters.len()).map(|i| format!("<li><a href='c{i}.xhtml'>Chapter {i}</a></li>")).collect();
    let opf = format!(
        "<package xmlns='http://www.idpf.org/2007/opf' version='3.0' unique-identifier='id'>\
         <metadata xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:identifier id='id'>{identifier}</dc:identifier>\
         <dc:title>{identifier}</dc:title><dc:language>en</dc:language></metadata><manifest>{items}\
         <item id='nav' href='nav.xhtml' properties='nav' media-type='application/xhtml+xml'/>\
         <item id='p' href='p.png' media-type='image/png'/></manifest><spine>{spine}</spine></package>"
    );
    let page = |body: &str| format!("<html xmlns='http://www.w3.org/1999/xhtml'><body>{body}</body></html>").into_bytes();
    let mut picture = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(300, 450, image::Rgb([200, 0, 0])).write_to(&mut picture, image::ImageFormat::Png).unwrap();
    let container = "<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container' version='1.0'><rootfiles>\
         <rootfile full-path='book.opf' media-type='application/oebps-package+xml'/></rootfiles></container>";
    let mut files = vec![
        ("mimetype".to_string(), b"application/epub+zip".to_vec()),
        ("META-INF/container.xml".into(), container.into()),
        ("book.opf".into(), opf.into_bytes()),
        ("p.png".into(), picture.into_inner()),
        ("nav.xhtml".into(), page(&format!("<nav epub:type='toc' xmlns:epub='http://www.idpf.org/2007/ops'><ol>{links}</ol></nav>"))),
    ];
    files.extend(chapters.iter().enumerate().map(|(i, body)| (format!("c{i}.xhtml"), page(body))));
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in files {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(&data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Words that are all different.
fn numbered(name: &str, count: usize) -> String {
    let words: Vec<String> = (0..count).map(|i| format!("{name}{i}")).collect();
    words.chunks(50).map(|part| format!("<p>{}</p>", part.join(" "))).collect()
}

const PICTURE: &str = "<div><img src='p.png' alt=''/></div>";

/// What the page on screen begins with.
fn first_words(app: &mut App) -> String {
    let leaf = app.reader.as_ref().unwrap().at;
    app.leaf_text(leaf).split_whitespace().take(5).collect::<Vec<_>>().join(" ")
}

#[test]
fn a_place_on_a_picture_page_is_kept() {
    let home = Home::new("picture-place");
    let chapters = [numbered("a", 300), PICTURE.repeat(10), format!("{PICTURE}{}", numbered("b", 400))];
    let file = home.write("pictures.epub", &book_of("pictures", &chapters.each_ref().map(String::as_str)));
    let mut app = read(&home, &file);
    let id = app.lib.books[0].id.clone();
    let small = |app: &mut App, width| draw_at(app, width, 700);
    small(&mut app, 700);
    app.go_to((1, 0), false);
    small(&mut app, 700);
    app.turn(-1);
    let mut last = None;
    while last != Some(app.reader.as_ref().unwrap().at) {
        let at = app.reader.as_ref().unwrap().at;
        last = Some(at);
        // A little wider, and back again.
        small(&mut app, 709);
        small(&mut app, 700);
        assert_eq!(app.reader.as_ref().unwrap().at, at);
        app.toggle_bookmark();
        assert_eq!(app.engine.list_bookmarks(&id).unwrap().len(), 1, "{at:?}");
        assert!(app.is_page_marked(), "{at:?}");
        app.toggle_bookmark();
        assert!(app.engine.list_bookmarks(&id).unwrap().is_empty(), "{at:?}");
        app.turn(1);
        small(&mut app, 700);
    }

    // Contents lead to the picture that opens a chapter, not to the words after it.
    app.go_to_entry(2);
    let opening = app.reader.as_ref().unwrap().at;
    assert_eq!(opening, crate::reader::Leaf::Page { chapter: 2, page: 0 });

    // After a restart as well, and with a bookmark.
    app.go_to_entry(1);
    app.turn(1);
    app.turn(1);
    app.toggle_bookmark();
    let at = app.reader.as_ref().unwrap().at;
    app.close_reader();
    app.open_reader(&id, false);
    assert_eq!(app.reader.as_ref().unwrap().at, at);
    app.go_to((0, 0), false);
    app.go_to_bookmark(0);
    assert_eq!(app.reader.as_ref().unwrap().at, at);
}

#[test]
fn a_place_is_found_in_a_new_edition_after_a_restart() {
    let home = Home::new("editions");
    let chapter = numbered("word", 3000);
    let first = home.write("1.epub", &book_of("novel", &[&chapter]));
    let second = home.write("2.epub", &book_of("novel", &[&numbered("preface", 700), &format!("<p>New.</p>{chapter}")]));
    for is_restarted in [false, true] {
        let _ = std::fs::remove_dir_all(home.0.join("library"));
        let mut app = read(&home, &first);
        let id = app.lib.books[0].id.clone();
        for _ in 0..3 {
            app.turn(1);
        }
        let words = first_words(&mut app);
        assert!(words.starts_with("word"));
        app.close_reader();
        if is_restarted {
            drop(app);
            app = home.open();
            draw(&mut app);
        }
        add(&mut app, &second);
        assert_eq!(app.lib.books.len(), 1);
        app.open_reader(&id, false);
        assert_eq!(app.reader.as_ref().unwrap().place.chapter, 1, "restarted: {is_restarted}");
        let leaf = app.reader.as_ref().unwrap().at;
        assert!(app.leaf_text(leaf).contains(&words), "restarted: {is_restarted}");
    }
}

#[test]
fn a_new_edition_of_the_book_on_screen_takes_its_place() {
    let home = Home::new("edition-open");
    let chapter = numbered("word", 3000);
    let mut app = read(&home, &home.write("1.epub", &book_of("novel", &[&chapter])));
    app.turn(1);
    app.turn(1);
    let words = first_words(&mut app);
    let second = home.write("2.epub", &book_of("novel", &[&numbered("preface", 700), &chapter]));
    app.add(vec![second]);
    while app.import.running > 0 {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.screen(), &Screen::Reading);
    let leaf = app.reader.as_ref().unwrap().at;
    assert!(app.leaf_text(leaf).contains(&words));
}

#[test]
fn a_chapter_listed_hundreds_of_times_is_read_once() {
    let home = Home::new("repeated");
    let chapter = numbered("word", 20_000);
    let file = home.write("repeated.epub", &book_in_order("repeated", &[&chapter], &[0; 300]));
    let mut engine = kruthi_core::KruthiEngine::open_in_memory().unwrap();
    let id = engine.open_book(&file.to_string_lossy()).unwrap().book_id;
    let text = engine.book_text(&id).unwrap();
    assert_eq!(text.len(), 300);
    assert!(text[0].contains("word19999") && text[1..].iter().all(String::is_empty));
}

#[test]
fn a_note_that_cannot_be_saved_is_not_lost() {
    let home = Home::new("note-kept");
    let mut app = read(&home, &home.long_book());
    app.engine.create_highlight_from_range(&app.lib.books[0].id.clone(), 0, 0, 9, "yellow").unwrap();
    let id = app.lib.books[0].id.clone();
    app.close_reader();
    app.open_reader(&id, false);
    let mark = app.engine.list_highlights(&app.lib.books[0].id).unwrap()[0].id.clone();
    app.write_note(&mark);
    app.input(Input::Text("a long and careful thought".into()));
    let other = rusqlite::Connection::open(home.0.join("library/library.sqlite")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    // Leaving the book is put off once, so that the message is seen.
    app.close_reader();
    assert!(app.notice.is_some() && app.reader.is_some());
    assert_eq!(app.field_text(FieldId::Note), "a long and careful thought");
    other.execute_batch("ROLLBACK").unwrap();
    app.leave_field();
    let notes = app.engine.list_notes(&app.lib.books[0].id).unwrap();
    assert_eq!(notes[0].body, "a long and careful thought");
}

#[test]
fn long_kannada_notes_have_room() {
    let home = Home::new("note-limit");
    let mut app = read(&home, &home.long_book());
    app.field = Some(FieldId::Note);
    app.input(Input::Text("ಕ".repeat(3990)));
    assert!(app.notice.is_none());
    app.input(Input::Text("ಕ".repeat(20)));
    assert_eq!(app.field_text(FieldId::Note).chars().count(), 4000);
    assert!(app.notice.is_some());
}

#[test]
fn a_library_that_cannot_be_opened_is_explained() {
    let home = Home::new("cannot-open");
    drop(home.open());
    let folder = home.0.join("library");
    let database = folder.join("library.sqlite");
    let why = |folder: &Path| {
        let err = App::new(Folders::new(folder.to_path_buf()).unwrap(), Arc::new(|| {})).err().unwrap();
        crate::why_not_open(&err, folder)
    };
    rusqlite::Connection::open(&database).unwrap().execute_batch("PRAGMA user_version = 99").unwrap();
    let words = why(&folder);
    assert!(words.contains("newer Kruthi") && words.contains(&*folder.to_string_lossy()));
    std::fs::write(&database, b"not a library at all, only some words".repeat(100)).unwrap();
    assert!(why(&folder).contains("could not be opened"));
}

#[test]
fn a_note_changed_in_two_windows_keeps_both() {
    let home = Home::new("two-windows");
    let mut one = read(&home, &home.long_book());
    let id = one.lib.books[0].id.clone();
    let mark = one.engine.create_highlight_from_range(&id, 0, 0, 9, "yellow").unwrap().id;
    one.engine.update_highlight_note(&mark, "first").unwrap();
    one.close_reader();
    one.open_reader(&id, false);
    let mut two = home.open();
    two.open_reader(&id, false);
    for (app, words) in [(&mut one, " from one"), (&mut two, " from two")] {
        app.write_note(&mark);
        app.input(Input::Text(words.into()));
        app.leave_field();
    }
    let notes = one.engine.list_notes(&id).unwrap();
    assert_eq!(notes[0].body, "first from one / first from two");
}
