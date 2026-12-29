//! The whole app, used as a person would but without a window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kruthi_epub::{generate_sample_epub, generate_stress_epub, EpubVersion, StressConfig};
use vello_cpu::Pixmap;

use crate::app::described::Kind;
use crate::app::{Action, App, Field, FieldId, Input, Key, Request, Screen, Spoken};
use crate::covers::Cover;
use crate::library::{Folders, ShelfKind};
use crate::canvas::{Face, Kannada};
use crate::settings::{Align, Lines, Margins, Choice, Colour, Covers, Finished, Night, Pages, Paper, Settings, Size, Start};
use crate::reader::{Answer, Panel, Place};
use crate::settings_screen::NightEnd;

mod audit;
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
    app.input(Input::Drop(home.long_book()));
    add(&mut app, &file);
    assert_eq!(app.screen(), &Screen::Arrivals);
    // Kruthi keeps its own copy.
    std::fs::remove_file(file).unwrap();

    press(&mut app, &Action::NameShelf);
    app.input(Input::Text("Sea".into()));
    key(&mut app, Key::Enter);
    key(&mut app, Key::Escape);
    assert_eq!(app.screen(), &Screen::Shelves);
    app.finish();
    drop(app);

    let app = home.open();
    let rows = app.lib.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].name.as_str(), rows[0].books.as_slice()), ("Sea", &[0, 1][..]));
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
    press(&mut app, &Action::Choose(Choice::Paper(Paper::Night)));
    assert_eq!(app.settings.paper, Paper::Night);
    press(&mut app, &Action::Choose(Choice::Size(Size::Large)));
    assert_eq!(app.settings.size, Size::Large);
    // The page can be seen beside the panel, and pressing it puts the panel away.
    click(&mut app, 300.0, 500.0);
    assert!(!app.has_panel());
    assert_eq!(app.screen(), &Screen::Reading);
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
    key(&mut app, Key::Right);
    app.choose_word(300.0, 300.0);
    app.end_drag();
    app.write_on_passage();
    app.input(Input::Text("A note that is long enough for several lines. ".repeat(20)));
    for (w, h) in SIZES {
        draw_at(&mut app, w, h);
    }
    app.leave_field();
    for (w, h) in SIZES {
        app.do_action(Action::Nothing, None);
        draw_at(&mut app, w, h);
    }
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
        Screen::Shelf(ShelfKind::Finished),
        Screen::Book(plain.clone()),
        Screen::Edit(plain.clone()),
        Screen::Book(id.clone()),
        Screen::All,
        Screen::Notes,
        Screen::Add,
        Screen::Arrivals,
        Screen::Settings,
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
fn a_book_that_is_added_is_read_at_once() {
    let home = Home::new("once");
    let book = home.long_book();
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, &book);
    assert_eq!(app.screen(), &Screen::Reading);
    for _ in 0..3 {
        key(&mut app, Key::Right);
    }
    let place = app.reading_at();
    app.finish();
    drop(app);

    // Again, it goes on where it was left.
    let mut app = home.open();
    draw(&mut app);
    add(&mut app, &book);
    assert_eq!((app.screen(), app.reading_at()), (&Screen::Reading, place));
    app.close_reader();

    // Several stand in a row, and each can be read from there.
    app.input(Input::Drop(book));
    let other = home.book();
    add(&mut app, &other);
    assert_eq!(app.screen(), &Screen::Arrivals);
    let id = app.import.new[0].clone();
    press(&mut app, &Action::Go(Screen::Edit(id.clone())));
    key(&mut app, Key::Escape);
    app.go(Screen::Arrivals);
    press(&mut app, &Action::Read { book_id: id, from_start: false });
    assert_eq!(app.screen(), &Screen::Reading);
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

/// Drag over a passage, and return the words that were chosen.
fn choose(app: &mut App, from: (f32, f32), to: (f32, f32)) -> Option<String> {
    draw(app);
    app.input(Input::Move(from.0, from.1));
    app.input(Input::Press);
    app.input(Input::Move(to.0, to.1));
    app.input(Input::Release);
    draw(app);
    let reader = app.reader.as_ref()?;
    let passage = reader.marks.passage.clone()?;
    let text = app.engine.chapter_text(&reader.book_id, passage.chapter).unwrap();
    let (start, end) = (passage.start as usize, passage.end as usize);
    Some(text.chars().skip(start).take(end - start).collect())
}

#[test]
fn a_passage_is_marked_and_written_on() {
    let home = Home::new("marks");
    let mut app = read(&home, &home.long_book());
    let book = app.lib.books[0].id.clone();
    let words = choose(&mut app, (260.0, 300.0), (420.0, 330.0)).unwrap();
    assert!(words.contains(' ') && words.trim() == words, "{words:?}");
    app.input(Input::Text("n".into())); // Notes can be hidden, which a new mark undoes.
    assert!(app.settings.hides_notes);
    choose(&mut app, (260.0, 300.0), (420.0, 330.0)).unwrap();
    press(&mut app, &Action::Mark(Colour::Green));
    assert!(!app.settings.hides_notes);
    let marks = app.engine.list_highlights(&book).unwrap();
    assert_eq!((marks[0].anchor.exact.as_str(), marks[0].color.as_str()), (words.as_str(), "green"));

    // The same words again are the same mark.
    choose(&mut app, (260.0, 300.0), (420.0, 330.0)).unwrap();
    press(&mut app, &Action::Mark(Colour::Pink));
    assert_eq!(app.engine.list_highlights(&book).unwrap().len(), 1);

    // Pressing it offers a note, which is saved when the page is turned.
    click(&mut app, 300.0, 301.0);
    press(&mut app, &Action::WriteOnPassage);
    assert_eq!(app.field, Some(FieldId::Note));
    for word in "Read this again in winter , when it is quiet".split(' ') {
        app.input(Input::Text(format!("{word} ")));
    }
    draw(&mut app);
    key(&mut app, Key::Up);
    app.input(Input::Text("!".into()));
    draw(&mut app);
    let place = app.reading_at();
    app.do_action(Action::TurnOn, None);
    assert_ne!(app.reading_at(), place);
    let note = |app: &App| app.engine.list_notes(&book).unwrap().first().map(|n| n.body.clone());
    let written = note(&app).unwrap();
    assert!(written.starts_with("Read this") && written.ends_with("quiet"), "{written}");
    assert!(written.contains('!') && !written.ends_with('!'));
    app.do_action(Action::TurnBack, None);

    // Copying names the book, and removing can be undone.
    click(&mut app, 320.0, 301.0);
    press(&mut app, &Action::CopyPassage);
    let Some(Request::Copy(copy)) = app.requests.pop() else { panic!("nothing copied") };
    assert!(copy.starts_with(&format!("“{words}”\n")), "{copy}");
    assert!(copy.contains(&app.lib.books[0].title));
    press(&mut app, &Action::RemoveMark);
    assert!(app.engine.list_highlights(&book).unwrap().is_empty() && note(&app).is_none());
    press(&mut app, &Action::RestoreMark);
    assert_eq!(note(&app), Some(written.clone()));

    // An empty note is no note.
    click(&mut app, 340.0, 301.0);
    press(&mut app, &Action::WriteOnPassage);
    app.fields.insert(FieldId::Note, Field::default());
    key(&mut app, Key::Escape);
    assert_eq!((app.screen(), note(&app)), (&Screen::Reading, None));
    assert_eq!(app.engine.list_highlights(&book).unwrap().len(), 1);
}

