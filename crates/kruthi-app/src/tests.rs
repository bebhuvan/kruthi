//! The whole app, used as a person would but without a window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kruthi_epub::{generate_sample_epub, generate_stress_epub, EpubVersion, StressConfig};
use vello_cpu::Pixmap;

use crate::app::{Action, App, FieldId, Input, Key, Screen};
use crate::covers::Cover;
use crate::library::{Folders, ShelfKind};
use crate::settings::{Paper, Size};

mod phone;

/// A folder of its own for each test, removed at the end.
struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("kruthi-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> App {
        App::new(Folders::new(self.0.join("library")).unwrap(), Arc::new(|| {})).unwrap()
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    fn long_book(&self) -> PathBuf {
        let config = StressConfig {
            chapters: 3,
            words_per_chapter: 2000,
            seed: 7,
            version: EpubVersion::V3,
        };
        self.write("long.epub", &generate_stress_epub(&config).unwrap())
    }

    fn book(&self) -> PathBuf {
        self.write("sample.epub", &generate_sample_epub(EpubVersion::V3).unwrap())
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn draw_at(app: &mut App, width: u16, height: u16) -> Pixmap {
    let mut frame = Pixmap::new(width, height);
    // What is on the screen can be clicked once it has been drawn. Movement ends by itself.
    while app.draw(&mut frame, 1.0) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    frame
}

fn draw(app: &mut App) -> Pixmap {
    draw_at(app, 1440, 900)
}

fn click(app: &mut App, x: f32, y: f32) {
    draw(app);
    app.input(Input::Move(x, y));
    app.input(Input::Press);
    app.input(Input::Release);
    draw(app);
}

fn key(app: &mut App, key: Key) {
    app.input(Input::Key(key));
    draw(app);
}

fn add(app: &mut App, path: &Path) {
    app.add(vec![path.to_path_buf()]);
    while app.import.running > 0 {
        assert!(app.wait_for_work(), "the import did not finish");
    }
    draw(app);
}

/// Add a book and open it on its first page.
fn read(home: &Home, book: &Path) -> App {
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, book);
    let id = app.lib.books[0].id.clone();
    app.go(Screen::Book(id));
    key(&mut app, Key::Enter);
    assert_eq!(app.screen(), &Screen::Reading);
    app
}

#[test]
fn books_go_on_a_named_shelf_and_stay_there() {
    let home = Home::new("shelf");
    let mut app = home.open();
    draw(&mut app);
    assert_eq!(app.screen(), &Screen::Add, "an empty library asks for books");
    let file = home.book();
    add(&mut app, &file);
    assert_eq!(app.screen(), &Screen::Arrivals);
    // Kruthi keeps its own copy.
    std::fs::remove_file(file).unwrap();

    click(&mut app, 288.0, 832.0);
    app.input(Input::Text("Sea".into()));
    key(&mut app, Key::Enter);
    key(&mut app, Key::Escape);
    assert_eq!(app.screen(), &Screen::Shelves);
    app.finish();
    drop(app);

    let app = home.open();
    let rows = app.lib.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].name.as_str(), rows[0].books.as_slice()), ("Sea", &[0][..]));
    assert!(app.lib.books[0].file.exists());
}

#[test]
fn the_place_in_a_book_is_kept() {
    let home = Home::new("place");
    let mut app = read(&home, &home.long_book());
    for _ in 0..4 {
        key(&mut app, Key::Right);
    }
    let place = app.reading_at().unwrap();
    assert!(place > (0, 0));
    app.finish();
    drop(app);

    let mut app = home.open();
    draw(&mut app);
    assert_eq!(app.lib.rows()[0].kind, ShelfKind::Now);
    let id = app.lib.books[0].id.clone();
    app.go(Screen::Book(id));
    key(&mut app, Key::Enter);
    assert_eq!(app.reading_at(), Some(place));

    // Turning back leads to the beginning.
    for _ in 0..6 {
        key(&mut app, Key::Left);
    }
    assert!(app.reading_at().is_none_or(|p| p == (0, 0)));
}

