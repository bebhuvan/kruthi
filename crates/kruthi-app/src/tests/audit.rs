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
    app.go_to(1, 9000, false);
    draw(&mut app);
    let word_here = |app: &App| {
        let reader = app.reader.as_ref().unwrap();
        let text = app.engine.chapter_text(&reader.book_id, reader.place.0).unwrap();
        text.chars().skip(reader.place.1 as usize).take(20).collect::<String>()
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
    let app = read(&home, &home.long_book());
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
fn a_note_that_could_not_be_saved_is_kept() {
    let home = Home::new("locked");
    let mut app = read(&home, &home.long_book());
    choose(&mut app, (300.0, 300.0), (420.0, 300.0)).unwrap();
    app.write_on_passage();
    draw(&mut app);
    app.input(Input::Text("Do not lose this".into()));
    let other = rusqlite_lock(&home);
    app.leave_field();
    assert!(app.notice.is_some(), "it was saved after all");
    drop(other);
    let note = |app: &App| app.reader.as_ref().unwrap().marks.all[0].note.clone();
    assert_eq!(note(&app), "Do not lose this");
    app.do_action(Action::Close, None);
    let id = app.lib.books[0].id.clone();
    app.open_reader(&id, false);
    assert_eq!(note(&app), "Do not lose this");
}

/// Another program that is writing to the library.
fn rusqlite_lock(home: &Home) -> rusqlite::Connection {
    let other = rusqlite::Connection::open(home.0.join("library/library.sqlite")).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    other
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
fn a_screen_reader_turns_the_pages_of_a_phone() {
    let home = Home::new("phone-described");
    let mut app = on_a_phone(&home);
    app.set_described(true);
    for has_buttons in [false, true] {
        app.go_to(1, 0, false);
        app.phone.has_buttons = has_buttons;
        for (name, page) in [("Next page", 1), ("Next page", 2), ("Previous page", 1)] {
            draw_at(&mut app, 411, 914);
            let all = app.describe();
            app.press_node(all.nodes.iter().find(|n| n.name == name).unwrap().id);
            assert_eq!(app.reading_at(), Some((1, page)), "{name}, buttons: {has_buttons}");
        }
    }
}

#[test]
fn reading_aloud_stops_while_the_buttons_are_shown() {
    let home = Home::new("phone-stop");
    let mut app = on_a_phone(&home);
    app.go_to(1, 0, false);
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
