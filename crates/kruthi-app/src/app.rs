//! What the app is showing, and what happens when the person does something.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kruthi_core::{BookCard, KruthiEngine, KruthiError};
use vello_cpu::Pixmap;

use crate::canvas::{font_set, Canvas, Face, Ink, Rect, Type};
use crate::covers::{self, Cover, PictureKey, Pictures, PLAIN};
use crate::library::{Folders, Library};
use crate::reader::{Leaf, Panel, Reader};
use crate::settings::{Palette, Paper, Settings, Size};
use crate::worker::{CountJob, Done, Refusal, Wake, Workers};

pub mod phone;

/// Space at both sides of the library.
pub(crate) const EDGE: f32 = 64.0;
/// Height of the row with the app's name and the main places.
pub(crate) const NAV: f32 = 84.0;
/// How long the window must keep its size before pages are counted for it.
const SETTLE: Duration = Duration::from_millis(250);
/// How many plain covers in a row have different colours.
const NEIGHBOURS: usize = 5;
/// Turning pages quickly saves the place once, at the end.
const SAVE_AFTER: Duration = Duration::from_millis(1500);

pub enum Input {
    Move(f32, f32),
    Leave,
    Press,
    Release,
    /// Movement of the content in logical pixels.
    Wheel { dx: f32, dy: f32, is_smooth: bool },
    Key(Key),
    Text(String),
    Drop(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Enter,
    Escape,
    Backspace,
    Delete,
    Tab,
    BackTab,
    /// Ctrl or Command with a letter.
    Command(char),
    FullScreen,
}

/// Something only the window can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    PickFiles,
    PickFolder,
    PickPicture(String),
    OpenAddress(String),
    ToggleFullScreen,
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Shelves,
    /// A row of [`Library::rows`], by name.
    Shelf(String),
    Book(String),
    All,
    Add,
    /// Books that have just arrived, waiting for a shelf.
    Arrivals,
    Edit(String),
    /// A book that was just removed.
    Removed(String),
    Reading,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Action {
    Go(Screen),
    AddBooks,
    Request(Request),
    OpenBook(String),
    /// The book this many places further along.
    Step(i32),
    Read { book_id: String, from_start: bool },
    SetCover(String, String),
    PutOn(String),
    NameShelf,
    KeepShelf,
    CancelShelf,
    UndoPut,
    MoveTo { book_id: String, shelf_id: Option<String> },
    RemoveShelf(String),
    Remove(String),
    Restore(String),
    Focus(FieldId),
    TurnBack,
    TurnOn,
    Close,
    GoBack,
    Panel(Panel),
    Face(Face),
    Size(Size),
    Paper(Paper),
    Contents(usize),
    GoTo(u32, u32),
    /// Swallows clicks on a surface that lies over others.
    Nothing,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Zone {
    pub area: Rect,
    pub action: Action,
    /// The cover to grow from, if this opens a book.
    pub cover: Option<Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FieldId {
    Find,
    ShelfName,
    Title,
    Author,
}

/// A line of text being typed.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Field {
    pub text: String,
    /// Byte position of the caret.
    pub caret: usize,
}

impl Field {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_string(), caret: text.len() }
    }

    fn insert(&mut self, text: &str) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if self.text.len() + text.len() <= 500 {
            self.text.insert_str(self.caret, &text);
            self.caret += text.len();
        }
    }

    fn before(&self) -> usize {
        self.text[..self.caret].char_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        self.text[self.caret..].chars().next().map_or(self.caret, |c| self.caret + c.len_utf8())
    }

    /// Returns `false` for a key that means nothing here.
    fn key(&mut self, key: Key) -> bool {
        match key {
            Key::Left => self.caret = self.before(),
            Key::Right => self.caret = self.after(),
            Key::Home => self.caret = 0,
            Key::End => self.caret = self.text.len(),
            Key::Backspace => {
                let from = self.before();
                self.text.replace_range(from..self.caret, "");
                self.caret = from;
            }
            Key::Delete => {
                let to = self.after();
                self.text.replace_range(self.caret..to, "");
            }
            _ => return false,
        }
        true
    }
}

/// A place in scrolling content, which follows its target smoothly.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Scroll {
    pub at: f32,
    pub target: f32,
}