#[test]
fn type_and_paper_are_chosen_and_remembered() {
    let home = Home::new("type");
    let mut app = read(&home, &home.book());
    let before = draw(&mut app);
    app.input(Input::Text("t".into()));
    draw(&mut app);
    click(&mut app, 1360.0, 700.0);
    assert_eq!(app.settings.paper, Paper::Night);
    click(&mut app, 1035.0, 432.0);
    assert_eq!(app.settings.size, Size::Large);
    key(&mut app, Key::Escape);
    let after = draw(&mut app);
    let corner = |frame: &Pixmap| frame.data()[0];
    assert_ne!(corner(&before), corner(&after));
    app.finish();
    drop(app);
    let app = home.open();
    assert_eq!((app.settings.paper, app.settings.size), (Paper::Night, Size::Large));
}

#[test]
fn files_that_are_not_books_are_named() {
    let home = Home::new("broken");
    let mut app = home.open();
    draw(&mut app);
    let path = home.write("Not a book.epub", b"nothing to read");
    add(&mut app, &path);
    assert_eq!(app.import.unreadable, ["Not a book"]);
    assert!(app.lib.books.is_empty());
}

#[test]
fn a_removed_book_can_be_brought_back() {
    let home = Home::new("remove");
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, &home.book());
    let id = app.lib.books[0].id.clone();
    app.go(Screen::Edit(id.clone()));
    click(&mut app, 1300.0, 816.0);
    assert_eq!(app.screen(), &Screen::Removed(id.clone()));
    // "Undo" stands just above the line, beside the empty place.
    let x = app.zones.iter().find(|z| z.area.y > 700.0 && z.area.y < 760.0).map(|z| z.area.x);
    click(&mut app, x.expect("a way back") + 10.0, 748.0);
    app.go(Screen::Shelves);
    draw(&mut app);
    assert!(app.lib.get(&id).is_some());
    assert!(app.lib.books[0].file.exists());
}

#[test]
fn every_screen_can_be_drawn_at_any_size() {
    const SIZES: [(u16, u16); 8] = [
        (1, 1), (100, 900), (200, 120), (300, 500), (480, 1200), (3000, 400), (1440, 200), (1440, 900),
    ];
    let home = Home::new("sizes");
    // One with a picture of its cover, and one without.
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, &home.long_book());
    let plain = app.lib.books[0].id.clone();
    add(&mut app, &home.book());
    let id = app.lib.books.iter().map(|b| b.id.clone()).find(|id| *id != plain).unwrap();
    app.open_reader(&id, false);
    for panel in ["t", "c", "c"] {
        app.input(Input::Text(panel.into()));
        for (w, h) in SIZES {
            draw_at(&mut app, w, h);
        }
    }
    let id = app.lib.books[0].id.clone();
    let screens = [
        Screen::Reading,
        Screen::Shelves,
        Screen::Shelf(ShelfKind::Now),
        Screen::Shelf(ShelfKind::New),
        Screen::Book(plain.clone()),
        Screen::Edit(plain.clone()),
        Screen::Book(id.clone()),
        Screen::All,
        Screen::Add,
        Screen::Arrivals,
        Screen::Edit(id.clone()),
        Screen::Removed(id),
    ];
    for screen in screens {
        app.go(screen);
        for (w, h) in SIZES {
            draw_at(&mut app, w, h);
        }
    }
}

/// The middle of a button on the screen.
fn find(app: &App, action: &Action) -> (f32, f32) {
    let zone = app.zones.iter().find(|z| z.action == *action);
    let area = zone.unwrap_or_else(|| panic!("no {action:?}")).area;
    (area.x + area.w * 0.5, area.y + area.h * 0.5)
}

