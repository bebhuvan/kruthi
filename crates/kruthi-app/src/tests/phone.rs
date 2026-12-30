//! The app on a phone, used with a finger.

use super::*;
use crate::app::phone::{Insets, Touch};

const WIDTH: u16 = 411;
const HEIGHT: u16 = 914;

fn draw(app: &mut App) -> Pixmap {
    draw_at(app, WIDTH, HEIGHT)
}

fn tap(app: &mut App, x: f32, y: f32) {
    draw(app);
    app.touch(Touch::Down, x, y, 0.0);
    app.touch(Touch::Up, x, y, 0.05);
    draw(app);
}

/// Move a finger evenly, and lift it.
fn swipe(app: &mut App, (x, y): (f32, f32), (to_x, to_y): (f32, f32), seconds: f32) {
    draw(app);
    app.touch(Touch::Down, x, y, 0.0);
    for i in 1..=10 {
        let part = i as f32 / 10.0;
        app.touch(Touch::Move, x + (to_x - x) * part, y + (to_y - y) * part, part * seconds);
    }
    app.touch(Touch::Up, to_x, to_y, seconds);
    draw(app);
}

/// The middle of the place that does something.
fn place_of(app: &App, is_it: impl Fn(&crate::app::Action) -> bool) -> (f32, f32) {
    let zone = app.zones.iter().rev().find(|z| is_it(&z.action)).expect("it is on the screen");
    (zone.area.x + zone.area.w * 0.5, zone.area.y + zone.area.h * 0.5)
}

fn open(home: &Home) -> App {
    let mut app = home.open();
    app.set_insets(Insets { top: 24.0, bottom: 24.0, keyboard: 0.0 });
    draw(&mut app);
    app
}

fn receive(app: &mut App, files: Vec<PathBuf>) {
    app.receive(files);
    while app.is_importing() {
        assert!(app.wait_for_work(), "the import did not finish");
    }
    draw(app);
}

/// Open the only book on its first page.
fn read(home: &Home) -> App {
    let mut app = open(home);
    receive(&mut app, vec![home.long_book()]);
    assert_eq!(app.screen(), &Screen::Reading, "one book is opened at once");
    app
}

#[test]
fn a_shelf_is_named_with_the_keyboard() {
    use crate::app::Action;
    let home = Home::new("phone-shelf");
    let mut app = open(&home);
    receive(&mut app, vec![home.book(), home.long_book()]);
    assert_eq!(app.screen(), &Screen::Arrivals);
    // A new book can be read before it has a shelf.
    let (x, y) = place_of(&app, |a| matches!(a, Action::Read { .. }));
    tap(&mut app, x, y);
    assert_eq!(app.screen(), &Screen::Reading);
    app.back();
    app.go(Screen::Arrivals);
    draw(&mut app);
    let (x, y) = place_of(&app, |a| *a == Action::NameShelf);
    tap(&mut app, x, y);
    assert_eq!(app.typing(), Some(("shelf", "")));
    // The caret is counted as Java counts, where this smile is two.
    app.set_typed("ಕನ್ನಡ 🙂!", 8);
    let field = &app.fields[&crate::app::FieldId::ShelfName];
    assert_eq!(&field.text[field.caret..], "!");
    app.finish_typing();
    assert_eq!(app.typing(), None);
    assert!(app.lib.rows().iter().any(|r| r.name == "ಕನ್ನಡ 🙂!"));
    assert!(app.back());
    assert_eq!(app.screen(), &Screen::Shelves);
    assert!(!app.back(), "the system goes on from here");
}

#[test]
fn pages_turn_by_touching_and_by_pulling() {
    let home = Home::new("phone-pages");
    let mut app = read(&home);
    assert_eq!(app.reading_at(), Some((0, 0)));
    tap(&mut app, 400.0, 500.0);
    assert_eq!(app.reading_at(), Some((0, 1)));
    swipe(&mut app, (350.0, 500.0), (60.0, 510.0), 0.2);
    assert_eq!(app.reading_at(), Some((0, 2)));
    swipe(&mut app, (60.0, 500.0), (350.0, 510.0), 0.2);
    assert_eq!(app.reading_at(), Some((0, 1)));
    // Pulled a little and slowly, the page goes back to where it was.
    swipe(&mut app, (350.0, 500.0), (300.0, 500.0), 2.0);
    assert_eq!(app.reading_at(), Some((0, 1)));
    // Up and down does nothing.
    swipe(&mut app, (200.0, 700.0), (210.0, 200.0), 0.2);
    assert_eq!(app.reading_at(), Some((0, 1)));
    tap(&mut app, 10.0, 500.0);
    tap(&mut app, 10.0, 500.0);
    swipe(&mut app, (60.0, 500.0), (350.0, 510.0), 0.2);
    assert_eq!(app.reading_at(), Some((0, 0)), "there is nothing before the first page");
}