#[test]
fn a_word_is_looked_up_in_a_dictionary() {
    use std::io::Write;
    let home = Home::new("dictionary");
    let mut app = read(&home, &home.long_book());
    let word = choose(&mut app, (300.0, 300.0), (302.0, 300.0));
    let word = word.or_else(|| choose(&mut app, (300.0, 300.0), (310.0, 300.0))).unwrap();
    press(&mut app, &Action::LookUp);
    let answer = |app: &App| app.reader.as_ref().unwrap().marks.lookup.as_ref().unwrap().answer.clone();
    assert_eq!(answer(&app), Answer::NoDictionary);

    // The app itself never uses the internet.
    press(&mut app, &Action::GetDictionary);
    let Some(Request::OpenAddress(address)) = app.requests.pop() else { panic!("nothing opened") };
    assert!(address.starts_with("https://github.com/bebhuvan/kruthi/"), "{address}");

    let mut file = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let words = format!("{word}\t\tnoun\tthe first word\n");
    let about = r#"{"format":1,"language":"en","name":"Small","credit":"By me."}"#;
    for (part, text) in [("dictionary.json", about), ("words.tsv", &words), ("forms.tsv", "")] {
        file.start_file(part, zip::write::SimpleFileOptions::default()).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }
    let file = home.write("small.zip", &file.finish().unwrap().into_inner());

    // The word that was waiting is answered, and the book stays open.
    app.add(vec![file]);
    while app.is_importing() {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.screen(), &Screen::Reading);
    let Answer::Found { entries, credit } = answer(&app) else { panic!("not found") };
    assert_eq!((entries[0].meanings[0].text.as_str(), credit.as_str()), ("the first word", "By me."));
    draw(&mut app);

    // A whole sentence has no meaning to look up.
    choose(&mut app, (260.0, 300.0), (420.0, 360.0)).unwrap();
    draw(&mut app);
    assert!(!app.zones.iter().any(|z| z.action == Action::LookUp));
}

#[test]
fn pressing_twice_chooses_a_word() {
    let home = Home::new("twice");
    let mut app = read(&home, &home.long_book());
    click(&mut app, 300.0, 300.0);
    assert!(app.reader.as_ref().unwrap().marks.passage.is_none());
    app.input(Input::Press);
    app.input(Input::Release);
    let passage = app.reader.as_ref().unwrap().marks.passage.clone().unwrap();
    assert!((1..30).contains(&(passage.end - passage.start)));
    // One more press puts it away, and Escape would have too.
    draw(&mut app);
    click(&mut app, 700.0, 500.0);
    assert!(app.reader.as_ref().unwrap().marks.passage.is_none());
    assert_eq!(app.screen(), &Screen::Reading);
}

#[test]
fn all_notes_are_on_one_page() {
    let home = Home::new("notebook");
    let mut app = read(&home, &home.long_book());
    let book = app.lib.books[0].id.clone();
    for _ in 0..3 {
        key(&mut app, Key::Right);
    }
    let words = choose(&mut app, (260.0, 300.0), (420.0, 330.0)).unwrap();
    press(&mut app, &Action::Mark(Colour::Blue));
    let id = app.engine.list_highlights(&book).unwrap()[0].id.clone();
    app.write_note(&id);
    app.input(Input::Text("About the sea".into()));
    app.do_action(Action::GoTo((2, 0).into()), None);
    app.close_reader();
    let progress = app.lib.books[0].progress.clone();

    app.go(Screen::Notes);
    let open = Action::OpenMark { book_id: book.clone(), mark_id: id };
    draw(&mut app);
    find(&app, &open);
    let shows = |app: &mut App| {
        draw(app);
        app.zones.iter().any(|z| z.action == open)
    };
    app.input(Input::Text("SEA about".into()));
    assert!(shows(&mut app));
    app.input(Input::Text("x".into()));
    assert!(!shows(&mut app));
    key(&mut app, Key::Escape);
    assert!(shows(&mut app));
    press(&mut app, &Action::ShowColour(Colour::Pink));
    assert!(!shows(&mut app));
    press(&mut app, &Action::ShowColour(Colour::Blue));
    assert!(shows(&mut app));

    // Wait for the notebook's places count specifically (Reading may have already counted `[]`).
    while !app.counts.keys().any(|k| !k.ends_with("|[]")) {
        draw(&mut app);
        std::thread::sleep(std::time::Duration::from_millis(100));
        app.tick();
    }
    press(&mut app, &Action::SaveNotes);
    let Some(Request::SaveText { text, .. }) = app.requests.pop() else { panic!("not saved") };
    assert!(text.contains(&format!("> {words}\n\nAbout the sea\n\nPage ")), "{text}");

    // Looking at one leads back here, and leaves the place in the book alone.
    press(&mut app, &open);
    assert_eq!(app.screen(), &Screen::Reading);
    app.close_reader();
    assert_eq!(app.screen(), &Screen::Notes);
    assert_eq!(app.lib.books[0].progress, progress);

    // Notes come back with a book.
    app.do_action(Action::Remove(book.clone()), None);
    app.go(Screen::Notes);
    assert!(!shows(&mut app));
    app.do_action(Action::Restore(book), None);
    app.go(Screen::Notes);
    assert!(shows(&mut app));
}