impl Scroll {
    /// Move towards the target, no further than `limit`. Returns whether it still moves.
    fn step(&mut self, limit: f32, seconds: f32) -> bool {
        self.target = self.target.clamp(0.0, limit.max(0.0));
        self.at += (self.target - self.at) * (1.0 - (-seconds * 18.0).exp());
        if (self.target - self.at).abs() < 0.4 {
            self.at = self.target;
        }
        self.at != self.target
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ScrollId {
    Shelves,
    Row(String),
    Shelf(String),
    All,
    Arrivals,
    Choices,
    Contents,
    Edit,
}

/// What the last import brought.
#[derive(Debug, Clone, Default)]
pub(crate) struct Import {
    /// Files are still being read.
    pub is_running: bool,
    pub new: Vec<String>,
    pub known: Vec<String>,
    pub protected: usize,
    pub unreadable: Vec<String>,
    /// The shelf the books were put on.
    pub placed: Option<(String, String)>,
    /// Colours of the last plain covers, newest first.
    pub colours: Vec<usize>,
}

pub struct App {
    pub(crate) cv: Canvas,
    pub(crate) engine: KruthiEngine,
    pub(crate) folders: Folders,
    pub(crate) settings: Settings,
    pub(crate) lib: Library,
    workers: Workers,
    pub(crate) pictures: Pictures,

    pub(crate) screen: Screen,
    /// The book last looked at.
    pub(crate) current: Option<String>,
    pub(crate) reader: Option<Reader>,
    pub(crate) import: Import,
    /// Something went wrong, in words for the person.
    pub(crate) notice: Option<String>,
    /// Files can be dropped on the window. Not every system can.
    pub can_drop: bool,
    /// Things for the window to do.
    pub requests: Vec<Request>,

    pub(crate) zones: Vec<Zone>,
    pub(crate) mouse: Option<(f32, f32)>,
    pressed: Option<Action>,
    /// The button chosen with the Tab key.
    chosen: Option<Action>,
    pub(crate) field: Option<FieldId>,
    pub(crate) fields: HashMap<FieldId, Field>,
    scrolls: HashMap<ScrollId, Scroll>,
    /// Scrolling areas on screen, and whether they move sideways.
    scroll_areas: Vec<(Rect, ScrollId, bool)>,

    /// When the cover started to grow, and from where.
    pub(crate) growth: Option<(Instant, Rect)>,
    last_frame: Instant,
    pub(crate) seconds: f32,
    /// Something is moving, so another frame is needed right away.
    pub(crate) is_moving: bool,
    /// The mouse is on a link in a book.
    pub(crate) is_over_link: bool,
    size: (u16, u16, f32),
    resized_at: Instant,
    pub(crate) phone: phone::Phone,

    /// Pages of each chapter and of the reading position, by [`CountJob::key`].
    pub(crate) counts: HashMap<String, (Vec<u32>, Option<u32>)>,
    counts_asked: HashSet<String>,
    counts_wanted: Vec<CountJob>,
}

impl App {
    pub fn new(folders: Folders, wake: Wake) -> Result<Self, KruthiError> {
        let engine = KruthiEngine::open(&folders.database().to_string_lossy())?;
        let lib = Library::load(&engine, &folders)?;
        let settings = Settings::load(&folders.settings());
        let now = Instant::now();
        Ok(Self {
            cv: Canvas::default(),
            engine: engine.with_fonts(font_set()),
            workers: Workers::start(&folders, wake),
            settings,
            screen: if lib.books.is_empty() { Screen::Add } else { Screen::Shelves },
            lib,
            folders,
            pictures: Pictures::default(),
            current: None,
            reader: None,
            import: Import::default(),
            notice: None,
            can_drop: true,
            requests: Vec::new(),
            zones: Vec::new(),
            mouse: None,
            pressed: None,
            chosen: None,
            field: None,
            fields: HashMap::new(),
            scrolls: HashMap::new(),
            scroll_areas: Vec::new(),
            growth: None,
            last_frame: now,
            seconds: 0.0,
            is_moving: false,
            is_over_link: false,
            size: (0, 0, 1.0),
            resized_at: now - SETTLE,
            phone: phone::Phone::default(),
            counts: HashMap::new(),
            counts_asked: HashSet::new(),
            counts_wanted: Vec::new(),
        })
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Add books from files or folders.
    pub fn add(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if !self.import.is_running {
            let colours = self.lib.recent_colours(NEIGHBOURS);
            self.import = Import { is_running: true, colours, ..Import::default() };
        }
        self.workers.import(paths);
    }

    // ── Frames ───────────────────────────────────────────────────────────────

    /// Draw the whole window. Returns whether another frame should follow at once.
    pub fn draw(&mut self, target: &mut Pixmap, scale: f32) -> bool {
        let now = Instant::now();
        // After a pause, movement starts with a small step.
        self.seconds = now.duration_since(self.last_frame).as_secs_f32().min(0.034);
        self.last_frame = now;
        let size = (target.width(), target.height(), scale);
        if self.size != size {
            self.size = size;
            self.resized_at = now;
        }
        self.is_moving = false;
        self.zones.clear();
        self.scroll_areas.clear();
        self.counts_wanted.clear();
        self.cv.begin(size.0, size.1, scale);
        let whole = self.cv.clip();
        let palette = self.palette();
        self.cv.fill(whole, palette.page);
        self.fling();
        match self.screen.clone() {
            _ if self.is_phone() => self.draw_phone(),
            Screen::Shelves => self.draw_shelves(),
            Screen::Shelf(name) => self.draw_shelf(&name),
            Screen::Book(id) => self.draw_book(&id),
            Screen::All => self.draw_all(),
            Screen::Add => self.draw_add(),
            Screen::Arrivals => self.draw_arrivals(),
            Screen::Edit(id) => self.draw_edit(&id),
            Screen::Removed(id) => self.draw_removed(&id),
            Screen::Reading => self.draw_reading(),
        }
        self.draw_chosen(palette.ink);
        self.cv.finish(target);
        for key in std::mem::take(&mut self.pictures.wanted) {
            self.workers.picture(key);
        }
        self.ask_for_counts(now);
        self.is_moving
    }

    /// The colours of the screen. Only pages take the colour of the chosen paper.
    pub(crate) fn palette(&self) -> Palette {
        let paper = if self.screen == Screen::Reading { self.settings.paper } else { Paper::White };
        paper.palette()
    }

    /// When to call [`Self::tick`], if nothing else happens before.
    pub fn wake_at(&self) -> Option<Instant> {
        let settle = (!self.counts_wanted.is_empty()).then(|| self.resized_at + SETTLE);
        let save = self.reader.as_ref().and_then(|r| r.moved_at).map(|at| at + SAVE_AFTER);
        settle.into_iter().chain(save).min()
    }

    /// Take in finished work. Returns whether the window needs to be drawn again.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        while let Some(done) = self.workers.next() {
            self.take_in(done);
            changed = true;
        }
        let now = Instant::now();
        self.ask_for_counts(now);
        let is_due = |r: &Reader| r.moved_at.is_some_and(|at| at + SAVE_AFTER <= now);
        if self.reader.as_ref().is_some_and(is_due) {
            self.save_place();
        }
        changed
    }

    /// Wait for the next piece of work to finish. For tests.
    pub fn wait_for_work(&mut self) -> bool {
        let Some(done) = self.workers.wait() else { return false };
        self.take_in(done);
        true
    }

    fn take_in(&mut self, done: Done) {
        match done {
            Done::Picture(key, picture) => self.pictures.put(key, picture),
            Done::Counted { key, pages, page } => {
                self.counts.insert(key, (pages, page));
            }
            Done::Arrived { name, result: Err(refusal) } => match refusal {
                Refusal::CopyProtected => self.import.protected += 1,
                Refusal::Unreadable => self.import.unreadable.push(name),
            },
            Done::Arrived { name, result: Ok(arrival) } => {
                let known = |lib: &Library, id: &str| lib.index(id).is_some();
                match self.engine.open_book(&arrival.file.to_string_lossy()) {
                    Ok(summary) => {
                        let id = summary.book_id;
                        self.engine.close_book(&id);
                        if id != arrival.id {
                            // A new edition of a book that is known by another name.
                            let from = self.folders.cover_file(&arrival.id);
                            let _ = std::fs::copy(from, self.folders.cover_file(&id));
                        }
                        if known(&self.lib, &id) || self.import.new.contains(&id) {
                            if !self.import.new.contains(&id) && !self.import.known.contains(&id) {
                                self.import.known.push(id);
                            }
                            return;
                        }
                        let colour = (!self.folders.cover_file(&id).exists()).then(|| {
                            let recent = &mut self.import.colours;
                            let colour = covers::fresh_colour(&id, recent);
                            recent.truncate(NEIGHBOURS - 1);
                            recent.insert(0, colour);
                            covers::PLAIN[colour].name.to_string()
                        });
                        self.change_card(&id, |card| {
                            card.opening = arrival.opening;
                            card.cover = colour;
                        });
                        self.import.new.push(id);
                    }
                    Err(_) => self.import.unreadable.push(name),
                }
            }
            Done::AllArrived => {
                self.import.is_running = false;
                self.reload();
                if self.screen != Screen::Reading {
                    self.go(Screen::Arrivals);
                }
            }
        }
    }

    pub(crate) fn reload(&mut self) {
        match Library::load(&self.engine, &self.folders) {
            Ok(lib) => self.lib = lib,
            Err(err) => self.notice = Some(format!("The library could not be read ({err}).")),
        }
    }

    /// Pages of a book by [`CountJob::key`], asked for if they are not known yet.
    pub(crate) fn count(&mut self, job: CountJob) -> Option<(Vec<u32>, Option<u32>)> {
        let known = self.counts.get(&job.key).cloned();
        if known.is_none() && !self.counts_asked.contains(&job.key) {
            self.counts_wanted.push(job);
        }
        known
    }

    fn ask_for_counts(&mut self, now: Instant) {
        if now < self.resized_at + SETTLE {
            return;
        }
        for job in std::mem::take(&mut self.counts_wanted) {
            if self.counts_asked.insert(job.key.clone()) {
                self.workers.count(job);
            }
        }
    }

    // ── Parts of screens ─────────────────────────────────────────────────────

    pub(crate) fn zone(&mut self, area: Rect, action: Action) {
        self.zones.push(Zone { area: self.cv.clip().meet(&area), action, cover: None });
    }

    pub(crate) fn is_under_mouse(&self, area: &Rect) -> bool {
        self.mouse.is_some_and(|(x, y)| area.meet(&self.cv.clip()).has(x, y))
    }

    /// Words that do something. Returns their width.
    pub(crate) fn button(
        &mut self,
        (x, top, height): (f32, f32, f32),
        text: &str,
        t: Type,
        ink: Ink,
        action: Action,
    ) -> f32 {
        let width = self.cv.text_in(x, top, height, text, t, ink);
        self.zone(Rect::new(x - 6.0, top, width + 12.0, height), action);
        width
    }

    /// Like [`Self::button`], with a line under the words.
    pub(crate) fn link(
        &mut self,
        (x, top, height): (f32, f32, f32),
        text: &str,
        t: Type,
        ink: Ink,
        action: Action,
    ) -> f32 {
        let width = self.button((x, top, height), text, t, ink, action);
        self.underline(x, top, height, width, t, ink);
        width
    }

    pub(crate) fn underline(&mut self, x: f32, top: f32, height: f32, w: f32, t: Type, ink: Ink) {
        let baseline = top + self.cv.setter.baseline(t, height);
        self.cv.rule(x, baseline + 6.0, w, ink);
    }

    pub(crate) fn text_width(&self, text: &str, t: Type) -> f32 {
        self.cv.setter.width(text, t)
    }

    /// The app's name and the main places.
    pub(crate) fn nav(&mut self) {
        let Palette { ink, .. } = self.palette();
        let t = Type::size(20.0);
        self.button((EDGE, 22.0, 44.0), "Kruthi", Type::size(24.0), ink, Action::Go(Screen::Shelves));
        if self.lib.books.is_empty() {
            return;
        }
        let mut x = self.cv.width - EDGE;
        let places = [
            ("Add books", Action::AddBooks, Screen::Add),
            ("All books", Action::Go(Screen::All), Screen::All),
            ("Shelves", Action::Go(Screen::Shelves), Screen::Shelves),
        ];
        for (name, action, screen) in places {
            x -= self.text_width(name, t);
            if self.screen == screen {
                self.link((x, 22.0, 44.0), name, t, ink, action);
            } else {
                self.button((x, 22.0, 44.0), name, t, ink, action);
            }
            x -= 36.0;
        }
    }

    /// Where a scrolling area is, after moving it on.
    pub(crate) fn scrolled(&mut self, id: ScrollId, area: Rect, sideways: bool, limit: f32) -> f32 {
        let scroll = self.scrolls.entry(id.clone()).or_default();
        self.is_moving |= scroll.step(limit, self.seconds);
        let at = scroll.at;
        // Where there is no more to see, the wheel moves the row under the mouse instead.
        if limit > 0.0 {
            self.scroll_areas.push((self.cv.clip().meet(&area), id, sideways));
        }
        at
    }

    pub(crate) fn scroll_to(&mut self, id: ScrollId, target: f32) {
        self.scrolls.entry(id).or_default().target = target;
    }

    /// Start a scrolling area at `at` without moving there.
    pub(crate) fn scroll_from(&mut self, id: ScrollId, at: f32) {
        self.scrolls.insert(id, Scroll { at, target: at });
    }

    pub(crate) fn field_text(&self, id: FieldId) -> &str {
        self.fields.get(&id).map_or("", |f| f.text.as_str())
    }

    /// A line that can be typed in, without a box around it.
    pub(crate) fn draw_field(&mut self, id: FieldId, area: Rect, t: Type, hint: &str) {
        let Palette { ink, quiet, .. } = self.palette();
        let field = self.fields.entry(id).or_default().clone();
        let baseline = area.y + self.cv.setter.baseline(t, area.h);
        let is_active = self.field == Some(id);
        let to_caret = self.text_width(&field.text[..field.caret], t);
        // Keep the caret in sight in text that is wider than the field.
        let shift = (to_caret + 4.0 - area.w).max(0.0);
        self.cv.push_clip(Rect::new(area.x - 4.0, area.y - area.h, area.w + 8.0, area.h * 3.0));
        if field.text.is_empty() {
            self.cv.text(area.x, baseline, hint, t, quiet);
        }
        self.cv.text(area.x - shift, baseline, &field.text, t, ink);
        if is_active {
            let caret = Rect::new(
                area.x - shift + to_caret,
                baseline - t.size * 0.72,
                (t.size / 32.0).clamp(1.5, 4.0),
                t.size * 0.86,
            );
            self.cv.fill(caret, ink);
        }
        self.zone(area, Action::Focus(id));
        self.cv.pop_clip();
    }

    /// Draw the cover of a book, or its colour until the picture is ready.
    pub(crate) fn draw_cover(&mut self, index: usize, cover: Cover, r: Rect, settled: Rect) {
        let book = &self.lib.books[index];
        let file = match cover {
            Cover::Own => self.folders.cover_file(&book.id),
            Cover::Chosen => self.folders.chosen_cover_file(&book.id),
            Cover::Plain(i) => {
                if self.cv.shows(&r) {
                    let (title, author) = (book.title.clone(), book.author.clone());
                    covers::draw_plain(&mut self.cv, &PLAIN[i], &title, &author, r);
                    self.cv.outline(r, COVER_EDGE);
                }
                return;
            }
        };
        if !self.cv.shows(&r) {
            return;
        }
        let picture = self.picture(file.clone(), None, settled);
        if let Some(picture) = picture.or_else(|| self.pictures.any_size(&file)) {
            self.cv.picture(&picture, r, 1.0);
        } else {
            self.cv.fill(r, Ink(0x14161a, 0.05));
        }
        self.cv.outline(r, COVER_EDGE);
    }

    /// A picture at the size at which it covers `r`, if it is ready.
    pub(crate) fn picture(
        &mut self,
        file: PathBuf,
        inside: Option<String>,
        r: Rect,
    ) -> Option<Arc<Pixmap>> {
        let s = self.cv.scale();
        let pixels = |from: f32, length: f32| ((from + length) * s).round() - (from * s).round();
        let (width, height) = (pixels(r.x, r.w).max(1.0) as u32, pixels(r.y, r.h).max(1.0) as u32);
        self.pictures.get(PictureKey { file, inside, width, height })
    }

    /// A line around the button chosen with the Tab key.
    fn draw_chosen(&mut self, ink: Ink) {
        let Some(action) = &self.chosen else { return };
        match self.zones.iter().find(|z| z.action == *action) {
            Some(zone) => {
                let a = zone.area;
                let around = Rect::new(a.x - 3.0, a.y - 1.0, a.w + 6.0, a.h + 2.0);
                self.cv.outline(around, ink);
            }
            None => self.chosen = None,
        }
    }

    // ── Input ────────────────────────────────────────────────────────────────

    fn zone_at(&self, x: f32, y: f32) -> Option<&Zone> {
        self.zones.iter().rev().find(|z| z.area.has(x, y))
    }

    /// Whether the mouse is on something that can be pressed.
    pub fn is_on_button(&self) -> bool {
        let Some((x, y)) = self.mouse else { return false };
        match self.zone_at(x, y) {
            Some(zone) => !matches!(zone.action, Action::Nothing | Action::Focus(_)),
            None => self.screen == Screen::Reading && self.is_over_link,
        }
    }

    /// Whether the mouse is on text that can be changed.
    pub fn is_on_field(&self) -> bool {
        let zone = self.mouse.and_then(|(x, y)| self.zone_at(x, y));
        zone.is_some_and(|z| matches!(z.action, Action::Focus(_)))
    }

    /// Whether typing goes into a field.
    pub fn is_typing(&self) -> bool {
        self.field.is_some()
    }

    /// Handle what the person did. The window should be drawn again afterwards.
    pub fn input(&mut self, input: Input) {
        match input {
            Input::Move(x, y) => {
                self.mouse = Some((x, y));
                self.point_at(x, y);
            }
            Input::Leave => self.mouse = None,
            Input::Press => {
                self.chosen = None;
                let zone = self.mouse.and_then(|(x, y)| self.zone_at(x, y)).cloned();
                self.pressed = zone.map(|z| z.action);
                if !matches!(self.pressed, Some(Action::Focus(_)))
                    && !matches!(self.screen, Screen::All | Screen::Arrivals)
                {
                    self.leave_field();
                }
            }
            Input::Release => {
                let Some((x, y)) = self.mouse else { return };
                let pressed = self.pressed.take();
                match self.zone_at(x, y).cloned() {
                    Some(zone) if Some(&zone.action) == pressed.as_ref() => self.press(zone),
                    None if pressed.is_none() && self.screen == Screen::Reading => {
                        self.press_page(x, y);
                    }
                    _ => {}
                }
            }
            Input::Wheel { dx, dy, is_smooth } => self.wheel(dx, dy, is_smooth),
            Input::Key(key) => self.key(key),
            Input::Text(text) => self.type_text(&text),
            Input::Drop(path) => self.add(vec![path]),
        }
    }

    fn wheel(&mut self, dx: f32, dy: f32, is_smooth: bool) {
        let Some((x, y)) = self.mouse else { return };
        let sideways_only = dx.abs() > dy.abs();
        let under = self.scroll_areas.iter().rev().filter(|(area, ..)| area.has(x, y));
        let areas: Vec<(ScrollId, bool)> = under.map(|(_, id, s)| (id.clone(), *s)).collect();
        // Moving sideways goes to a row, and up and down to the page around it.
        let found = areas
            .iter()
            .find(|(_, sideways)| *sideways == sideways_only)
            .or_else(|| areas.first().filter(|_| !sideways_only));
        if let Some((id, _)) = found {
            let scroll = self.scrolls.entry(id.clone()).or_default();
            scroll.target -= if sideways_only { dx } else { dy };
            if is_smooth {
                // A touchpad already moves smoothly.
                scroll.at = scroll.target.max(0.0);
            }
        } else if self.screen == Screen::Reading {
            self.wheel_pages(if sideways_only { dx } else { dy }, is_smooth);
        }
    }

    fn type_text(&mut self, text: &str) {
        if let Some(id) = self.field {
            self.fields.entry(id).or_default().insert(text);
            self.field_changed(id);
            return;
        }
        match (self.screen.clone(), text) {
            (Screen::Reading, " ") => self.turn(1),
            (Screen::Reading, "t" | "T") => self.do_action(Action::Panel(Panel::Type), None),
            (Screen::Reading, "c" | "C") => self.do_action(Action::Panel(Panel::Contents), None),
            // Typing anywhere in the library looks for a book.
            (Screen::Shelves | Screen::Shelf(_) | Screen::Book(_), text)
                if text.chars().all(char::is_alphanumeric) =>
            {
                self.go(Screen::All);
                self.type_text(text);
            }
            _ => {}
        }
    }

    fn field_changed(&mut self, id: FieldId) {
        match id {
            FieldId::Find => {
                self.scroll_from(ScrollId::All, 0.0);
                let found = self.lib.find(self.field_text(FieldId::Find));
                let is_found = |id: &String| found.iter().any(|&i| self.lib.books[i].id == *id);
                if !self.current.as_ref().is_some_and(is_found) {
                    if let Some(&first) = found.first() {
                        self.current = Some(self.lib.books[first].id.clone());
                    }
                }
            }
            FieldId::Title | FieldId::Author => {
                // Shown at once, and saved when the field is left.
                let text = self.field_text(id).trim().to_string();
                let Screen::Edit(book_id) = &self.screen else { return };
                let Some(index) = self.lib.index(book_id) else { return };
                let book = &mut self.lib.books[index];
                if id == FieldId::Title { book.title = text } else { book.author = text }
            }
            FieldId::ShelfName => {}
        }
    }

    fn leave_field(&mut self) {
        let Some(id @ (FieldId::Title | FieldId::Author)) = self.field.take() else { return };
        let Screen::Edit(book_id) = self.screen.clone() else { return };
        let text = self.field_text(id).trim().to_string();
        self.change_card(&book_id, |card| {
            // A book must have a title, but not an author.
            if id == FieldId::Title {
                card.title = (!text.is_empty()).then_some(text);
            } else {
                card.author = Some(text);
            }
        });
        self.reload();
        if let Some(title) = self.lib.get(&book_id).map(|b| b.title.clone()) {
            self.fields.insert(FieldId::Title, Field::new(&title));
        }
    }

    fn key(&mut self, key: Key) {
        match key {
            Key::FullScreen => return self.requests.push(Request::ToggleFullScreen),
            Key::Command('q' | 'w') => return self.requests.push(Request::Quit),
            Key::Command('o') => return self.requests.push(Request::PickFiles),
            Key::Command('f') if self.screen != Screen::Reading => return self.go(Screen::All),
            Key::Tab | Key::BackTab => return self.choose_next(key == Key::Tab),
            Key::Enter => {
                if let Some(action) = self.chosen.clone() {
                    let zone = self.zones.iter().find(|z| z.action == action).cloned();
                    return zone.into_iter().for_each(|z| self.press(z));
                }
            }
            _ => {}
        }
        if let Some(id) = self.field {
            if let Some(field) = self.fields.get_mut(&id) {
                let before = field.text.clone();
                if field.key(key) {
                    if field.text != before {
                        self.field_changed(id);
                    }
                    return;
                }
            }
            match (id, key) {
                (FieldId::ShelfName, Key::Enter) => return self.do_action(Action::KeepShelf, None),
                (FieldId::ShelfName, Key::Escape) => {
                    return self.do_action(Action::CancelShelf, None);
                }
                (FieldId::Title | FieldId::Author, Key::Enter | Key::Escape) => {
                    return self.leave_field();
                }
                (FieldId::Find, Key::Escape) if !self.field_text(id).is_empty() => {
                    self.fields.insert(id, Field::default());
                    return self.field_changed(id);
                }
                _ => {}
            }
        }
        match (self.screen.clone(), key) {
            (Screen::Reading, key) => self.reading_key(key),
            (Screen::All, Key::Up) => self.look_further(-1),
            (Screen::All, Key::Down) => self.look_further(1),
            (Screen::All, Key::Enter) => {
                if let Some(id) = self.current.clone() {
                    self.do_action(Action::OpenBook(id), None);
                }
            }
            (Screen::Book(_), Key::Left) => self.do_action(Action::Step(-1), None),
            (Screen::Book(_), Key::Right) => self.do_action(Action::Step(1), None),
            (Screen::Book(id), Key::Enter) => {
                self.do_action(Action::Read { book_id: id, from_start: false }, None);
            }
            (Screen::Edit(id), Key::Escape) => self.go(Screen::Book(id)),
            (Screen::Shelves, Key::Escape) => {}
            (_, Key::Escape) => self.go(Screen::Shelves),
            (Screen::Shelves, key) => {
                let step = match key {
                    Key::Up => -160.0,
                    Key::Down => 160.0,
                    Key::PageUp => 160.0 - self.cv.height,
                    Key::PageDown => self.cv.height - 160.0,
                    Key::Home => f32::MIN / 4.0,
                    Key::End => f32::MAX / 4.0,
                    _ => return,
                };
                self.scrolls.entry(ScrollId::Shelves).or_default().target += step;
            }
            (Screen::Shelf(name), Key::Left | Key::Right) => {
                let step = if key == Key::Left { -400.0 } else { 400.0 };
                self.scrolls.entry(ScrollId::Shelf(name)).or_default().target += step;
            }
            _ => {}
        }
    }

    fn choose_next(&mut self, forward: bool) {
        let is_button = |z: &&Zone| z.action != Action::Nothing && z.area.w > 0.0 && z.area.h > 0.0;
        let mut zones: Vec<&Zone> = self.zones.iter().filter(is_button).collect();
        // In reading order. Zones are in the order in which they were drawn.
        zones.sort_by(|a, b| {
            let row = |z: &Zone| (z.area.y / 40.0) as i32;
            row(a).cmp(&row(b)).then(a.area.x.total_cmp(&b.area.x))
        });
        if zones.is_empty() {
            return;
        }
        let at = self.chosen.as_ref().and_then(|c| zones.iter().position(|z| z.action == *c));
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => zones.len() - 1,
            (Some(at), true) => (at + 1) % zones.len(),
            (Some(at), false) => (at + zones.len() - 1) % zones.len(),
        };
        let action = zones[next].action.clone();
        self.leave_field();
        if let Action::Focus(id) = action {
            self.field = Some(id);
        }
        self.chosen = Some(action);
    }