#[test]
fn going_back_closes_one_thing_at_a_time() {
    use crate::app::Action;
    use crate::reader::Panel;
    let home = Home::new("phone-back");
    let mut app = read(&home);
    assert!(app.is_reading());
    tap(&mut app, 205.0, 450.0);
    assert!(!app.is_reading(), "the buttons are shown");
    let (x, y) = place_of(&app, |a| *a == Action::Panel(Panel::Type));
    tap(&mut app, x, y);
    assert!(app.has_panel());
    app.back();
    assert!(!app.has_panel());
    assert_eq!(app.screen(), &Screen::Reading);
    app.back();
    assert!(matches!(app.screen(), Screen::Book(_)));
    app.back();
    assert_eq!(app.screen(), &Screen::Shelves);
}

#[test]
fn a_finished_book_is_turned_round_with_a_finger() {
    use crate::app::Action;
    let home = Home::new("phone-finished");
    let mut app = read(&home);
    let id = app.lib.books[0].id.clone();
    swipe(&mut app, (330.0, 400.0), (60.0, 400.0), 0.2);
    app.back();
    draw(&mut app);
    let (x, y) = place_of(&app, |a| *a == Action::MarkFinished(id.clone()));
    tap(&mut app, x, y);
    app.go(Screen::Shelves);
    draw(&mut app);
    for action in [Action::TurnRound(id.clone()), Action::OpenBook(id.clone())] {
        assert_eq!(app.screen(), &Screen::Shelves);
        let (x, y) = place_of(&app, |a| *a == action);
        tap(&mut app, x, y);
    }
    assert_eq!(app.screen(), &Screen::Book(id));
}

#[test]
fn a_thrown_list_comes_to_rest_inside_its_ends() {
    use crate::app::ScrollId;
    let home = Home::new("phone-scroll");
    let mut app = read(&home);
    app.back();
    app.back();
    // Short enough that the only shelf does not fit.
    let draw = |app: &mut App| draw_at(app, WIDTH, 420);
    draw(&mut app);
    for (from, to) in [(380.0, 20.0), (20.0, 400.0)] {
        app.touch(Touch::Down, 200.0, from, 0.0);
        app.touch(Touch::Move, 200.0, (from + to) * 0.5, 0.02);
        app.touch(Touch::Up, 200.0, to, 0.04);
        draw(&mut app);
        let (at, target) = app.scroll_of(&ScrollId::Shelves);
        assert_eq!(at, target);
        assert_eq!(at > 0.0, from > to, "{at}");
    }
}

#[test]
fn every_screen_can_be_drawn_on_any_phone() {
    let home = Home::new("phone-sizes");
    let mut app = read(&home);
    let id = app.lib.books[0].id.clone();
    let shelf = app.engine.create_shelf("Winter").unwrap().id;
    app.reload();
    let screens = [
        Screen::Reading,
        Screen::Shelves,
        Screen::Shelf(ShelfKind::Now),
        Screen::Shelf(ShelfKind::Named(shelf)),
        Screen::Book(id.clone()),
        Screen::All,
        Screen::Settings,
        Screen::Add,
        Screen::Arrivals,
        Screen::Edit(id.clone()),
        Screen::Removed(id),
    ];
    for screen in screens {
        app.go(screen);
        for (w, h) in [(1, 1), (240, 320), (320, 480), (360, 200), (599, 1100), (411, 914)] {
            for keyboard in [0.0, 300.0] {
                app.set_insets(Insets { top: 48.0, bottom: 48.0, keyboard });
                draw_at(&mut app, w, h);
            }
        }
    }
}