#[test]
fn a_narrow_window_has_a_strip_for_notes() {
    let home = Home::new("strip");
    let mut app = read(&home, &home.long_book());
    draw_at(&mut app, 760, 700);
    assert!(app.choose_word(300.0, 200.0));
    app.end_drag();
    draw_at(&mut app, 760, 700);
    find(&app, &Action::Mark(Colour::Yellow));
    let id = app.mark_passage(Colour::Yellow).unwrap();
    app.write_note(&id);
    app.input(Input::Text("Here".into()));
    draw_at(&mut app, 760, 700);
    assert!(app.caret_area.unwrap().y > 500.0);
    app.leave_field();
    draw_at(&mut app, 760, 700);
    app.input(Input::Move(300.0, 200.0));
    app.input(Input::Press);
    app.input(Input::Release);
    draw_at(&mut app, 760, 700);
    find(&app, &Action::RemoveMark);
}

#[test]
fn settings_are_chosen_put_back_and_kept() {
    let home = Home::new("settings");
    let mut app = read(&home, &home.long_book());
    key(&mut app, Key::Right);
    // In words, as pages of another size are counted differently.
    let place = app.reader.as_ref().unwrap().place;
    app.do_action(Action::OpenSettings, None);
    draw(&mut app);
    for choice in [
        Choice::Face(Face::Hanken),
        Choice::Kannada(Kannada::Benne),
        Choice::Size(Size::Small),
        Choice::Paper(Paper::Leaf),
        Choice::Pages(Pages::One),
        Choice::Night(Night::Evenings),
    ] {
        if choice == Choice::Paper(Paper::Leaf) {
            app.scroll_from(crate::app::ScrollId::Settings, 250.0);
        }
        press(&mut app, &Action::Choose(choice));
    }
    // The hours come into sight by themselves, though the window ends above them.
    press(&mut app, &Action::OpenHours(NightEnd::From));
    while app.is_moving {
        draw(&mut app);
    }
    press(&mut app, &Action::Choose(Choice::NightFrom(22)));
    let chosen = app.settings;
    assert_eq!((chosen.kannada, chosen.pages, chosen.night_from), (Kannada::Benne, Pages::One, 22));
    app.reset_settings();
    assert_eq!(app.settings, Settings::default());
    app.undo_reset();
    assert_eq!(app.settings, chosen);

    // Escape leads back to the book, with one page.
    app.choose(Choice::Size(Size::Medium));
    app.choose(Choice::Face(Face::Garamond));
    key(&mut app, Key::Escape);
    assert_eq!(app.reader.as_ref().map(|r| r.place), Some(place));
    app.finish();
    drop(app);

    let mut app = home.open();
    assert_eq!(app.settings.pages, Pages::One);
    app.resume();
    draw(&mut app);
    assert_eq!(app.reader.as_ref().map(|r| r.place), Some(place));
    app.close_reader();
    app.choose(Choice::Start(Start::Shelves));
    app.go(Screen::Shelves);
    app.resume();
    assert_eq!(app.screen(), &Screen::Shelves);
}

#[test]
fn pages_turn_dark_in_the_evening() {
    let home = Home::new("evening");
    let mut app = read(&home, &home.book());
    app.minute = || 21 * 60;
    assert_eq!(app.paper(), Paper::White);
    app.choose(Choice::Night(Night::Evenings));
    assert_eq!(app.paper(), Paper::Night);
    // Another paper is for this evening only.
    app.choose(Choice::Paper(Paper::Sky));
    draw(&mut app);
    assert_eq!(app.paper(), Paper::Sky);
    app.choose(Choice::Paper(Paper::Night));
    assert_eq!((app.paper(), app.settings.paper), (Paper::Night, Paper::Sky));
    app.choose(Choice::Paper(Paper::Sky));
    app.minute = || 7 * 60;
    draw(&mut app);
    assert_eq!(app.paper(), Paper::Sky);
    app.minute = || 60;
    draw(&mut app);
    assert_eq!(app.paper(), Paper::Night);
}

#[test]
fn covers_can_all_be_plain() {
    let home = Home::new("plain");
    let (mut app, id) = with_book(&home, &home.long_book());
    let mut picture = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(200, 300).write_to(&mut picture, image::ImageFormat::Png).unwrap();
    app.choose_cover(&id, &home.write("cover.png", &picture.into_inner()));
    while app.lib.books[0].chosen_cover.is_none() {
        assert!(app.wait_for_work());
    }
    assert_eq!(app.lib.books[0].cover, Cover::Chosen);
    app.choose(Choice::Covers(Covers::Plain));
    assert!(matches!(app.lib.books[0].cover, Cover::Plain(_)));
    app.choose(Choice::Covers(Covers::AsTheyCame));
    assert_eq!(app.lib.books[0].cover, Cover::Chosen);
}