    fn look_further(&mut self, by: i32) {
        let found = self.lib.find(self.field_text(FieldId::Find));
        let is_current = |&i: &usize| Some(&self.lib.books[i].id) == self.current.as_ref();
        let at = found.iter().position(is_current).map_or(-1, |i| i as i32);
        let next = (at + by).clamp(0, found.len().max(1) as i32 - 1);
        if let Some(&index) = found.get(next as usize) {
            self.current = Some(self.lib.books[index].id.clone());
            self.show_in_list(&found, next as usize);
        }
    }

    fn press(&mut self, zone: Zone) {
        self.do_action(zone.action, zone.cover);
    }

    /// Show another screen.
    pub(crate) fn go(&mut self, screen: Screen) {
        self.leave_field();
        self.growth = None;
        self.notice = None;
        self.chosen = None;
        if self.screen == Screen::Arrivals && screen != Screen::Arrivals {
            self.fields.remove(&FieldId::ShelfName);
        }
        match &screen {
            Screen::All => {
                self.field = Some(FieldId::Find);
                self.fields.insert(FieldId::Find, Field::default());
                if self.current.is_none() {
                    self.current = self.lib.books.first().map(|b| b.id.clone());
                }
            }
            Screen::Book(id) => self.current = Some(id.clone()),
            Screen::Edit(id) => {
                if let Some(book) = self.lib.get(id) {
                    self.fields.insert(FieldId::Title, Field::new(&book.title));
                    self.fields.insert(FieldId::Author, Field::new(&book.author));
                }
            }
            _ => {}
        }
        if matches!(self.screen, Screen::Removed(_)) {
            self.reload(); // The book was still needed there.
        }
        self.screen = match screen {
            Screen::Shelves if self.lib.books.is_empty() => Screen::Add,
            screen => screen,
        };
    }