#[test]
fn settings_are_changed_from_a_book_and_lead_back_to_it() {
    use crate::app::Action;
    use crate::reader::Panel;
    use crate::settings::{Choice, Paper, Size};
    let home = Home::new("phone-settings");
    let mut app = read(&home);
    tap(&mut app, 205.0, 450.0);
    for action in [
        Action::Panel(Panel::Type),
        Action::OpenSettings,
        Action::Choose(Choice::Size(Size::Large)),
        Action::Choose(Choice::Paper(Paper::Night)),
    ] {
        if action == Action::Choose(Choice::Paper(Paper::Night)) {
            app.scroll_from(crate::app::ScrollId::Settings, 400.0);
            draw(&mut app);
        }
        let (x, y) = place_of(&app, |a| *a == action);
        tap(&mut app, x, y);
    }
    assert_eq!(app.screen(), &Screen::Settings);
    assert_eq!((app.settings.size, app.settings.paper), (Size::Large, Paper::Night));
    assert!(app.is_dark(), "the sample has the paper of the book");
    app.back();
    draw(&mut app);
    assert_eq!(app.screen(), &Screen::Reading);
}

#[test]
fn a_book_from_another_app_replaces_the_one_being_read() {
    let home = Home::new("phone-replace");
    let mut app = read(&home);
    let first = app.lib.books[0].id.clone();
    receive(&mut app, vec![home.book()]);
    assert_eq!(app.screen(), &Screen::Reading);
    assert_ne!(app.reader.as_ref().unwrap().book_id, first);
}

/// Rest a finger on a place until it marks the word there, and move it on.
fn hold(app: &mut App, (x, y): (f32, f32), to: (f32, f32)) {
    draw(app);
    app.touch(Touch::Down, x, y, 0.0);
    let start = std::time::Instant::now();
    while !app.take_caught_word() {
        assert!(start.elapsed().as_secs() < 5, "no word was caught");
        let due = app.wake_at().expect("it waits for the finger");
        std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
        app.tick();
    }
    app.touch(Touch::Move, to.0, to.1, 0.6);
    app.touch(Touch::Up, to.0, to.1, 0.7);
    draw(app);
}

#[test]
fn a_word_is_marked_by_holding_it_and_a_note_is_written() {
    use crate::app::{Action, FieldId};
    use crate::settings::Colour;
    let home = Home::new("phone-marks");
    let mut app = read(&home);
    tap(&mut app, 380.0, 400.0);
    let page = app.reading_at();
    hold(&mut app, (120.0, 800.0), (260.0, 800.0));
    assert!(!app.take_caught_word(), "it is felt once");
    // The marked words moved up, clear of what can be done with them.
    let (_, top) = place_of(&app, |a| matches!(a, Action::Mark(Colour::Pink)));
    assert!(app.phone.raised > 0.0 && 800.0 - app.phone.raised < top);
    let (x, y) = place_of(&app, |a| matches!(a, Action::WriteOnPassage));
    tap(&mut app, x, y);
    assert_eq!(app.typing(), Some(("note", "")));
    app.set_typed("ಕಡಲು, the sea", 13);
    let (x, y) = place_of(&app, |a| matches!(a, Action::Focus(FieldId::Note)));
    tap(&mut app, x, y);
    assert!(app.take_caret().is_some());
    assert_eq!(app.typing().map(|t| t.0), Some("note"), "touching the note goes on writing");
    app.finish_typing();
    draw(&mut app);
    assert_eq!(app.typing(), None);
    assert_eq!(app.phone.raised, 0.0);
    assert_eq!(app.reading_at(), page, "nothing turned the page");

    // Its star opens it again, and going back closes it before the book.
    tap(&mut app, 400.0, 800.0);
    place_of(&app, |a| matches!(a, Action::RemoveMark));
    assert!(app.back());
    assert_eq!(app.screen(), &Screen::Reading);
    assert!(app.back());

    app.go(Screen::Shelves);
    draw(&mut app);
    let (x, y) = place_of(&app, |a| matches!(a, Action::Go(Screen::Notes)));
    tap(&mut app, x, y);
    assert_eq!(app.typing(), None, "the keyboard waits until it is asked for");
    let (x, y) = place_of(&app, |a| matches!(a, Action::OpenMark { .. }));
    tap(&mut app, x, y);
    assert_eq!(app.screen(), &Screen::Reading);
    assert!(app.back());
    assert_eq!(app.screen(), &Screen::Notes);
}