#[test]
fn snow_is_now_called_white() {
    let home = Home::new("snow");
    let file = home.write("settings.json", br#"{"paper":"Snow","size":"Large"}"#);
    let settings = Settings::load(&file);
    assert_eq!((settings.paper, settings.size), (Paper::White, Size::Large));
}

#[test]
fn finished_books_show_their_spines() {
    let home = Home::new("finished");
    let mut app = read(&home, &home.long_book());
    for _ in 0..3 {
        key(&mut app, Key::Right);
    }
    let id = app.lib.books[0].id.clone();
    let shelf = app.engine.create_shelf("Sea").unwrap().id;
    app.change_card(&id, |card| card.shelf_id = Some(shelf.clone()));
    press(&mut app, &Action::Close);
    assert_eq!(app.screen(), &Screen::Shelves, "the way out of a book leads to the shelves");
    assert_eq!(app.lib.rows()[0].kind, ShelfKind::Now);

    app.go(Screen::Book(id.clone()));
    press(&mut app, &Action::MarkFinished(id.clone()));
    let rows = app.lib.rows();
    let last = rows.last().unwrap();
    assert_eq!((&last.kind, last.books.as_slice()), (&ShelfKind::Finished, &[0][..]));
    // Its own shelf keeps the book too, and cannot be removed from Shelves as if it were empty.
    assert!(rows.iter().any(|r| r.name == "Sea" && r.books == [0]));
    app.go(Screen::Shelves);
    draw(&mut app);
    assert!(!app.zones.iter().any(|z| z.action == Action::RemoveShelf(shelf.clone())));

    // It is as thick as it is long, once its words have been counted, which is remembered.
    let look = |app: &App| app.looks.pages(&app.lib.books[0]);
    let usual = look(&app);
    while look(&app) == usual {
        assert!(app.wait_for_work(), "the words were not counted");
    }
    assert!((10.0..60.0).contains(&look(&app)), "{} pages", look(&app));
    draw(&mut app);

    // Pressing the spine turns the book round, and pressing its cover opens it.
    press(&mut app, &Action::TurnRound(id.clone()));
    assert_eq!(app.screen(), &Screen::Shelves);
    press(&mut app, &Action::OpenBook(id.clone()));
    assert_eq!(app.screen(), &Screen::Book(id.clone()));
    let pages = look(&app);
    app.finish();
    drop(app);

    let mut app = home.open();
    assert_eq!(look(&app), pages);
    app.choose(Choice::Finished(Finished::Covers));
    app.go(Screen::Shelves);
    draw(&mut app);
    find(&app, &Action::OpenBook(id.clone()));

    // Reading it again takes it back among those being read.
    app.open_reader(&id, true);
    draw(&mut app);
    app.close_reader();
    assert_eq!(app.lib.rows()[0].kind, ShelfKind::Now);
}

#[test]
fn pages_can_be_set_in_every_way() {
    let home = Home::new("ways");
    let mut app = read(&home, &home.long_book());
    key(&mut app, Key::Right);
    for size in Size::ALL {
        for (lines, (margins, align)) in
            Lines::ALL.into_iter().zip(Margins::ALL.into_iter().zip([Align::Even, Align::Ragged, Align::Even]))
        {
            app.choose(Choice::Size(size));
            app.choose(Choice::Lines(lines));
            app.choose(Choice::Margins(margins));
            app.choose(Choice::Align(align));
            for (width, height) in [(1440, 900), (640, 480), (320, 480)] {
                draw_at(&mut app, width, height);
                assert!(app.reading_at().is_some());
            }
        }
    }
    app.finish();
    drop(app);
    let app = home.open();
    let (lines, margins) = (app.settings.lines, app.settings.margins);
    assert_eq!((app.settings.size, lines, margins), (Size::Huge, Lines::Open, Margins::Wide));
}

#[test]
fn every_typeface_sets_a_book_in_its_own_letters() {
    let home = Home::new("faces");
    let mut app = read(&home, &home.long_book());
    let mut seen: Vec<Vec<u8>> = Vec::new();
    for face in Face::ALL {
        app.choose(Choice::Face(face));
        let frame = draw(&mut app);
        let bytes: Vec<u8> = frame.data().iter().map(|p| p.r).collect();
        assert!(!seen.contains(&bytes), "{face:?} looks like another typeface");
        seen.push(bytes);
    }
}

#[test]
fn a_wide_typeface_has_ragged_lines_until_even_ones_are_chosen() {
    let mut settings = Settings::default();
    assert_eq!(settings.align(), Align::Even);
    settings.choose(Choice::Face(Face::Dyslexic));
    assert_eq!(settings.align(), Align::Ragged);
    settings.choose(Choice::Align(Align::Even));
    assert_eq!(settings.align(), Align::Even);
}

/// Wait until the open book has been read through for finding words in it.
fn wait_for_text(app: &mut App) {
    while !app.reader.as_ref().unwrap().find.is_ready() {
        assert!(app.wait_for_work(), "the book was not read");
    }
}

#[test]
fn words_are_found_in_the_open_book() {
    let home = Home::new("find");
    let mut app = read(&home, &home.long_book());
    key(&mut app, Key::Right);
    let place = app.reader.as_ref().unwrap().place;
    let id = app.lib.books[0].id.clone();
    let text = app.engine.chapter_text(&id, 1).unwrap();
    let word = text.split_whitespace().nth(700).unwrap().to_string();

    key(&mut app, Key::Command('f'));
    assert_eq!(app.field, Some(FieldId::FindInBook));
    app.input(Input::Text(word.to_uppercase()));
    draw(&mut app);
    wait_for_text(&mut app);
    draw(&mut app);
    press(&mut app, &Action::GoToFound(0));
    let (chapter, start, end) = app.reader.as_ref().unwrap().hit.unwrap();
    let text = app.engine.chapter_text(&id, chapter).unwrap();
    let there: String = text.chars().skip(start as usize).take((end - start) as usize).collect();
    assert_eq!(there.to_lowercase(), word.to_lowercase());
    // With two pages the list stays, and Enter goes on through it.
    assert!(app.is_finding());
    key(&mut app, Key::Command('f'));
    key(&mut app, Key::Enter);
    assert!(app.reader.as_ref().unwrap().hit.unwrap() > (chapter, start, end));

    // Escape puts the list away, and then the way back leads to where the search began.
    key(&mut app, Key::Escape);
    assert!(!app.is_finding() && app.field.is_none());
    assert_eq!(app.screen(), &Screen::Reading);
    key(&mut app, Key::Backspace);
    assert_eq!(app.reader.as_ref().unwrap().place, place);

    // The words are still there when the list is opened again, but not in another book.
    key(&mut app, Key::Command('f'));
    assert!(!app.field_text(FieldId::FindInBook).is_empty());
    app.close_reader();
    app.open_reader(&id, false);
    assert!(app.field_text(FieldId::FindInBook).is_empty());
}

#[test]
fn bookmarks_are_not_marks() {
    let home = Home::new("bookmarks");
    let mut app = read(&home, &home.long_book());
    let id = app.lib.books[0].id.clone();
    for _ in 0..3 {
        key(&mut app, Key::Right);
    }
    let place = app.reader.as_ref().unwrap().place;
    press(&mut app, &Action::ToggleBookmark);
    assert!(app.engine.list_highlights(&id).unwrap().is_empty());
    assert_eq!(app.engine.list_bookmarks(&id).unwrap().len(), 1);
    app.go(Screen::Notes);
    assert!(app.notebook.is_empty(), "only what was marked is among the notes");
    app.go(Screen::Reading);

    // It stays when the pages change their size, and leads back from elsewhere.
    app.choose(Choice::Size(Size::Huge));
    draw(&mut app);
    app.do_action(Action::GoTo((2, 0).into()), None);
    app.close_reader();
    app.open_reader(&id, false);
    app.do_action(Action::Panel(crate::reader::Panel::Contents), None);
    press(&mut app, &Action::GoToBookmark(0));
    assert_eq!(app.reader.as_ref().unwrap().place, place);
    draw(&mut app);

    // Pressing it again takes it away, and B does the same as pressing.
    press(&mut app, &Action::ToggleBookmark);
    assert!(app.engine.list_bookmarks(&id).unwrap().is_empty());
    app.input(Input::Text("b".into()));
    assert_eq!(app.engine.list_bookmarks(&id).unwrap().len(), 1);
}

#[test]
fn letters_and_words_can_stand_further_apart() {
    use crate::settings::{Apart, Weight};
    let home = Home::new("apart");
    let mut app = read(&home, &home.long_book());
    let count = |app: &mut App| {
        for _ in 0..10 {
            draw(app);
            if let Some(counts) = app.pages_of(0, Vec::new()) {
                return counts.pages.iter().sum::<u32>();
            }
            // Counting begins a moment after the window was last resized.
            app.tick();
            app.wait_for_work();
        }
        panic!("the pages were not counted");
    };
    let usual = count(&mut app);
    app.choose(Choice::Weight(Weight::Boldest));
    assert_eq!(count(&mut app), usual, "heavier letters take no more room");
    app.choose(Choice::Letters(Apart::Wider));
    let letters = count(&mut app);
    app.choose(Choice::Words(Apart::Wider));
    assert!(usual < letters && letters < count(&mut app));
}

#[test]
fn a_screen_reader_is_told_what_is_on_the_screen() {
    let home = Home::new("described");
    let mut app = read(&home, &home.long_book());
    draw(&mut app);
    assert!(!app.is_described(), "nobody listens yet");
    app.set_described(true);
    draw(&mut app);

    let all = app.describe();
    let page = all.nodes.iter().find(|n| n.kind == Kind::Page).unwrap().clone();
    assert!(page.name.split_whitespace().count() > 100, "{}", page.name);
    assert_eq!(all.focus, Some(page.id));
    assert!(all.nodes.iter().all(|n| !n.name.is_empty() && n.name != "Button"), "{all:?}");
    let mut ids: Vec<u64> = all.nodes.iter().map(|n| n.id).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), all.nodes.len());

    // Pages can be turned without the keyboard, and the next one is read at once.
    let press_named = |app: &mut App, name: &str| {
        let all = app.describe();
        let node = all.nodes.iter().find(|n| n.name == name);
        let id = node.unwrap_or_else(|| panic!("no {name} in {all:?}")).id;
        app.press_node(id);
        draw(app);
    };
    press_named(&mut app, "Next page");
    let next = app.describe();
    let turned = next.nodes.iter().find(|n| n.kind == Kind::Page).unwrap();
    assert!(turned.id != page.id && turned.name != page.name);
    assert_eq!(next.focus, Some(turned.id));

    // What can be switched on says whether it is.
    press_named(&mut app, "Text and page");
    let is_on = |app: &mut App, name: &str| app.describe().nodes.iter().find(|n| n.name == name).unwrap().is_on;
    assert_eq!(is_on(&mut app, "Paper: Night"), Some(false));
    press_named(&mut app, "Paper: Night");
    assert_eq!((is_on(&mut app, "Paper: Night"), app.settings.paper), (Some(true), Paper::Night));
    // The page is covered while the panel is open.
    assert!(app.describe().nodes.iter().all(|n| n.kind != Kind::Page));
    press_named(&mut app, "Close");
    press_named(&mut app, "Close the book");

    let shelf = app.describe();
    let title = app.lib.books[0].title.clone();
    assert!(shelf.nodes.iter().any(|n| n.name.contains(&title)), "{shelf:?}");
}