    pub(crate) fn change_card(&mut self, book_id: &str, change: impl FnOnce(&mut BookCard)) {
        let changed = self.engine.book_card(book_id).and_then(|mut card| {
            change(&mut card);
            self.engine.save_book_card(&card)
        });
        if let Err(err) = changed {
            self.notice = Some(format!("That could not be saved ({err})."));
        }
    }

    /// Put the books that just arrived on a shelf, or on none.
    fn put_arrivals(&mut self, shelf: Option<(String, String)>) {
        for id in self.import.new.clone() {
            let shelf_id = shelf.as_ref().map(|s| s.0.clone());
            self.change_card(&id, |card| card.shelf_id = shelf_id);
        }
        self.import.placed = shelf;
        self.field = None;
        self.reload();
    }

    pub(crate) fn do_action(&mut self, action: Action, cover: Option<Rect>) {
        match action {
            Action::Nothing => {}
            Action::Go(screen) => self.go(screen),
            Action::AddBooks => self.go(Screen::Add),
            Action::Request(request) => self.requests.push(request),
            Action::OpenBook(id) => {
                self.go(Screen::Book(id));
                self.growth = cover.map(|r| (Instant::now(), r));
            }
            Action::Step(by) => {
                let order: Vec<usize> = self.lib.rows().into_iter().flat_map(|r| r.books).collect();
                let is_current = |&i: &usize| Some(&self.lib.books[i].id) == self.current.as_ref();
                let at = order.iter().position(is_current).unwrap_or(0) as i32;
                if !order.is_empty() {
                    let next = order[(at + by).rem_euclid(order.len() as i32) as usize];
                    self.go(Screen::Book(self.lib.books[next].id.clone()));
                }
            }
            Action::Read { book_id, from_start } => self.open_reader(&book_id, from_start),
            Action::SetCover(id, name) => {
                self.change_card(&id, |card| card.cover = Some(name));
                self.reload();
            }
            Action::NameShelf => {
                self.fields.insert(FieldId::ShelfName, Field::default());
                self.field = Some(FieldId::ShelfName);
            }
            Action::CancelShelf => self.field = None,
            Action::KeepShelf => {
                let name = self.field_text(FieldId::ShelfName).trim().to_string();
                if name.is_empty() {
                    return;
                }
                match self.engine.create_shelf(&name) {
                    Ok(shelf) => self.shelf_chosen(shelf.id, shelf.name),
                    Err(err) => self.notice = Some(format!("The shelf could not be made ({err}).")),
                }
            }
            Action::PutOn(shelf_id) => {
                let shelf = self.lib.shelves.iter().find(|s| s.id == shelf_id).cloned();
                if let Some(shelf) = shelf {
                    self.shelf_chosen(shelf.id, shelf.name);
                }
            }
            Action::UndoPut => self.put_arrivals(None),
            Action::MoveTo { book_id, shelf_id } => {
                self.change_card(&book_id, |card| card.shelf_id = shelf_id);
                self.reload();
            }
            Action::RemoveShelf(id) => {
                if let Err(err) = self.engine.delete_shelf(&id) {
                    self.notice = Some(format!("The shelf could not be removed ({err})."));
                }
                self.reload();
                self.go(Screen::Shelves);
            }
            Action::Remove(id) => {
                self.field = None;
                self.go(Screen::Removed(id.clone()));
                // The file stays until the book is added again, so this can be undone.
                if let Err(err) = self.engine.delete_book(&id) {
                    self.notice = Some(format!("The book could not be removed ({err})."));
                }
            }
            Action::Restore(id) => {
                let file = self.folders.book_file(&id);
                let file = self.lib.get(&id).map_or(file, |b| b.file.clone());
                match self.engine.open_book(&file.to_string_lossy()) {
                    Ok(summary) => {
                        self.engine.close_book(&summary.book_id);
                        self.reload();
                        self.go(Screen::Edit(summary.book_id));
                    }
                    Err(err) => self.notice = Some(format!("{err}")),
                }
            }
            Action::Focus(id) => {
                if self.field != Some(id) {
                    self.leave_field();
                    self.field = Some(id);
                }
                if let Some(field) = self.fields.get_mut(&id) {
                    field.caret = field.text.len();
                }
            }
            Action::TurnBack => self.turn(-1),
            Action::TurnOn => self.turn(1),
            Action::Close => self.close_reader(),
            Action::GoBack => self.go_back(),
            Action::Panel(panel) => self.toggle_panel(panel),
            Action::Face(face) => self.set_type(|s| s.face = face),
            Action::Size(size) => self.set_type(|s| s.size = size),
            Action::Paper(paper) => self.set_type(|s| s.paper = paper),
            Action::Contents(index) => self.go_to_entry(index),
            Action::GoTo(chapter, offset) => self.go_to(chapter, offset, true),
        }
    }