#[test]
fn the_type_panel_cuts_no_line_in_half() {
    use crate::app::Action;
    use crate::reader::Panel;
    let home = Home::new("phone-panel");
    let mut app = read(&home);
    for _ in 0..4 {
        swipe(&mut app, (330.0, 400.0), (60.0, 400.0), 0.2);
        let whole = draw(&mut app);
        app.do_action(Action::Panel(Panel::Type), None);
        let covered = draw(&mut app);
        app.do_action(Action::Panel(Panel::Type), None);
        let width = whole.width() as usize;
        let is_blank = |frame: &vello_cpu::Pixmap, row: usize| {
            let row = &frame.data()[row * width..(row + 1) * width];
            row.iter().all(|p| *p == row[0])
        };
        // From above the panel up to the last line that is still shown.
        let panel = whole.height() as usize - 24 - 368 - 16;
        let last = (100..panel - 2).rev().find(|&row| !is_blank(&covered, row));
        let last = last.expect("some of the page is still shown");
        assert!(is_blank(&whole, last + 1), "a line is cut at {last}");
    }
}

/// Draw a finger along, and lift it after a rest.
fn slide(app: &mut App, (x, y): (f32, f32), (to_x, to_y): (f32, f32)) {
    draw(app);
    app.touch(Touch::Down, x, y, 0.0);
    for i in 1..=10 {
        let part = i as f32 / 10.0;
        app.touch(Touch::Move, x + (to_x - x) * part, y + (to_y - y) * part, part);
    }
}

#[test]
fn the_line_at_the_foot_leads_through_the_book_and_back() {
    use crate::app::Action;
    let home = Home::new("phone-seek");
    let mut app = read(&home);
    app.phone.has_buttons = true;
    // Counting pages waits until the window has kept its size for a moment.
    for _ in 0..100 {
        draw(&mut app);
        if !app.tracks.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
        app.tick();
    }
    assert!(!app.tracks.is_empty(), "the pages were not counted");
    let start = app.reading_at();
    let line = app.tracks[0].0;
    let y = line.y + 20.0;
    slide(&mut app, (line.x, y), (line.x + line.w * 0.5, y));
    // The page waits until the finger is lifted.
    assert_eq!(app.reading_at(), start);
    app.touch(Touch::Up, line.x + line.w * 0.5, y, 1.2);
    draw(&mut app);
    let middle = app.reading_at();
    assert_ne!(middle, start);

    let (x, y) = place_of(&app, |a| *a == Action::GoBack);
    tap(&mut app, x, y);
    assert_eq!(app.reading_at(), start);
    // Touching the line leads there at once.
    tap(&mut app, line.x + line.w * 0.5, line.y + 20.0);
    assert_eq!(app.reading_at(), middle);
}

#[test]
fn the_panel_is_worked_with_a_finger() {
    use crate::app::Action;
    use crate::reader::Panel;
    let home = Home::new("phone-sheet");
    let mut app = read(&home);
    app.do_action(Action::Panel(Panel::Type), None);
    draw(&mut app);
    let line = app.tracks[0].0;
    let y = line.y + line.h * 0.5;
    slide(&mut app, (line.x + line.w * 0.43, y), (line.x + line.w, y));
    app.touch(Touch::Up, line.x + line.w, y, 1.2);
    assert_eq!(app.settings.size, Size::Huge);
    assert!(app.has_panel());

    // Pulled a little it comes back, and pulled further it goes.
    let top = f32::from(HEIGHT) - 24.0 - 368.0 + 10.0;
    for (by, stays) in [(30.0, true), (160.0, false)] {
        slide(&mut app, (200.0, top), (200.0, top + by));
        app.touch(Touch::Up, 200.0, top + by, 1.2);
        draw(&mut app);
        assert_eq!(app.has_panel(), stays);
    }
}

#[test]
fn lines_of_a_few_large_words_have_no_holes() {
    use kruthi_core::TextAlign;
    let home = Home::new("phone-holes");
    let mut app = read(&home);
    for (size, align) in [(Size::Medium, TextAlign::Justify), (Size::Huge, TextAlign::Left)] {
        app.choose(Choice::Size(size));
        draw(&mut app);
        assert_eq!(app.phone_sheet().style.text_align, Some(align));
    }
}