#[test]
fn a_book_is_read_aloud_page_after_page() {
    let home = Home::new("aloud");
    let mut app = read(&home, &home.long_book());
    let next = |app: &mut App| {
        app.requests.drain(..).find_map(|r| if let Request::Say(speech) = r { Some(speech) } else { None })
    };
    draw(&mut app);
    app.do_action(Action::TurnOn, None);
    let place = app.reader.as_ref().unwrap().place;
    app.go_to((place.chapter, place.offset + 200), false);
    let start = app.reading_at();
    press(&mut app, &Action::Panel(Panel::Type));
    press(&mut app, &Action::ReadAloud);
    let first = next(&mut app).unwrap();
    assert_eq!((first.language.as_str(), first.pace), ("en", 100));
    assert!(app.reader.as_ref().unwrap().hit.is_some(), "the sentence is not shown");
    // From the top of the page, and not from the word that is remembered in it.
    let (chapter, page) = start.unwrap();
    let text = app.leaf_text(crate::reader::Leaf::Page { chapter, page });
    let words = |text: &str| text.split_whitespace().take(3).map(String::from).collect::<Vec<_>>();
    assert_eq!(words(&first.text), words(&text));

    // One sentence after another, which turns the page.
    let mut speech = first.clone();
    let mut said = 0;
    while app.reading_at() == start {
        app.spoken(speech.id, Spoken::Done);
        speech = next(&mut app).unwrap();
        assert!(!speech.text.is_empty());
        said += 1;
        assert!(said < 1000);
    }
    assert!(said > 3);
    draw(&mut app);

    // One that ended after another began changes nothing.
    app.spoken(first.id, Spoken::Done);
    assert!(next(&mut app).is_none());

    // It goes on from where the person has gone.
    app.do_action(Action::TurnOn, None);
    app.do_action(Action::TurnOn, None);
    let place = app.reading_at();
    app.spoken(speech.id, Spoken::Done);
    let speech = next(&mut app).unwrap();
    assert_eq!(app.reading_at(), place);

    // It says when there is no voice, and stops.
    app.spoken(speech.id, Spoken::NoVoice);
    assert!(!app.is_reading_aloud() && app.notice.as_ref().unwrap().contains("no voice"));
    app.requests.clear();

    // Nor does a call, or a voice that fails, look like a missing voice.
    for how in [Spoken::Failed, Spoken::Stopped] {
        app.do_action(Action::ReadAloud, None);
        let speech = next(&mut app).unwrap();
        app.spoken(speech.id, how);
        assert!(!app.is_reading_aloud() && !app.notice.as_ref().unwrap().contains("no voice"));
        app.requests.clear();
    }

    // Leaving the book stops it.
    app.do_action(Action::ReadAloud, None);
    assert!(next(&mut app).is_some());
    app.do_action(Action::Close, None);
    assert!(!app.is_reading_aloud() && app.requests.contains(&Request::Hush));
}