/// Press and release a button, with the frame between them that a window draws.
fn press(app: &mut App, action: &Action) {
    draw(app);
    let (x, y) = find(app, action);
    app.input(Input::Move(x, y));
    app.input(Input::Press);
    draw(app);
    app.input(Input::Release);
    draw(app);
}

fn with_book(home: &Home, book: &Path) -> (App, String) {
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, book);
    let id = app.lib.books[0].id.clone();
    (app, id)
}

#[test]
fn a_book_that_is_added_again_stays_open() {
    let home = Home::new("again");
    let book = home.long_book();
    let mut app = read(&home, &book);
    key(&mut app, Key::Right);
    let id = app.lib.books[0].id.clone();
    add(&mut app, &book);
    assert_eq!(app.screen(), &Screen::Reading);
    assert_eq!(app.import.known, std::slice::from_ref(&id));
    assert!(app.engine.chapter_count(&id).is_ok());
}

#[test]
fn the_keyboard_reaches_every_button() {
    let home = Home::new("tab");
    let (mut app, id) = with_book(&home, &home.book());
    app.go(Screen::Shelves);
    draw(&mut app);
    let mut chosen = Vec::new();
    for _ in 0..app.zones.len() {
        key(&mut app, Key::Tab);
        chosen.push(app.chosen.clone().unwrap());
    }
    let count = chosen.len();
    chosen.dedup();
    assert_eq!(chosen.len(), count, "it moves on each time");
    assert!(chosen.iter().any(|(a, _)| *a == Action::OpenBook(id.clone())));
    key(&mut app, Key::Tab);
    assert_eq!(app.chosen.as_ref(), chosen.first());

    // In a field, Enter keeps what was typed.
    app.go(Screen::Edit(id));
    draw(&mut app);
    while app.field != Some(FieldId::Title) {
        key(&mut app, Key::Tab);
    }
    app.input(Input::Text(" twice".into()));
    key(&mut app, Key::Enter);
    assert_eq!(app.field, None);
    assert!(app.lib.books[0].title.ends_with(" twice"));
}

#[test]
fn kannada_is_typed_as_it_is_written() {
    let home = Home::new("kannada");
    let (mut app, id) = with_book(&home, &home.book());
    app.change_card(&id, |card| card.title = Some("ಕ್ಷಮೆ".into()));
    app.reload();
    app.go(Screen::Shelves);
    // Put together by an input method, and shown meanwhile.
    app.input(Input::Compose("ಕ್".into()));
    assert_eq!(app.screen(), &Screen::All);
    let before = draw(&mut app);
    app.input(Input::Compose("ಕ್ಷ".into()));
    assert_ne!(before.data(), draw(&mut app).data());
    assert!(app.caret_area.is_some());
    app.input(Input::Text("ಕ್ಷ".into()));
    draw(&mut app);
    assert_eq!(app.field_text(FieldId::Find), "ಕ್ಷ");
    assert_eq!(app.current, Some(id));
    // The caret does not stop inside a letter.
    key(&mut app, Key::Left);
    assert_eq!(app.fields[&FieldId::Find].caret, 0);

    app.input(Input::Text("ಬ".into()));
    draw(&mut app);
    assert_eq!(app.current, None, "nothing found is nothing to open");

    // Without an input method the same text starts a search too.
    app.go(Screen::Shelves);
    app.input(Input::Text("ಕ್ಷ".into()));
    assert_eq!(app.field_text(FieldId::Find), "ಕ್ಷ");
}

#[test]
fn a_new_shelf_is_made_while_a_book_is_corrected() {
    let home = Home::new("keep");
    let (mut app, id) = with_book(&home, &home.book());
    app.go(Screen::Edit(id));
    press(&mut app, &Action::NameShelf);
    app.input(Input::Text("Sea".into()));
    press(&mut app, &Action::KeepShelf);
    assert_eq!(app.lib.shelves.len(), 1);
    assert_eq!(app.lib.books[0].card.shelf_id.as_ref(), Some(&app.lib.shelves[0].id));
    // Pressing anywhere else ends it.
    press(&mut app, &Action::NameShelf);
    click(&mut app, 700.0, 20.0);
    assert_eq!(app.field, None);
}