#[test]
fn words_are_found_with_a_finger() {
    use crate::app::Action;
    let home = Home::new("phone-find");
    let mut app = read(&home);
    tap(&mut app, 200.0, 450.0);
    let (x, y) = place_of(&app, |a| *a == Action::Panel(crate::reader::Panel::Find));
    tap(&mut app, x, y);
    assert_eq!(app.typing(), Some(("find in book", "")));
    wait_for_text(&mut app);
    app.set_insets(Insets { top: 24.0, bottom: 24.0, keyboard: 300.0 });
    app.set_typed("the", 3);
    draw(&mut app);
    // Pulling the list puts the keyboard away, and the list stays.
    swipe(&mut app, (200.0, 500.0), (200.0, 300.0), 0.5);
    assert_eq!(app.typing(), None);
    assert!(app.is_finding());
    let (x, y) = place_of(&app, |a| matches!(a, Action::GoToFound(_)));
    tap(&mut app, x, y);
    assert!(!app.is_finding(), "the page has the whole screen");
    assert!(app.reader.as_ref().unwrap().hit.is_some());
    assert!(app.back());
    assert_ne!(app.screen(), &Screen::Reading);
}

#[test]
fn a_ribbon_marks_a_page() {
    use crate::app::Action;
    let home = Home::new("phone-ribbon");
    let mut app = read(&home);
    tap(&mut app, 400.0, 500.0);
    let id = app.lib.books[0].id.clone();
    tap(&mut app, 200.0, 450.0);
    let ribbon = place_of(&app, |a| *a == Action::ToggleBookmark);
    tap(&mut app, ribbon.0, ribbon.1);
    assert_eq!(app.engine.list_bookmarks(&id).unwrap().len(), 1);
    let place = app.reader.as_ref().unwrap().place;
    tap(&mut app, 200.0, 450.0);
    tap(&mut app, 400.0, 500.0);
    tap(&mut app, 200.0, 450.0);
    let (x, y) = place_of(&app, |a| *a == Action::Panel(crate::reader::Panel::Contents));
    tap(&mut app, x, y);
    let (x, y) = place_of(&app, |a| *a == Action::GoToBookmark(0));
    tap(&mut app, x, y);
    assert_eq!(app.reader.as_ref().unwrap().place, place);
    assert!(!app.has_panel());
}

#[test]
fn a_screen_reader_turns_one_page_at_a_time() {
    for (width, height) in [(360, 800), (411, 914), (430, 932)] {
        let home = Home::new(&format!("phone-described-{width}"));
        let mut app = read(&home);
        app.set_described(true);
        app.go_to((1, 0), false);
        for has_buttons in [false, true] {
            for (name, by) in [("Next page", 1), ("Next page", 1), ("Previous page", -1)] {
                app.phone.has_buttons = has_buttons;
                draw_at(&mut app, width, height);
                let page = |app: &App| match app.reader.as_ref().unwrap().at {
                    crate::reader::Leaf::Page { chapter: 1, page } => page as i32,
                    at => panic!("{at:?}"),
                };
                let before = page(&app);
                let id = app.describe().nodes.iter().find(|n| n.name == name).unwrap().id;
                app.press_node(id);
                draw_at(&mut app, width, height);
                assert_eq!(page(&app), before + by, "{name}, buttons: {has_buttons}");
            }
        }
    }
}

#[test]
fn a_shelf_is_managed_on_a_phone() {
    use crate::app::Action;
    let home = Home::new("phone-shelf-manage");
    let mut app = read(&home);
    let book_id = app.lib.books[0].id.clone();
    app.back();
    app.back();
    assert_eq!(app.screen(), &Screen::Shelves);
    draw(&mut app);

    // Create a shelf directly from Shelves on a phone.
    let (x, y) = place_of(&app, |a| *a == Action::NameShelf);
    tap(&mut app, x, y);
    app.set_typed("Poems", 5);
    app.finish_typing();
    assert_eq!(app.lib.shelves.len(), 1);
    let shelf_id = app.lib.shelves[0].id.clone();
    app.do_action(Action::MoveTo { book_id: book_id.clone(), shelf_id: Some(shelf_id.clone()) }, None);
    draw(&mut app);

    // Open the shelf page, rename it, remove it while the book is being read, and undo.
    let (x, y) = place_of(&app, |a| *a == Action::Go(Screen::Shelf(ShelfKind::Named(shelf_id.clone()))));
    tap(&mut app, x, y);
    assert_eq!(app.screen(), &Screen::Shelf(ShelfKind::Named(shelf_id.clone())));
    let (x, y) = place_of(&app, |a| *a == Action::NameShelf);
    tap(&mut app, x, y);
    app.set_typed("Verse", 5);
    let (x, y) = place_of(&app, |a| *a == Action::KeepShelf);
    tap(&mut app, x, y);
    assert_eq!(app.lib.shelves[0].name, "Verse");

    let (x, y) = place_of(&app, |a| *a == Action::RemoveShelf(shelf_id.clone()));
    tap(&mut app, x, y);
    assert_eq!(app.screen(), &Screen::Shelves);
    assert!(app.lib.shelves.is_empty());
    let (x, y) = place_of(&app, |a| *a == Action::UndoRemoveShelf);
    tap(&mut app, x, y);
    assert_eq!(app.lib.shelves[0].name, "Verse");
    assert_eq!(
        app.lib.get(&book_id).unwrap().card.shelf_id.as_deref(),
        Some(app.lib.shelves[0].id.as_str())
    );
}