#[test]
fn shelves_are_made_renamed_removed_and_restored() {
    let home = Home::new("shelf-flows");
    let (mut app, id) = with_book(&home, &home.long_book());
    app.go(Screen::Shelves);
    draw(&mut app);

    // Built-in row names are explained instead of creating a duplicate "Reading" shelf.
    press(&mut app, &Action::NameShelf);
    app.input(Input::Text("Reading".into()));
    press(&mut app, &Action::KeepShelf);
    assert!(app.lib.shelves.is_empty());
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("Reading shelf")));

    // Clear and name it "Essays" directly from Shelves.
    app.fields.insert(FieldId::ShelfName, crate::app::Field::new("Essays"));
    press(&mut app, &Action::KeepShelf);
    assert_eq!(app.lib.shelves.len(), 1);
    let shelf_id = app.lib.shelves[0].id.clone();

    // Put the book on "Essays" and start reading it: "Essays" still shows its book (Issues #13, #14).
    app.do_action(Action::MoveTo { book_id: id.clone(), shelf_id: Some(shelf_id.clone()) }, None);
    app.open_reader(&id, false);
    key(&mut app, Key::Right);
    app.close_reader();
    app.go(Screen::Shelves);
    assert!(app.lib.rows().iter().any(|r| r.name == "Essays" && r.books == [0]));
    press(&mut app, &Action::Go(Screen::Shelf(ShelfKind::Named(shelf_id.clone()))));
    draw(&mut app);
    assert!(app.zones.iter().any(|z| z.action == Action::OpenBook(id.clone())));

    // Rename the shelf in place.
    press(&mut app, &Action::NameShelf);
    assert_eq!(app.field_text(FieldId::ShelfName), "Essays");
    app.fields.insert(FieldId::ShelfName, crate::app::Field::new("Talks"));
    key(&mut app, Key::Enter);
    assert_eq!(app.lib.shelves[0].name, "Talks");

    // Remove it even while its book is in Reading, and restore both the shelf and the book's place on it.
    draw(&mut app);
    press(&mut app, &Action::RemoveShelf(shelf_id));
    assert_eq!(app.screen(), &Screen::Shelves);
    assert!(app.lib.shelves.is_empty());
    assert_eq!(app.lib.get(&id).unwrap().card.shelf_id, None);
    draw(&mut app);
    press(&mut app, &Action::UndoRemoveShelf);
    assert_eq!(app.lib.shelves.len(), 1);
    assert_eq!(app.lib.shelves[0].name, "Talks");
    assert_eq!(app.lib.get(&id).unwrap().card.shelf_id.as_deref(), Some(app.lib.shelves[0].id.as_str()));
}

#[test]
fn first_run_settings_and_failed_imports_lead_back_to_adding_books() {
    let home = Home::new("first-run-nav");
    let mut app = home.open();
    draw(&mut app);
    assert_eq!(app.screen(), &Screen::Add);

    press(&mut app, &Action::OpenSettings);
    assert_eq!(app.screen(), &Screen::Settings);
    press(&mut app, &Action::Go(Screen::Add));
    assert_eq!(app.screen(), &Screen::Add);

    let broken = home.write("broken.epub", b"not an epub");
    add(&mut app, &broken);
    assert_eq!(app.screen(), &Screen::Arrivals);
    draw(&mut app);
    assert!(app.zones.iter().any(|z| z.action == Action::Request(Request::PickFiles)));
    press(&mut app, &Action::Go(Screen::Add));
    assert_eq!(app.screen(), &Screen::Add);
}

#[test]
fn pressing_enter_on_a_finished_book_reads_it_from_the_beginning() {
    let home = Home::new("finished-enter");
    let mut app = read(&home, &home.long_book());
    let id = app.lib.books[0].id.clone();
    key(&mut app, Key::Right);
    key(&mut app, Key::Right);
    let mid_book = app.reading_at().unwrap();
    assert!(mid_book > (0, 0));
    app.close_reader();

    app.do_action(Action::MarkFinished(id.clone()), None);
    assert!(app.lib.get(&id).unwrap().is_finished());
    app.go(Screen::Book(id.clone()));
    draw(&mut app);
    key(&mut app, Key::Enter);
    assert_eq!(app.screen(), &Screen::Reading);
    assert!(app.reading_at().is_none_or(|p| p == (0, 0)));
}

#[test]
fn settings_opened_from_a_note_keep_the_note_page_and_all_notes_way_back() {
    let home = Home::new("settings-from-note");
    let mut app = read(&home, &home.long_book());
    let id = app.lib.books[0].id.clone();
    let mark = app.engine.create_highlight_from_range(&id, 0, 10, 25, "yellow").unwrap();
    app.engine.update_highlight_note(&mark.id, "Opening thought").unwrap();

    // Read onward to chapter 2 and save reading progress there.
    app.go_to((2, 0), false);
    app.close_reader();
    let saved_chapter = Place::from(&app.lib.get(&id).unwrap().progress.as_ref().unwrap().locator).chapter;
    assert_eq!(saved_chapter, 2);

    // Jump from Notes to the mark in chapter 0, then visit Settings and return.
    app.go(Screen::Notes);
    draw(&mut app);
    press(&mut app, &Action::OpenMark { book_id: id.clone(), mark_id: mark.id });
    assert_eq!(app.screen(), &Screen::Reading);
    assert_eq!(app.reader.as_ref().unwrap().place.chapter, 0);
    assert_eq!(app.reader.as_ref().unwrap().back_to, Some(Screen::Notes));

    app.do_action(Action::OpenSettings, None);
    app.do_action(Action::Choose(Choice::Size(Size::Large)), None);
    app.do_action(Action::LeaveSettings, None);
    assert_eq!(app.screen(), &Screen::Reading);
    assert_eq!(app.reader.as_ref().unwrap().place.chapter, 0);
    assert_eq!(app.reader.as_ref().unwrap().back_to, Some(Screen::Notes));

    // Closing returns to All notes without overwriting chapter 2 reading progress.
    app.do_action(Action::Close, None);
    assert_eq!(app.screen(), &Screen::Notes);
    let after_chapter = Place::from(&app.lib.get(&id).unwrap().progress.as_ref().unwrap().locator).chapter;
    assert_eq!(after_chapter, 2);
}

