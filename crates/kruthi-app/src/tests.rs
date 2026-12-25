//! The whole app, used as a person would but without a window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kruthi_epub::{generate_sample_epub, generate_stress_epub, EpubVersion, StressConfig};
use vello_cpu::Pixmap;

use crate::app::{App, Input, Key, Screen};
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
    while app.import.is_running {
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
    let home = Home::new("sizes");
    let mut app = read(&home, &home.book());
    let id = app.lib.books[0].id.clone();
    let screens = [
        Screen::Reading,
        Screen::Shelves,
        Screen::Shelf("Now".into()),
        Screen::Book(id.clone()),
        Screen::All,
        Screen::Add,
        Screen::Arrivals,
        Screen::Edit(id),
    ];
    for screen in screens {
        app.go(screen);
        for (w, h) in [(1, 1), (200, 120), (480, 1200), (3000, 400), (1440, 900)] {
            draw_at(&mut app, w, h);
        }
    }
}