#[test]
fn the_first_page_after_a_cover_is_remembered_on_a_phone() {
    let home = Home::new("phone-first-page");
    let mut app = read(&home);
    let id = app.lib.books[0].id.clone();
    app.back();
    let mut picture = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(200, 300).write_to(&mut picture, image::ImageFormat::Png).unwrap();
    app.choose_cover(&id, &home.write("cover.png", &picture.into_inner()));
    while app.lib.books[0].chosen_cover.is_none() {
        assert!(app.wait_for_work());
    }
    app.open_reader(&id, true);
    draw(&mut app);
    assert_eq!(app.reading_at(), None, "starts on the cover");
    assert!(app.is_book_open());
    tap(&mut app, 400.0, 500.0);
    assert_eq!(app.reading_at(), Some((0, 0)), "first page of text");
    app.finish();
    drop(app);

    let mut reopened = home.open();
    reopened.resume();
    reopened.set_insets(Insets { top: 24.0, bottom: 24.0, keyboard: 0.0 });
    draw(&mut reopened);
    assert!(reopened.is_book_open());
    assert_eq!(reopened.reading_at(), Some((0, 0)));
}

#[test]
fn an_android_tablet_turns_pages_holds_words_and_hides_folder_buttons() {
    use crate::app::Action;
    let home = Home::new("android-tablet");
    let mut app = home.open();
    app.can_drop = false;
    app.has_folders = false;
    app.set_insets(Insets { top: 36.0, bottom: 24.0, keyboard: 0.0 });
    draw_at(&mut app, 768, 1024);
    assert!(!app.is_phone());
    assert!(app.zones.iter().any(|z| z.action == Action::Request(crate::app::Request::PickFiles)));
    assert!(!app.zones.iter().any(|z| z.action == Action::Request(crate::app::Request::PickFolder)));

    app.do_action(Action::OpenSettings, None);
    draw_at(&mut app, 768, 1024);
    assert!(!app.zones.iter().any(|z| matches!(z.action, Action::Request(crate::app::Request::OpenFolder(_)))));

    receive(&mut app, vec![home.long_book()]);
    draw_at(&mut app, 768, 1024);
    assert_eq!(app.screen(), &Screen::Reading);
    let before = app.reading_at();
    app.touch(Touch::Down, 680.0, 500.0, 0.0);
    for i in 1..=10 {
        let part = i as f32 / 10.0;
        app.touch(Touch::Move, 680.0 - 540.0 * part, 500.0, part * 0.2);
    }
    app.touch(Touch::Up, 140.0, 500.0, 0.2);
    draw_at(&mut app, 768, 1024);
    assert!(app.reading_at() > before, "tablet swipe turns the page");

    // Holding a word on an Android tablet selects it and opens tools.
    app.touch(Touch::Down, 220.0, 320.0, 0.0);
    let start = std::time::Instant::now();
    while !app.take_caught_word() {
        assert!(start.elapsed().as_secs() < 5, "tablet word hold timed out");
        let due = app.wake_at().expect("tablet waits for word hold");
        std::thread::sleep(due.saturating_duration_since(std::time::Instant::now()));
        app.tick();
    }
    app.touch(Touch::Up, 220.0, 320.0, 0.5);
    draw_at(&mut app, 768, 1024);
    assert!(app.zones.iter().any(|z| z.action == Action::CopyPassage));
}