#[test]
fn chapters_in_one_file_have_their_own_places_and_contents() {
    use std::io::{Cursor, Write};
    let home = Home::new("fragment-toc");
    let part_one: String = (0..900).map(|i| format!("alpha{i} ")).collect();
    let part_two: String = (0..900).map(|i| format!("omega{i} ")).collect();
    let xhtml = format!(
        "<html xmlns='http://www.w3.org/1999/xhtml'><body>\
         <h1 id='one'>Part One</h1><p>{part_one}</p>\
         <h1 id='two' style='page-break-before: always'>Part Two</h1><p>{part_two}needleword</p>\
         </body></html>"
    );
    let nav = "<html xmlns='http://www.w3.org/1999/xhtml' xmlns:epub='http://www.idpf.org/2007/ops'>\
               <body><nav epub:type='toc'><ol>\
               <li><a href='all.xhtml#one'>Part One</a></li>\
               <li><a href='all.xhtml#two'>Part Two</a></li>\
               </ol></nav></body></html>";
    let opf = "<package xmlns='http://www.idpf.org/2007/opf' version='3.0' unique-identifier='id'>\
               <metadata xmlns:dc='http://purl.org/dc/elements/1.1/'>\
               <dc:identifier id='id'>urn:test:frag</dc:identifier>\
               <dc:title>Anthology</dc:title><dc:language>en</dc:language></metadata>\
               <manifest>\
               <item id='c0' href='all.xhtml' media-type='application/xhtml+xml'/>\
               <item id='nav' href='nav.xhtml' properties='nav' media-type='application/xhtml+xml'/>\
               </manifest><spine><itemref idref='c0'/></spine></package>";
    let container = "<container xmlns='urn:oasis:names:tc:opendocument:xmlns:container' version='1.0'>\
                     <rootfiles><rootfile full-path='c.opf' media-type='application/oebps-package+xml'/>\
                     </rootfiles></container>";
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("mimetype", b"application/epub+zip".as_slice()),
        ("META-INF/container.xml", container.as_bytes()),
        ("c.opf", opf.as_bytes()),
        ("all.xhtml", xhtml.as_bytes()),
        ("nav.xhtml", nav.as_bytes()),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(bytes).unwrap();
    }
    let epub = home.write("anthology.epub", &zip.finish().unwrap().into_inner());
    let mut app = read(&home, &epub);
    let first_page = app.reading_at().unwrap();

    // Jump to the second #fragment TOC entry inside the same XHTML file.
    app.do_action(Action::Panel(Panel::Contents), None);
    draw(&mut app);
    press(&mut app, &Action::Contents(1));
    let second_page = app.reading_at().unwrap();
    assert!(second_page > first_page, "{first_page:?} -> {second_page:?}");

    // Mouse back button pops the TOC jump history before closing the book.
    app.input(Input::NavigateBack);
    assert_eq!(app.screen(), &Screen::Reading);
    assert_eq!(app.reading_at(), Some(first_page));

    // Find groups hits in the second fragment under "Part Two".
    app.set_described(true);
    key(&mut app, Key::Command('f'));
    app.input(Input::Text("needleword".into()));
    draw(&mut app);
    wait_for_text(&mut app);
    draw(&mut app);
    let described = app.describe();
    assert!(
        described.nodes.iter().any(|n| n.name.contains("Part Two")),
        "{:?}",
        described.nodes
    );
}

#[test]
fn small_windows_and_mouse_controls_stay_clear_and_reachable() {
    let home = Home::new("small-windows");
    let (mut app, id) = with_book(&home, &home.long_book());

    // At 720x560 minimum size, Edit shelf buttons are clipped above Done rather than overlapping it.
    app.go(Screen::Edit(id.clone()));
    draw_at(&mut app, 720, 560);
    let done = app.zones.iter().find(|z| matches!(z.action, Action::Go(Screen::Book(_)))).unwrap().area;
    for zone in app.zones.iter().filter(|z| matches!(z.action, Action::MoveTo { .. } | Action::NameShelf)) {
        let overlap = zone.area.meet(&done);
        assert!(overlap.w <= 0.0 || overlap.h <= 0.0, "Edit overlap: {:?} vs {:?}", zone.area, done);
    }

    // At 1000x768 two-page mode, right-page mark tools fit inside the window.
    app.do_action(Action::Choose(Choice::Pages(Pages::Two)), None);
    app.open_reader(&id, false);
    key(&mut app, Key::Right);
    draw_at(&mut app, 1000, 768);
    let mark = app.engine.create_highlight_from_range(&id, 0, 1200, 1220, "yellow").unwrap();
    app.close_reader();
    app.open_reader(&id, false);
    draw_at(&mut app, 1000, 768);
    // Find which page holds the mark and open it on the right-hand side if possible.
    while app.reader.as_ref().is_some_and(|r| !r.marks.all.is_empty()) {
        app.open_mark(&mark.id);
        draw_at(&mut app, 1000, 768);
        if app.zones.iter().any(|z| z.action == Action::RemoveMark) {
            break;
        }
        let before = app.reading_at();
        app.turn(1);
        if app.reading_at() == before {
            break;
        }
    }
    let remove = app.zones.iter().find(|z| z.action == Action::RemoveMark).unwrap().area;
    assert!(remove.x >= 0.0 && remove.x + remove.w <= 1000.0, "{remove:?}");

    // Dragging the Size knob with a mouse changes text size, and Ctrl+Backspace deletes a word.
    app.do_action(Action::Panel(Panel::Type), None);
    draw_at(&mut app, 1000, 768);
    let track = app.tracks.iter().find(|(_, t)| *t == crate::reader::Track::Size).unwrap().0;
    app.input(Input::Move(track.x + 2.0, track.y + track.h * 0.5));
    app.input(Input::Press);
    app.input(Input::Move(track.x + track.w - 2.0, track.y + track.h * 0.5));
    app.input(Input::Release);
    assert_eq!(app.settings.size, Size::Huge);

    app.go(Screen::Edit(id));
    draw_at(&mut app, 1000, 768);
    app.field = Some(FieldId::Title);
    app.fields.insert(FieldId::Title, Field::new("One two three"));
    app.input(Input::Key(Key::WordBackspace));
    assert_eq!(app.field_text(FieldId::Title), "One two ");
}