#[test]
fn shelves_can_have_any_name() {
    let home = Home::new("names");
    let (mut app, id) = with_book(&home, &home.book());
    let shelf = app.engine.create_shelf("New").unwrap();
    app.do_action(Action::MoveTo { book_id: id, shelf_id: Some(shelf.id.clone()) }, None);
    app.go(Screen::Shelves);
    press(&mut app, &Action::Go(Screen::Shelf(ShelfKind::Named(shelf.id.clone()))));
    assert_eq!(app.screen(), &Screen::Shelf(ShelfKind::Named(shelf.id)));
}

#[test]
fn a_removed_book_comes_back_as_it_was() {
    let home = Home::new("undo");
    let mut app = read(&home, &home.long_book());
    for _ in 0..3 {
        key(&mut app, Key::Right);
    }
    let place = app.reading_at();
    app.close_reader();
    let id = app.lib.books[0].id.clone();
    let shelf = app.engine.create_shelf("Sea").unwrap().id;
    app.change_card(&id, |card| {
        card.title = Some("My title".into());
        card.shelf_id = Some(shelf);
    });
    app.reload();
    let card = app.lib.books[0].card.clone();
    app.go(Screen::Edit(id.clone()));
    app.do_action(Action::Remove(id.clone()), None);
    assert_eq!(app.screen(), &Screen::Removed(id.clone()));
    app.do_action(Action::Restore(id.clone()), None);
    assert_eq!(app.lib.books[0].card, card);
    app.open_reader(&id, false);
    assert_eq!(app.reading_at(), place);
}

#[test]
fn files_added_in_several_goes_arrive_together() {
    let home = Home::new("goes");
    let mut app = home.open();
    draw(&mut app);
    // As when several files are dropped, which come one by one.
    app.input(Input::Drop(home.book()));
    app.input(Input::Drop(home.long_book()));
    while app.import.new.len() < 2 {
        assert!(app.wait_for_work());
        if app.import.new.len() < 2 {
            assert_eq!(app.screen(), &Screen::Add);
        }
    }
    while app.import.running > 0 {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.screen(), &Screen::Arrivals);
    assert_eq!(app.import.new.len(), 2);
    app.go(Screen::Shelves);
    assert!(app.import.new.is_empty());
}

#[test]
fn covers_are_changed_in_the_background() {
    let home = Home::new("cover");
    let (mut app, id) = with_book(&home, &home.long_book());
    app.go(Screen::Edit(id.clone()));
    let mut picture = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(200, 300).write_to(&mut picture, image::ImageFormat::Png).unwrap();
    app.choose_cover(&id, &home.write("cover.png", &picture.into_inner()));
    while app.lib.books[0].chosen_cover.is_none() {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.lib.books[0].cover, Cover::Chosen);
    app.choose_cover(&id, &home.write("text.png", b"no picture"));
    while app.notice.is_none() {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.lib.books[0].cover, Cover::Chosen);
}

#[test]
fn a_wheel_turns_one_page_with_each_notch() {
    let home = Home::new("wheel");
    let mut app = read(&home, &home.long_book());
    app.input(Input::Move(400.0, 400.0));
    let mut turn = |dy, is_smooth| {
        app.input(Input::Wheel { dx: 0.0, dy, is_smooth });
        app.reading_at()
    };
    let start = turn(-120.0, false);
    let second = turn(-120.0, false);
    assert!(second > start);
    assert_eq!(turn(120.0, false), start);
    // Two halves of a notch.
    assert_eq!(turn(-60.0, false), start);
    assert_eq!(turn(-60.0, false), second);
    // One swipe is one page, however long.
    std::thread::sleep(std::time::Duration::from_millis(200));
    let third = turn(-50.0, true);
    assert!(third > second);
    assert_eq!(turn(-500.0, true), third);
}