#[test]
fn going_back_remembers_where_a_book_came_from_and_wrong_dictionary_keeps_book_open() {
    use crate::app::Action;
    let home = Home::new("phone-origins");
    let mut app = open(&home);
    receive(&mut app, vec![home.book(), home.long_book()]);
    let unread_id = app.lib.books[0].id.clone();
    let read_id = app.lib.books[1].id.clone();
    app.open_reader(&read_id, false);
    draw(&mut app);

    // Choosing a non-dictionary file for Meaning keeps the open book open with a friendly notice.
    let not_dict = home.write("wrong.txt", b"not a dictionary");
    app.add_dictionary(not_dict);
    assert_eq!(app.screen(), &Screen::Reading);
    assert!(app.notice.as_deref().is_some_and(|n| n.contains("not a dictionary")));

    app.go(Screen::Shelves);
    draw(&mut app);
    assert_eq!(app.screen(), &Screen::Shelves);

    // Pressing New shelf on Shelves allows Android Back to cancel naming instead of exiting.
    let (x, y) = place_of(&app, |a| *a == Action::NameShelf);
    tap(&mut app, x, y);
    assert!(app.can_go_back());
    assert!(app.back());
    assert_eq!(app.screen(), &Screen::Shelves);
    assert_eq!(app.typing(), None);

    // Opening a book from a shelf page returns to that shelf page on Back.
    let shelf = app.engine.create_shelf("Classics").unwrap();
    app.do_action(Action::MoveTo { book_id: unread_id.clone(), shelf_id: Some(shelf.id.clone()) }, None);
    app.go(Screen::Shelf(ShelfKind::Named(shelf.id.clone())));
    draw(&mut app);
    let (x, y) = place_of(&app, |a| *a == Action::OpenBook(unread_id.clone()));
    tap(&mut app, x, y);
    assert_eq!(app.screen(), &Screen::Book(unread_id));
    assert!(app.back());
    assert_eq!(app.screen(), &Screen::Shelf(ShelfKind::Named(shelf.id)));
}

#[test]
fn compact_phones_fit_mark_tools_and_arrivals_choices() {
    use crate::app::Action;
    let home = Home::new("compact-phones");
    let mut app = open(&home);
    receive(&mut app, vec![home.book(), home.long_book()]);
    assert_eq!(app.screen(), &Screen::Arrivals);
    for (w, h) in [(320, 568), (360, 640)] {
        draw_at(&mut app, w, h);
        let new_shelf = app.zones.iter().find(|z| z.action == Action::NameShelf).unwrap().area;
        assert!(new_shelf.h >= 24.0 && new_shelf.y < f32::from(h), "{w}x{h}: {new_shelf:?}");
    }

    let id = app.lib.books[0].id.clone();
    app.open_reader(&id, true);
    let mark = app.engine.create_highlight_from_range(&id, 0, 0, 10, "yellow").unwrap();
    app.engine.update_highlight_note(&mark.id, "Short note").unwrap();
    app.close_reader();
    app.open_reader(&id, true);
    for (w, h) in [(320, 568), (360, 640)] {
        draw_at(&mut app, w, h);
        app.open_mark(&mark.id);
        draw_at(&mut app, w, h);
        let remove = app.zones.iter().find(|z| z.action == Action::RemoveMark).unwrap().area;
        assert!(remove.x + remove.w <= f32::from(w) + 2.0, "{w}x{h}: {remove:?}");
    }
}