    fn shelf_chosen(&mut self, id: String, name: String) {
        self.field = None;
        if let Screen::Edit(book_id) = self.screen.clone() {
            self.change_card(&book_id, |card| card.shelf_id = Some(id));
            self.reload();
        } else {
            self.put_arrivals(Some((id, name)));
        }
    }

    fn set_type(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        if let Err(err) = self.settings.save(&self.folders.settings()) {
            self.notice = Some(format!("The setting could not be saved ({err})."));
        }
    }

    /// Use a picture from a file as the cover of a book.
    pub fn choose_cover(&mut self, book_id: &str, path: &std::path::Path) {
        let file = self.folders.chosen_cover_file(book_id);
        let kept = std::fs::read(path).ok().and_then(|data| covers::keep(&data, &file));
        if kept.is_none() {
            self.notice = Some("That picture could not be read.".into());
            return;
        }
        self.pictures.forget(&file);
        self.do_action(Action::SetCover(book_id.to_string(), "chosen".into()), None);
    }

    /// Save what is not saved yet, before the window closes.
    pub fn finish(&mut self) {
        self.leave_field();
        self.save_place();
    }

    /// Where the reader is, for tests: the left page, by chapter and page.
    pub fn reading_at(&self) -> Option<(u32, u32)> {
        match self.reader.as_ref()?.at {
            Leaf::Cover => None,
            Leaf::Page { chapter, page } => Some((chapter, page)),
        }
    }
}

/// Keeps light covers apart from the background.
pub(crate) const COVER_EDGE: Ink = Ink(0x14161a, 0.13);