#[test]
fn custom_shelves_show_assigned_books_while_reading_and_finished() {
    let home = Home::new("custom-shelves-paused");
    let make = |name: &str, seed: u64| {
        let config = StressConfig { chapters: 2, words_per_chapter: 900, seed, version: EpubVersion::V3 };
        home.write(name, &generate_stress_epub(&config).unwrap())
    };
    let first_epub = make("first.epub", 11);
    let second_epub = make("second.epub", 22);
    let third_epub = make("third.epub", 33);

    let (mut app, first) = with_book(&home, &first_epub);
    add(&mut app, &second_epub);
    add(&mut app, &third_epub);
    let ids: Vec<String> = app.lib.books.iter().map(|b| b.id.clone()).collect();
    let second = ids.iter().find(|&id| *id != first).unwrap().clone();

    let paused = app.engine.create_shelf("Paused").unwrap().id;
    let empty = app.engine.create_shelf("Empty").unwrap().id;
    app.reload();

    // Start reading both books, then put them on "Paused" as in Issue #14.
    for id in [&first, &second] {
        app.open_reader(id, false);
        key(&mut app, Key::Right);
        app.close_reader();
        app.do_action(Action::MoveTo { book_id: id.clone(), shelf_id: Some(paused.clone()) }, None);
    }

    app.go(Screen::Shelves);
    app.set_described(true);
    draw_at(&mut app, 1440, 1400);
    let paused_row = app.lib.rows().into_iter().find(|r| r.name == "Paused").unwrap();
    assert_eq!(paused_row.books.len(), 2);
    let described = app.describe();
    assert!(described.nodes.iter().any(|n| n.name == "Paused 2 books"), "{:?}", described.nodes);
    // An unused custom shelf can be removed directly from Shelves, while "Paused" cannot.
    assert!(app.zones.iter().any(|z| z.action == Action::RemoveShelf(empty.clone())));
    assert!(!app.zones.iter().any(|z| z.action == Action::RemoveShelf(paused.clone())));

    // Stepping through books visits each book once even when it stands on both Reading and Paused.
    app.go(Screen::Book(first.clone()));
    let mut visited = Vec::new();
    for _ in 0..3 {
        let Screen::Book(current) = app.screen().clone() else { panic!("expected Book screen") };
        visited.push(current);
        app.do_action(Action::Step(1), None);
    }
    visited.sort();
    visited.dedup();
    assert_eq!(visited.len(), 3);
}

#[test]
fn the_current_chapter_is_shown_while_reading() {
    let home = Home::new("reading-chapter-name");
    let mut app = read(&home, &home.long_book());
    let first_chapter = app.reader.as_ref().unwrap().contents[0].1.title.clone();
    let second_chapter = app.reader.as_ref().unwrap().contents[1].1.title.clone();
    assert_ne!(first_chapter, second_chapter);

    app.set_described(true);
    draw_at(&mut app, 1440, 900);
    let described = app.describe();
    assert!(described.nodes.iter().any(|n| n.name.contains(&first_chapter)), "{:?}", described.nodes);

    // Single-page mode shows the current chapter in the footer as well, and updates across chapters.
    draw_at(&mut app, 760, 700);
    let described = app.describe();
    assert!(described.nodes.iter().any(|n| n.name == first_chapter), "{:?}", described.nodes);

    app.go_to((1, 0), false);
    draw_at(&mut app, 760, 700);
    let described = app.describe();
    assert!(described.nodes.iter().any(|n| n.name == second_chapter), "{:?}", described.nodes);
}

#[test]
fn notes_and_fields_select_copy_cut_and_replace_all_text() {
    let home = Home::new("note-select-all");
    let mut app = read(&home, &home.long_book());
    let id = app.lib.books[0].id.clone();
    let mark = app.engine.create_highlight_from_range(&id, 0, 10, 30, "yellow").unwrap();
    app.engine.update_highlight_note(&mark.id, "First thought on this passage").unwrap();
    app.close_reader();
    app.open_reader(&id, false);
    draw(&mut app);

    app.write_note(&mark.id);
    draw(&mut app);
    assert_eq!(app.field, Some(FieldId::Note));
    assert_eq!(app.field_text(FieldId::Note), "First thought on this passage");

    // Ctrl+A selects all text in the note; Ctrl+C copies the selected note text (not the book passage).
    app.requests.clear();
    key(&mut app, Key::Command('a'));
    assert_eq!(
        app.fields.get(&FieldId::Note).and_then(Field::selected_text),
        Some("First thought on this passage")
    );
    draw(&mut app);
    key(&mut app, Key::Command('c'));
    assert_eq!(app.requests, vec![Request::Copy("First thought on this passage".into())]);

    // Typing after Ctrl+A replaces the selected note text cleanly.
    app.input(Input::Text("Fresh note".into()));
    assert_eq!(app.field_text(FieldId::Note), "Fresh note");

    // Shift+Left selects the last word and Ctrl+X cuts it to the clipboard.
    app.requests.clear();
    for _ in 0..4 {
        key(&mut app, Key::SelectLeft);
    }
    key(&mut app, Key::Command('x'));
    assert_eq!(app.requests, vec![Request::Copy("note".into())]);
    assert_eq!(app.field_text(FieldId::Note), "Fresh ");

    // Ctrl+A followed by Backspace clears the note.
    key(&mut app, Key::Command('a'));
    key(&mut app, Key::Backspace);
    assert_eq!(app.field_text(FieldId::Note), "");
    key(&mut app, Key::Enter);

    // Single-line fields also support mouse drag selection and Ctrl+A replacement.
    app.go(Screen::Edit(id));
    draw(&mut app);
    let title_zone = app.zones.iter().find(|z| z.action == Action::Focus(FieldId::Title)).unwrap().area;
    press(&mut app, &Action::Focus(FieldId::Title));
    draw(&mut app);
    app.input(Input::Move(title_zone.x + 2.0, title_zone.y + title_zone.h * 0.5));
    app.input(Input::Press);
    app.input(Input::Move(title_zone.x + title_zone.w - 2.0, title_zone.y + title_zone.h * 0.5));
    app.input(Input::Release);
    assert!(app.fields.get(&FieldId::Title).and_then(Field::selected_text).is_some());
    key(&mut app, Key::Command('a'));
    app.input(Input::Text("Renamed Book".into()));
    assert_eq!(app.field_text(FieldId::Title), "Renamed Book");
}