#[test]
fn bottom_highlights_on_pages_with_paragraphs_stay_visible_above_the_picker() {
    let home = Home::new("bottom-highlight-visible");
    let mut app = open(&home);
    app.set_insets(Insets { top: 32.0, bottom: 24.0, keyboard: 0.0 });
    receive(&mut app, vec![home.long_book()]);
    assert_eq!(app.screen(), &Screen::Reading);

    // Check across several pages with paragraph gaps that highlighting the very bottom words of the
    // page always raises the page far enough that `last_whole_line` keeps the passage visible.
    for page_index in [0_u32, 1, 2] {
        app.close_what_covers_the_page();
        app.reader.as_mut().unwrap().at = crate::reader::Leaf::Page { chapter: 0, page: page_index };
        draw_at(&mut app, 384, 854);
        let id = app.lib.books[0].id.clone();
        let sheet = app.sheet();
        let content = app.engine.get_page(&id, 0, page_index, sheet.viewport).unwrap();
        let end = content.char_offset_end.saturating_sub(1);
        let start = end.saturating_sub(18);
        let mark = app.engine.create_highlight_from_range(&id, 0, start, end, "yellow").unwrap();
        app.close_reader();
        app.open_reader(&id, false);
        app.reader.as_mut().unwrap().at = crate::reader::Leaf::Page { chapter: 0, page: page_index };
        draw_at(&mut app, 384, 854);

        app.open_mark(&mark.id);
        draw_at(&mut app, 384, 854);
        assert!(app.phone.raised > 0.0, "page {page_index} was not raised");

        let swatch_top = app
            .zones
            .iter()
            .find(|z| z.action == Action::Mark(Colour::Green))
            .unwrap()
            .area
            .y;
        let raised_sheet = app.sheet();
        let rects = app
            .engine
            .passage_rects(&id, 0, page_index, raised_sheet.viewport, start, end)
            .unwrap();
        let last = rects.last().unwrap();
        let passage_bottom = raised_sheet.top + last.y + last.height;
        assert!(
            passage_bottom <= swatch_top - 8.0,
            "page {page_index}: passage bottom {passage_bottom} hidden by picker at {swatch_top}"
        );

        // Changing colour while raised updates the mark and keeps it visible above the swatches.
        let (gx, gy) = place_of(&app, |a| *a == Action::Mark(Colour::Green));
        app.touch(Touch::Down, gx, gy, 0.0);
        app.touch(Touch::Up, gx, gy, 0.05);
        draw_at(&mut app, 384, 854);
        assert_eq!(
            app.reader.as_ref().unwrap().marks.all.iter().find(|m| m.id == mark.id).unwrap().colour,
            Colour::Green
        );

        // Opening the note editor with the soft keyboard lifts the passage above the note sheet too.
        app.open_mark(&mark.id);
        draw_at(&mut app, 384, 854);
        let (nx, ny) = place_of(&app, |a| *a == Action::WriteOnPassage);
        app.touch(Touch::Down, nx, ny, 0.0);
        app.touch(Touch::Up, nx, ny, 0.05);
        app.set_insets(Insets { top: 32.0, bottom: 24.0, keyboard: 300.0 });
        draw_at(&mut app, 384, 854);
        let done_top = app
            .zones
            .iter()
            .find(|z| z.action == Action::FinishNote)
            .unwrap()
            .area
            .y;
        let note_sheet = app.sheet();
        let last = app
            .engine
            .passage_rects(&id, 0, page_index, note_sheet.viewport, start, end)
            .unwrap()
            .into_iter()
            .last()
            .unwrap();
        assert!(
            note_sheet.top + last.y + last.height <= done_top,
            "page {page_index}: passage hidden behind note editor ({} > {})",
            note_sheet.top + last.y + last.height,
            done_top
        );
        app.leave_field();
        app.set_insets(Insets { top: 32.0, bottom: 24.0, keyboard: 0.0 });
    }

    // Narrow single-page desktop windows also raise bottom highlights above the bottom mark bar.
    app.set_insets(Insets::default());
    app.close_what_covers_the_page();
    draw_at(&mut app, 760, 620);
    let id = app.lib.books[0].id.clone();
    let sheet = app.sheet();
    let crate::reader::Leaf::Page { chapter, page } = app.reader.as_ref().unwrap().at else {
        panic!("expected text page");
    };
    let content = app.engine.get_page(&id, chapter, page, sheet.viewport).unwrap();
    let end = content.char_offset_end.saturating_sub(1);
    let start = end.saturating_sub(18);
    let mark = app.engine.create_highlight_from_range(&id, chapter, start, end, "yellow").unwrap();
    app.engine.update_highlight_note(&mark.id, "A long note on the bottom line of a narrow desktop window that expands the bottom bar.").unwrap();
    app.close_reader();
    app.open_reader(&id, false);
    app.reader.as_mut().unwrap().at = crate::reader::Leaf::Page { chapter, page };
    draw_at(&mut app, 760, 620);
    app.open_mark(&mark.id);
    draw_at(&mut app, 760, 620);
    assert!(app.phone.raised > 0.0, "narrow desktop page should raise clear of bottom bar");
}
