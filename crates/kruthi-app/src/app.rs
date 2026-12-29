//! What the app is showing, and what happens when the person does something.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kruthi_core::{letters, BookCard, Dictionaries, KruthiEngine, KruthiError};
use vello_cpu::Pixmap;

use self::described::Press;
use crate::canvas::{font_set, Canvas, Ink, Rect, Type};
use crate::covers::{self, Cover, PictureKey, Pictures, PLAIN};
use crate::library::{reserved_shelf_reason, Folders, Library, ShelfKind};
use crate::looks::{seen_on, Looks};
use crate::notes_screen::Notebook;
use crate::reader::{Aloud, Leaf, Panel, Place, Reader, Track};
use crate::settings::{Choice, Colour, Covers, Night, Palette, Paper, Settings, Start};
pub use crate::reader::{Speech, Spoken};
use crate::settings_screen::{NightEnd, SettingsPage};
use crate::worker::{CountJob, Counts, Done, Refusal, Wake, Workers};

pub mod described;
pub mod phone;

/// Space at both sides of the library.
pub(crate) const EDGE: f32 = 64.0;
/// Height of the row with the app's name and the main places.
pub(crate) const NAV: f32 = 84.0;
/// How long the window must keep its size before pages are counted for it.
const SETTLE: Duration = Duration::from_millis(250);
/// How many plain covers in a row have different colours.
const NEIGHBOURS: usize = 5;
/// How long finished work is taken in before the window is drawn again.
const TAKE_IN: Duration = Duration::from_millis(12);
/// Page counts kept. More than this are from sizes that the window no longer has.
const MAX_COUNTS: usize = 4000;
/// Page counts persisted to `counts.json` so restarts do not re-paginate every book.
const MAX_SAVED_COUNTS: usize = 512;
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
    /// Text that an input method is still putting together, shown where it will be typed.
    Compose(String),
    Drop(PathBuf),
    /// The back button of a mouse.
    NavigateBack,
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
    SelectLeft,
    SelectRight,
    SelectUp,
    SelectDown,
    SelectHome,
    SelectEnd,
    Enter,
    Escape,
    Backspace,
    /// Ctrl or Option with Backspace.
    WordBackspace,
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
    PickDictionary,
    /// Speak, and call [`App::spoken`] when it has ended.
    Say(Speech),
    /// Stop speaking.
    Hush,
    OpenAddress(String),
    /// Put text on the clipboard.
    Copy(String),
    /// Type what is on the clipboard.
    Paste,
    /// Write text to a file that the person chooses.
    SaveText { name: String, text: String },
    /// Show a folder in the system's file manager.
    OpenFolder(PathBuf),
    ToggleFullScreen,
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Shelves,
    /// A row of [`Library::rows`].
    Shelf(ShelfKind),
    Book(String),
    All,
    /// Marked passages and notes of every book.
    Notes,
    Settings,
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
    /// Show all books, ready to type a part of a name.
    Search,
    Request(Request),
    OpenBook(String),
    /// Turn a book on the shelf of finished ones round, so that its cover is seen.
    TurnRound(String),
    MarkFinished(String),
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
    UndoRemoveShelf,
    Remove(String),
    Restore(String),
    Focus(FieldId),
    TurnBack,
    TurnOn,
    Close,
    LeaveBook,
    GoBack,
    Panel(Panel),
    Choose(Choice),
    OpenSettings,
    LeaveSettings,
    OpenHours(NightEnd),
    ToggleCredits,
    ResetSettings,
    UndoReset,
    Contents(usize),
    /// One of the places where words were found.
    GoToFound(usize),
    ReadAloud,
    ToggleBookmark,
    GoToBookmark(usize),
    GoTo(Place),
    /// Mark the open passage.
    Mark(Colour),
    WriteOnPassage,
    WriteNote(String),
    FinishNote,
    CopyPassage,
    LookUp,
    GetDictionary,
    RemoveMark,
    RestoreMark,
    ToggleNotes,
    OpenMark { book_id: String, mark_id: String },
    /// Notes of one colour only, or of all again.
    ShowColour(Colour),
    SaveNotes,
    /// Swallows clicks on a surface that lies over others.
    Nothing,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Zone {
    pub area: Rect,
    pub action: Action,
    /// How many words were drawn before it.
    pub said: usize,
    /// The cover to grow from, if this opens a book.
    pub cover: Option<Rect>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FieldId {
    Find,
    ShelfName,
    Title,
    Author,
    /// Beside a marked passage.
    Note,
    FindNotes,
    FindInBook,
}

impl FieldId {
    /// The most that can be typed, in letters and signs.
    fn limit(self) -> usize {
        if self == FieldId::Note { 4000 } else { 200 }
    }
}

/// Where the lines of a longer text are, while it is typed.
#[derive(Debug, Clone, PartialEq)]
struct Typing {
    area: Rect,
    leading: f32,
    /// Lines end at the right edge.
    is_right: bool,
    lines: Vec<Range<usize>>,
    /// The first line that is shown.
    first: usize,
}

/// Everything typed is one paragraph, so the ends of lines in pasted text become spaces.
fn in_paragraph(c: char) -> Option<char> {
    if c.is_whitespace() { Some(' ') } else { Some(c).filter(|c| !c.is_control()) }
}

/// A line of text being typed.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Field {
    pub text: String,
    /// Byte position of the caret.
    pub caret: usize,
    /// Byte position where a selection began, if words are chosen.
    pub anchor: Option<usize>,
}

impl Field {
    pub fn new(text: &str) -> Self {
        Self { text: text.to_string(), caret: text.len(), anchor: None }
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor.filter(|&a| a != self.caret)?;
        Some(anchor.min(self.caret)..anchor.max(self.caret))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().and_then(|r| self.text.get(r))
    }

    pub fn select_all(&mut self) {
        if !self.text.is_empty() {
            self.anchor = Some(0);
            self.caret = self.text.len();
        }
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            self.anchor = None;
            return false;
        };
        self.text.replace_range(range.clone(), "");
        self.caret = range.start;
        self.anchor = None;
        true
    }

    pub fn move_to(&mut self, to: usize, select: bool) {
        if select {
            let anchor = *self.anchor.get_or_insert(self.caret);
            self.caret = to;
            if self.caret == anchor {
                self.anchor = None;
            }
        } else {
            self.anchor = None;
            self.caret = to;
        }
    }

    /// Returns whether there was room for all of it, up to `limit` letters and signs.
    fn insert(&mut self, text: &str, limit: usize) -> bool {
        self.delete_selection();
        let room = limit.saturating_sub(self.text.chars().count());
        let mut rest = text.chars().filter_map(in_paragraph);
        let text: String = rest.by_ref().take(room).collect();
        self.text.insert_str(self.caret, &text);
        self.caret += text.len();
        rest.next().is_none()
    }

    fn before(&self) -> usize {
        letters(&self.text[..self.caret]).last().map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        letters(&self.text[self.caret..]).next().map_or(self.caret, |(_, l)| self.caret + l.len())
    }

    /// Returns `false` for a key that means nothing here.
    fn key(&mut self, key: Key) -> bool {
        match key {
            Key::Left => {
                let to = self.selection().map_or_else(|| self.before(), |s| s.start);
                self.move_to(to, false);
            }
            Key::Right => {
                let to = self.selection().map_or_else(|| self.after(), |s| s.end);
                self.move_to(to, false);
            }
            Key::Home => self.move_to(0, false),
            Key::End => self.move_to(self.text.len(), false),
            Key::SelectLeft => self.move_to(self.before(), true),
            Key::SelectRight => self.move_to(self.after(), true),
            Key::SelectHome => self.move_to(0, true),
            Key::SelectEnd => self.move_to(self.text.len(), true),
            Key::Backspace => {
                if self.delete_selection() {
                    return true;
                }
                // One sign at a time, so that a vowel sign can be corrected.
                let last = self.text[..self.caret].char_indices().next_back();
                let from = last.map_or(0, |(i, _)| i);
                self.text.replace_range(from..self.caret, "");
                self.caret = from;
            }
            Key::WordBackspace => {
                if self.delete_selection() {
                    return true;
                }
                let trimmed = self.text[..self.caret].trim_end();
                let is_break = |c: char| c.is_whitespace() || matches!(c, '-' | '—' | '–' | '/');
                let from = trimmed
                    .char_indices()
                    .rev()
                    .find(|&(_, c)| is_break(c))
                    .map_or(0, |(i, c)| i + c.len_utf8());
                self.text.replace_range(from..self.caret, "");
                self.caret = from;
            }
            Key::Delete => {
                if self.delete_selection() {
                    return true;
                }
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
    /// The furthest it goes, when it was last drawn.
    limit: f32,
}

impl Scroll {
    /// Move towards the target, no further than `limit`. Returns whether it still moves.
    fn step(&mut self, limit: f32, seconds: f32) -> bool {
        self.limit = limit.max(0.0);
        self.target = self.target.clamp(0.0, self.limit);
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
    Row(ShelfKind),
    Shelf(ShelfKind),
    All,
    Arrivals,
    Choices,
    Contents,
    /// Places where words were found in a book.
    Found,
    Meaning,
    /// The typefaces in the panel of a phone.
    Faces,
    Edit,
    /// The covers to choose from, on a phone.
    Covers,
    Notes,
    Settings,
}

impl ScrollId {
    /// What moves is a row of books or words, even if a wheel moves it by turning down.
    fn is_row(&self) -> bool {
        matches!(self, Self::Row(_) | Self::Arrivals | Self::Choices)
    }
}

/// What the last import brought.
#[derive(Debug, Clone, Default)]
pub(crate) struct Import {
    /// How many times files were added that are still being read.
    pub running: usize,
    pub new: Vec<String>,
    pub known: Vec<String>,
    pub protected: usize,
    pub unreadable: Vec<String>,
    /// Whether a dictionary that came with them could be added.
    pub dictionary: Option<bool>,
    /// The shelf the books were put on.
    pub placed: Option<(String, String)>,
    /// Colours of the last plain covers, newest first.
    pub colours: Vec<usize>,
}

/// A shelf that was just removed, so it and its books can be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemovedShelf {
    pub name: String,
    pub books: Vec<String>,
}

pub struct App {
    pub(crate) cv: Canvas,
    pub(crate) engine: KruthiEngine,
    /// Opened when a word is first looked up.
    pub(crate) dictionaries: Option<Dictionaries>,
    pub(crate) aloud: Option<Aloud>,
    pub(crate) last_speech: u32,
    pub(crate) folders: Folders,
    pub(crate) settings: Settings,
    pub(crate) lib: Library,
    pub(crate) looks: Looks,
    /// The finished book that shows its cover among the spines.
    pub(crate) turned: Option<String>,
    pub(crate) workers: Workers,
    pub(crate) pictures: Pictures,

    pub(crate) screen: Screen,
    /// Where [`Screen::Book`] was opened from, so going back returns there.
    pub(crate) before_book: Option<Screen>,
    /// Whether [`Screen::Edit`] was opened from [`Screen::Arrivals`].
    pub(crate) edit_from_arrivals: bool,
    /// The book last looked at.
    pub(crate) current: Option<String>,
    pub(crate) reader: Option<Reader>,
    pub(crate) notebook: Notebook,
    pub(crate) settings_page: SettingsPage,
    /// Another paper was chosen for the rest of this evening.
    pub(crate) is_night_put_off: bool,
    /// Tells the time. Tests have a clock of their own.
    pub(crate) minute: fn() -> u32,
    pub(crate) import: Import,
    pub(crate) removed_shelf: Option<RemovedShelf>,
    /// Something went wrong, in words for the person.
    pub(crate) notice: Option<String>,
    /// Files can be dropped on the window. Not every system can.
    pub can_drop: bool,
    /// Folders can be chosen or opened in a file manager. Not on Android.
    pub has_folders: bool,
    /// Things for the window to do.
    pub requests: Vec<Request>,

    pub(crate) zones: Vec<Zone>,
    /// Areas whose appearance changes when the pointer enters or leaves them.
    hover_areas: Vec<Rect>,
    /// Whether the last input or state change requires drawing a new frame.
    dirty: bool,
    /// What the things on the screen do that a screen reader was told about.
    presses: HashMap<u64, Press>,
    pub(crate) mouse: Option<(f32, f32)>,
    pressed: Option<Action>,
    /// The button chosen with the Tab key, and which one it is of those that do the same.
    pub(crate) chosen: Option<(Action, usize)>,
    pub(crate) field: Option<FieldId>,
    pub(crate) fields: HashMap<FieldId, Field>,
    field_areas: HashMap<FieldId, (Rect, Type, f32)>,
    dragging_field: Option<FieldId>,
    typing: Option<Typing>,
    /// See [`Input::Compose`].
    pub(crate) composing: String,
    /// Where the caret is, for the window of an input method.
    pub(crate) caret_area: Option<Rect>,
    scrolls: HashMap<ScrollId, Scroll>,
    /// Scrolling areas on screen, and whether they move sideways.
    scroll_areas: Vec<(Rect, ScrollId, bool)>,
    /// What a finger can be drawn along on this frame.
    pub(crate) tracks: Vec<(Rect, Track)>,
    active_track: Option<(Track, Rect)>,

    /// When the cover started to grow, and from where.
    pub(crate) growth: Option<(Instant, Rect)>,
    last_frame: Instant,
    /// When to look at the clock again. This cannot depend on frames, as a hidden window has
    /// none.
    pub(crate) next_hour: Instant,
    pub(crate) seconds: f32,
    /// Something is moving, so another frame is needed right away.
    pub(crate) is_moving: bool,
    /// The mouse is on a link in a book.
    pub(crate) is_over_link: bool,
    /// The mouse is on words that can be marked.
    pub(crate) is_over_text: bool,
    size: (u16, u16, f32),
    pub(crate) resized_at: Instant,
    pub(crate) phone: phone::Phone,

    /// Pages of each chapter and of the reading position, by [`CountJob::key`].
    pub(crate) counts: HashMap<String, Counts>,
    counts_dirty: bool,
    counts_asked: HashSet<String>,
    /// The [`CountJob::key`] of books that cannot be read.
    pub(crate) uncountable: HashSet<String>,
    /// Notes are to be saved once the pages they are on are known.
    pub(crate) has_notes_waiting: bool,
    counts_wanted: Vec<CountJob>,
}

impl App {
    pub fn new(folders: Folders, wake: Wake) -> Result<Self, KruthiError> {
        let engine = KruthiEngine::open(&folders.database().to_string_lossy())?;
        let settings = Settings::load(&folders.settings());
        let lib = Library::load(&engine, &folders, settings.covers == Covers::Plain)?;
        let now = Instant::now();
        let looks = Looks::load(&folders.looks());
        let counts = load_counts(&folders.counts());
        Ok(Self {
            cv: Canvas::default(),
            engine: engine.with_fonts(font_set()),
            dictionaries: None,
            aloud: None,
            last_speech: 0,
            workers: Workers::start(&folders, wake),
            looks,
            turned: None,
            settings,
            screen: if lib.books.is_empty() { Screen::Add } else { Screen::Shelves },
            before_book: None,
            edit_from_arrivals: false,
            lib,
            folders,
            pictures: Pictures::default(),
            current: None,
            reader: None,
            notebook: Notebook::default(),
            settings_page: SettingsPage::default(),
            is_night_put_off: false,
            minute: minute_of_day,
            import: Import::default(),
            removed_shelf: None,
            notice: None,
            can_drop: true,
            has_folders: true,
            requests: Vec::new(),
            zones: Vec::new(),
            hover_areas: Vec::new(),
            dirty: true,
            presses: HashMap::new(),
            mouse: None,
            pressed: None,
            chosen: None,
            field: None,
            fields: HashMap::new(),
            field_areas: HashMap::new(),
            dragging_field: None,
            typing: None,
            composing: String::new(),
            caret_area: None,
            scrolls: HashMap::new(),
            scroll_areas: Vec::new(),
            tracks: Vec::new(),
            active_track: None,
            growth: None,
            last_frame: now,
            next_hour: now,
            seconds: 0.0,
            is_moving: false,
            is_over_link: false,
            is_over_text: false,
            size: (0, 0, 1.0),
            resized_at: now - SETTLE,
            phone: phone::Phone::default(),
            counts,
            counts_dirty: false,
            counts_asked: HashSet::new(),
            uncountable: HashSet::new(),
            has_notes_waiting: false,
            counts_wanted: Vec::new(),
        })
    }

    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// Tell the person that something went wrong.
    pub fn notice(&mut self, words: String) {
        self.notice = Some(words);
    }

    /// Add books from files or folders.
    pub fn add(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if self.import.running == 0 {
            let colours = self.lib.recent_colours(NEIGHBOURS);
            self.import = Import { colours, ..Import::default() };
        }
        self.import.running += 1;
        self.workers.import(paths);
    }

    /// Add a dictionary file that was chosen for looking up words.
    pub fn add_dictionary(&mut self, path: PathBuf) {
        if !kruthi_core::is_dictionary(&path) {
            self.take_dictionary(None);
            return;
        }
        self.add(vec![path]);
    }

    /// Show what an import brought. One book is read at once, and several stand in a row.
    fn show_import(&mut self) {
        let import = &self.import;
        let has_failures = import.protected > 0 || !import.unreadable.is_empty();
        if import.dictionary.is_some() && import.new.is_empty() && import.known.is_empty() && !has_failures {
            // Only a dictionary, which has no place on the shelves.
            if self.screen == Screen::Add {
                let notice = self.notice.take();
                self.go(Screen::Settings);
                self.notice = notice;
            }
            return;
        }
        let mut books = import.new.iter().chain(&import.known);
        let only = books.next().filter(|_| books.next().is_none() && !has_failures).cloned();
        match only {
            Some(id) => {
                self.go(Screen::Book(id.clone()));
                self.open_reader(&id, false);
            }
            None => self.go(Screen::Arrivals),
        }
    }

    // ── Frames ───────────────────────────────────────────────────────────────

    /// Draw the whole window. Returns whether another frame should follow at once.
    pub fn draw(&mut self, target: &mut Pixmap, scale: f32) -> bool {
        let now = Instant::now();
        // After a pause, movement starts with a small step.
        self.seconds = now.duration_since(self.last_frame).as_secs_f32().min(0.034);
        self.last_frame = now;
        // The computer may have slept since it was found.
        self.next_hour = self.hour_after(now);
        let size = (target.width(), target.height(), scale);
        if self.size != size {
            self.size = size;
            self.resized_at = now;
        }
        self.is_moving = false;
        self.dirty = false;
        self.zones.clear();
        self.hover_areas.clear();
        self.scroll_areas.clear();
        self.tracks.clear();
        self.field_areas.clear();
        self.counts_wanted.clear();
        self.caret_area = None;
        self.cv.begin(size.0, size.1, scale);
        let whole = self.cv.clip();
        self.is_night_put_off &= self.is_evening();
        let palette = self.palette();
        self.cv.fill(whole, palette.page);
        self.fling();
        match self.screen.clone() {
            _ if self.is_phone() => self.draw_phone(),
            Screen::Shelves => self.draw_shelves(),
            Screen::Shelf(kind) => self.draw_shelf(&kind),
            Screen::Book(id) => self.draw_book(&id),
            Screen::All => self.draw_all(),
            Screen::Notes => self.draw_notebook(),
            Screen::Settings => self.draw_settings(),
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
        let paper = if self.screen == Screen::Reading { self.paper() } else { Paper::White };
        paper.palette()
    }

    /// The paper that pages have now.
    pub(crate) fn paper(&self) -> Paper {
        if self.is_evening() && !self.is_night_put_off { Paper::Night } else { self.settings.paper }
    }

    pub(crate) fn is_evening(&self) -> bool {
        self.settings.is_evening(((self.minute)() / 60) as u8)
    }

    /// Open the book that was read last, if that is what the person likes to start with.
    pub fn resume(&mut self) {
        let now = self.lib.rows().into_iter().find(|r| r.kind == ShelfKind::Now);
        let last = now.and_then(|r| r.books.first().map(|&i| self.lib.books[i].id.clone()));
        if let Some(id) = last.filter(|_| self.settings.start == Start::LastBook) {
            self.go(Screen::Book(id.clone()));
            self.open_reader(&id, false);
        }
    }

    /// When to call [`Self::tick`], if nothing else happens before.
    pub fn wake_at(&self) -> Option<Instant> {
        let settle = (!self.counts_wanted.is_empty()).then(|| self.resized_at + SETTLE);
        let save = self.reader.as_ref().and_then(|r| r.moved_at).map(|at| at + SAVE_AFTER);
        let hour = (self.settings.night == Night::Evenings).then_some(self.next_hour);
        settle.into_iter().chain(save).chain(hour).chain(self.phone.hold_at()).min()
    }

    fn hour_after(&self, now: Instant) -> Instant {
        now + Duration::from_secs(u64::from(60 - (self.minute)() % 60) * 60)
    }

    /// Take in finished work. Returns whether the window needs to be drawn again.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        let started = Instant::now();
        // The worker says that something is ready each time, so the rest is not forgotten.
        while started.elapsed() < TAKE_IN {
            let Some(done) = self.workers.next() else { break };
            self.take_in(done);
            changed = true;
        }
        let now = Instant::now();
        self.is_night_put_off &= self.is_evening();
        if now >= self.next_hour {
            self.next_hour = self.hour_after(now);
            changed |= self.settings.night == Night::Evenings;
        }
        self.ask_for_counts(now);
        let is_due = |r: &Reader| r.moved_at.is_some_and(|at| at + SAVE_AFTER <= now);
        if self.reader.as_ref().is_some_and(is_due) {
            self.save_place();
        }
        self.hold(now) || changed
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
            Done::Looked { book_id, look } => {
                self.looks.learn(book_id, look);
                if let Err(err) = self.looks.save(&self.folders.looks()) {
                    self.notice = Some(format!("The library could not be written ({err})."));
                }
            }
            Done::Read { book_id, chapters } => self.take_text(&book_id, chapters),
            Done::CoverKept { book_id, is_kept: true } => {
                self.looks.forget(&book_id);
                self.pictures.forget(&self.folders.chosen_cover_file(&book_id));
                self.do_action(Action::SetCover(book_id, "chosen".into()), None);
            }
            Done::CoverKept { is_kept: false, .. } => {
                self.notice = Some("That picture could not be read.".into());
            }
            Done::Counted { key, counts } => {
                if self.counts.len() >= MAX_COUNTS {
                    self.counts.clear();
                    self.counts_asked.clear();
                }
                let save_now = key.ends_with("|[]");
                self.counts.insert(key, counts);
                self.counts_dirty = true;
                if save_now {
                    self.save_counts();
                }
                self.save_waiting_notes();
            }
            Done::NotCounted { key } => {
                self.uncountable.insert(key);
                self.save_waiting_notes();
            }
            Done::Arrived { name, result: Err(refusal) } => match refusal {
                Refusal::CopyProtected => self.import.protected += 1,
                Refusal::Unreadable => self.import.unreadable.push(name),
            },
            Done::Arrived { name, result: Ok(arrival) } => {
                let known = |lib: &Library, id: &str| lib.index(id).is_some();
                let open = self.reader.as_ref().map(|r| r.book_id.clone());
                if open.as_ref() == Some(&arrival.id) {
                    // It is being read, so it is not opened again and closed.
                    self.import.known.push(arrival.id);
                    return;
                }
                self.save_place();
                match self.engine.open_book(&arrival.file.to_string_lossy()) {
                    Ok(summary) => {
                        let id = summary.book_id;
                        if open.as_ref() != Some(&id) {
                            self.engine.close_book(&id);
                        } else if self.screen == Screen::Reading {
                            // Its pages, contents and marks are those of the other edition.
                            self.reload();
                            self.open_reader(&id, false);
                        }
                        self.pictures.forget(&self.folders.cover_file(&id));
                        self.looks.forget(&id);
                        // Another edition can have other pages.
                        let before = self.counts.len();
                        self.counts.retain(|key, _| !key.starts_with(id.as_str()));
                        if self.counts.len() != before {
                            self.counts_dirty = true;
                            self.save_counts();
                        }
                        self.counts_asked.retain(|key| !key.starts_with(id.as_str()));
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
                            // One that was removed before keeps the cover it had.
                            card.cover = card.cover.take().or(colour);
                        });
                        self.import.new.push(id);
                    }
                    Err(_) => self.import.unreadable.push(name),
                }
            }
            Done::Dictionary(name) => {
                self.import.dictionary = Some(name.is_some());
                self.take_dictionary(name);
            }
            Done::AllArrived => {
                self.import.running = self.import.running.saturating_sub(1);
                self.reload();
                if self.import.running == 0 && self.screen != Screen::Reading {
                    self.show_import();
                }
            }
        }
    }

    pub(crate) fn reload(&mut self) {
        match Library::load(&self.engine, &self.folders, self.settings.covers == Covers::Plain) {
            Ok(lib) => self.lib = lib,
            Err(err) => self.notice = Some(format!("The library could not be read ({err}).")),
        }
    }

    /// Pages of a book by [`CountJob::key`], asked for if they are not known yet.
    pub(crate) fn count(&mut self, job: CountJob) -> Option<Counts> {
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
        self.zones.push(Zone { said: self.cv.said_so_far(), area: self.cv.clip().meet(&area), action, cover: None });
    }

    pub(crate) fn is_under_mouse(&mut self, area: &Rect) -> bool {
        let clipped = area.meet(&self.cv.clip());
        self.hover_areas.push(clipped);
        self.mouse.is_some_and(|(x, y)| clipped.has(x, y))
    }

    /// Whether the window needs a redraw after recent inputs.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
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

    /// Height of the top navigation bar, including any system status bar above it.
    pub(crate) fn nav_top(&self) -> f32 {
        NAV + self.phone.insets.top
    }

    /// The main places.
    pub(crate) fn nav(&mut self) {
        self.nav_within(self.cv.width);
    }

    /// The same, in the left part of the window.
    pub(crate) fn nav_within(&mut self, width: f32) {
        let Palette { page, ink, quiet, .. } = self.palette();
        let top_inset = self.phone.insets.top;
        if top_inset > 0.0 {
            self.cv.fill(Rect::new(0.0, 0.0, width, top_inset), page);
        }
        let top = 22.0 + top_inset;
        if self.lib.books.is_empty() {
            let mut x = EDGE;
            for (name, action, screen) in [
                ("Add books", Action::Go(Screen::Add), Screen::Add),
                ("Settings", Action::OpenSettings, Screen::Settings),
            ] {
                let ink = if self.screen == screen { ink } else { quiet };
                x += self.button((x, top, 44.0), name, Type::size(15.0), ink, action) + 32.0;
            }
            return;
        }
        let places = [
            ("Shelves", Action::Go(Screen::Shelves), Screen::Shelves),
            ("All books", Action::Go(Screen::All), Screen::All),
            ("Notes", Action::Go(Screen::Notes), Screen::Notes),
            ("Settings", Action::OpenSettings, Screen::Settings),
        ];
        let mut x = EDGE;
        for (name, action, screen) in places {
            let ink = if self.screen == screen { ink } else { quiet };
            x += self.button((x, top, 44.0), name, Type::size(15.0), ink, action) + 32.0;
        }
        let edge = if width < self.cv.width { 40.0 } else { EDGE };
        self.nav_signs(width - edge, 44.0 + top_inset);
    }

    /// The signs for searching and for adding books, up to `right`.
    pub(crate) fn nav_signs(&mut self, right: f32, middle: f32) {
        let ink = self.palette().ink;
        let (find, add) = ((right - 56.0, middle), (right - 8.0, middle));
        self.cv.magnifier(find, ink);
        self.cv.plus(add, ink);
        let around = |(x, y): (f32, f32)| Rect::new(x - 22.0, y - 22.0, 44.0, 44.0);
        self.zone(around(find), Action::Search);
        let pick = if self.is_phone() { Action::Request(Request::PickFiles) } else { Action::AddBooks };
        self.zone(around(add), pick);
    }

    /// The main colour of a book's cover, so that a line of it can be seen on the page.
    pub(crate) fn line_colour(&mut self, index: usize) -> Ink {
        let palette = self.palette();
        self.look_into(index);
        let colour = self.looks.colour(&self.lib.books[index]);
        colour.map_or(palette.quiet, |c| seen_on(c, palette.page, palette.ink))
    }

    /// Find out what is not known yet about how a book looks from the side.
    pub(crate) fn look_into(&mut self, index: usize) {
        if let Some(job) = self.looks.missing(&self.lib.books[index], &self.folders) {
            self.workers.look(job);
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
        self.scrolls.insert(id, Scroll { at, target: at, limit: f32::MAX });
    }

    pub(crate) fn field_text(&self, id: FieldId) -> &str {
        self.fields.get(&id).map_or("", |f| f.text.as_str())
    }

    /// A field with what an input method is putting together at its caret.
    pub(crate) fn composed_field(&mut self, id: FieldId) -> Field {
        let mut field = self.fields.entry(id).or_default().clone();
        if self.field == Some(id) && !self.composing.is_empty() {
            field.delete_selection();
            field.text.insert_str(field.caret, &self.composing);
            field.caret += self.composing.len();
        }
        field
    }

    /// A line that can be typed in, without a box around it.
    pub(crate) fn draw_field(&mut self, id: FieldId, area: Rect, t: Type, hint: &str) {
        let Palette { ink, quiet, .. } = self.palette();
        let field = self.composed_field(id);
        let baseline = area.y + self.cv.setter.baseline(t, area.h);
        let is_active = self.field == Some(id);
        let to_caret = self.text_width(&field.text[..field.caret], t);
        // Keep the caret in sight in text that is wider than the field.
        let shift = if is_active { (to_caret + 4.0 - area.w).max(0.0) } else { 0.0 };
        self.field_areas.insert(id, (area, t, shift));
        self.cv.push_clip(Rect::new(area.x - 4.0, area.y - area.h, area.w + 8.0, area.h * 3.0));
        let selection = is_active.then(|| field.selection()).flatten();
        if let Some(sel) = &selection {
            let from = area.x - shift + self.text_width(&field.text[..sel.start], t);
            let to = area.x - shift + self.text_width(&field.text[..sel.end], t);
            let mark = Rect::new(from, baseline - t.size * 0.78, (to - from).max(2.0), t.size * 1.04);
            self.cv.fill(mark, ink.faded(0.14));
        }
        if field.text.is_empty() {
            self.cv.text(area.x, baseline, hint, t, quiet);
        } else if !is_active && self.text_width(&field.text, t) > area.w {
            let shortened = self.cv.setter.shorten(&field.text, t, area.w);
            self.cv.text(area.x, baseline, &shortened, t, ink);
        } else {
            self.cv.text(area.x - shift, baseline, &field.text, t, ink);
        }
        if is_active {
            let caret = Rect::new(
                area.x - shift + to_caret,
                baseline - t.size * 0.72,
                (t.size / 32.0).clamp(1.5, 4.0),
                t.size * 0.86,
            );
            if selection.is_none() {
                self.cv.fill(caret, ink);
            }
            self.caret_area = Some(caret);
            if !self.composing.is_empty() {
                let from = field.caret - self.composing.len();
                let from = self.text_width(&field.text[..from], t);
                let x = area.x - shift + from;
                self.cv.rule(x, baseline + t.size * 0.2, to_caret - from, ink);
            }
        }
        self.zone(area, Action::Focus(id));
        self.cv.pop_clip();
    }

    /// Text of several lines while it is typed. `lines` is how it is divided.
    pub(crate) fn draw_typing(
        &mut self,
        id: FieldId,
        area: Rect,
        leading: f32,
        is_right: bool,
        lines: Vec<Range<usize>>,
        hint: &str,
    ) {
        let red = self.palette().red;
        let t = self.typed();
        let field = self.composed_field(id);
        let selection = (self.field == Some(id)).then(|| field.selection()).flatten();
        let at = line_at(&lines, field.caret);
        let room = (area.h / leading).round().max(1.0) as usize;
        let first = (at + 1).saturating_sub(room);
        let typing = Typing { area, leading, is_right, lines, first };
        if field.text.is_empty() {
            let width = self.text_width(hint, t);
            let x = if is_right { area.x + area.w - width } else { area.x };
            self.cv.text_in(x, area.y, leading, hint, t, red.faded(0.65));
        }
        let composing = self.composing.clone();
        for (i, line) in typing.lines.iter().enumerate().skip(first).take(room) {
            let y = area.y + (i - first) as f32 * leading;
            let x = self.typed_x(&typing, &field.text, i);
            let baseline = y + self.cv.setter.baseline(t, leading);
            if let Some(sel) = selection.as_ref().filter(|s| s.start < line.end && s.end > line.start) {
                let from = sel.start.max(line.start);
                let mut to = sel.end.min(line.end);
                if typing.is_right && i + 1 < typing.lines.len() {
                    let trimmed = line.start + field.text[line.clone()].trim_end().len();
                    to = to.min(trimmed);
                }
                let left = x + self.text_width(&field.text[line.start..from], t);
                let width = self.text_width(&field.text[from..to.max(from)], t).max(2.0);
                let mark = Rect::new(left, baseline - t.size * 0.78, width, t.size * 1.04);
                self.cv.fill(mark, red.faded(0.16));
            }
            self.cv.text_in(x, y, leading, &field.text[line.clone()], t, red);
            if i == at {
                let x = x + self.text_width(&field.text[line.start..field.caret], t);
                let caret = Rect::new(x, baseline - t.size * 0.76, 1.5, t.size * 0.98);
                if selection.is_none() {
                    self.cv.fill(caret, red);
                }
                self.caret_area = Some(caret);
                if !composing.is_empty() {
                    let width = self.text_width(&composing, t);
                    self.cv.rule(x - width, baseline + 4.0, width, red);
                }
            }
        }
        let around = Rect::new(area.x - 4.0, area.y - 4.0, area.w + 8.0, area.h + leading);
        self.zone(around, Action::Focus(id));
        self.typing = Some(typing);
    }

    /// How a note is set while it is typed, which is also how it stays.
    pub(crate) fn typed(&self) -> Type {
        Type::page(if self.is_phone() { 24.0 } else { 18.0 })
    }

    /// Where a line that is being typed starts.
    fn typed_x(&self, typing: &Typing, text: &str, line: usize) -> f32 {
        let Typing { area, lines, .. } = typing;
        let t = self.typed();
        if !typing.is_right {
            return area.x;
        }
        let mut words = &text[lines[line].clone()];
        // The space at the end shows only where the next word will be typed.
        if line + 1 < lines.len() {
            words = words.trim_end();
        }
        area.x + area.w - self.text_width(words, t)
    }

    /// Move the caret to the place in a line that is nearest to `x`.
    fn put_caret(&mut self, id: FieldId, line: usize, x: f32, select: bool) {
        if !self.composing.is_empty() {
            return; // The lines are not those of the text yet.
        }
        let Some(typing) = &self.typing else { return };
        let Some(field) = self.fields.get(&id) else { return };
        let Some(range) = typing.lines.get(line).filter(|r| r.end <= field.text.len()) else { return };
        let t = self.typed();
        let text = &field.text[range.clone()];
        let from = self.typed_x(typing, &field.text, line);
        // Behind the last space of a line is the start of the next one.
        let end = if line + 1 < typing.lines.len() { text.trim_end().len() } else { text.len() };
        let places = letters(text).map(|(i, _)| i).filter(|&i| i < end).chain([end]);
        let distance = |i: &usize| (from + self.text_width(&text[..*i], t) - x).abs();
        let caret = places.min_by(|a, b| distance(a).total_cmp(&distance(b)));
        let caret = range.start + caret.unwrap_or(0);
        if let Some(field) = self.fields.get_mut(&id) {
            field.move_to(caret, select);
        }
    }

    /// Put or extend the caret in a field at `(x, y)`.
    fn place_field_caret(&mut self, id: FieldId, x: f32, y: f32, select: bool) {
        if id == FieldId::Note {
            let Some(typing) = &self.typing else { return };
            if typing.lines.is_empty() {
                return;
            }
            let row = ((y - typing.area.y) / typing.leading).floor().max(0.0) as usize;
            let line = (typing.first + row).min(typing.lines.len() - 1);
            return self.put_caret(id, line, x, select);
        }
        if !self.composing.is_empty() {
            return;
        }
        let Some((area, t, shift)) = self.field_areas.get(&id).copied() else { return };
        let Some(text) = self.fields.get(&id).map(|f| f.text.clone()) else { return };
        let from = area.x - shift;
        let places = letters(&text).map(|(i, _)| i).chain([text.len()]);
        let distance = |i: &usize| (from + self.text_width(&text[..*i], t) - x).abs();
        let caret = places.min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(text.len());
        if let Some(field) = self.fields.get_mut(&id) {
            field.move_to(caret, select);
        }
    }

    /// One line up or down in a text of several lines.
    fn move_caret(&mut self, id: FieldId, by: i32, select: bool) {
        if !self.composing.is_empty() {
            return; // The lines are not those of the text yet.
        }
        let (Some(typing), Some(field)) = (&self.typing, self.fields.get(&id)) else { return };
        let at = line_at(&typing.lines, field.caret);
        let to = at as i32 + by;
        if to < 0 || to as usize >= typing.lines.len() {
            let end = field.text.len();
            if let Some(field) = self.fields.get_mut(&id) {
                field.move_to(if by < 0 { 0 } else { end }, select);
            }
            return;
        }
        let before = &field.text[typing.lines[at].start..field.caret];
        let x = self.typed_x(typing, &field.text, at) + self.text_width(before, self.typed());
        self.put_caret(id, to as usize, x, select);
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
                    let said = self.cv.said.take();
                    covers::draw_plain(&mut self.cv, &PLAIN[i], &title, &author, r);
                    self.cv.said = said;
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
        // The same wherever it is, so that it is prepared once while it moves.
        let pixels = |length: f32| (length * self.cv.scale()).round().max(1.0) as u32;
        let (width, height) = (pixels(r.w), pixels(r.h));
        let version = self.pictures.version(&file);
        self.pictures.get(PictureKey { file, inside, width, height, version })
    }

    /// A line around the button chosen with the Tab key.
    fn draw_chosen(&mut self, ink: Ink) {
        let Some(chosen) = &self.chosen else { return };
        match self.chosen_zone(chosen) {
            Some(zone) => {
                let a = zone.area;
                let around = Rect::new(a.x - 3.0, a.y - 1.0, a.w + 6.0, a.h + 2.0);
                self.cv.outline(around, ink);
            }
            None => self.chosen = None,
        }
    }

    // ── Input ────────────────────────────────────────────────────────────────

    fn chosen_zone(&self, (action, nth): &(Action, usize)) -> Option<&Zone> {
        self.zones.iter().filter(|z| z.action == *action).nth(*nth)
    }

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
        match zone {
            Some(zone) => matches!(zone.action, Action::Focus(_)),
            None => self.screen == Screen::Reading && self.is_over_text,
        }
    }

    /// Whether typing goes into a field.
    pub fn is_typing(&self) -> bool {
        self.field.is_some()
    }

    /// Handle what the person did. The window should be drawn again afterwards.
    pub fn input(&mut self, input: Input) {
        if !matches!(input, Input::Move(..) | Input::Leave) {
            self.dirty = true;
        }
        match input {
            Input::Move(x, y) => {
                let old = self.mouse;
                self.mouse = Some((x, y));
                if let Some((Track::Size, area)) = self.active_track {
                    self.slide_size(((x - area.x) / area.w.max(1.0)).clamp(0.0, 1.0));
                    self.dirty = true;
                    return;
                }
                if let Some(id) = self.dragging_field {
                    self.place_field_caret(id, x, y, true);
                    self.dirty = true;
                    return;
                }
                self.point_at(x, y);
                let is_dragging = self.reader.as_ref().is_some_and(|r| r.marks.is_dragging());
                self.drag_to(x, y);
                let hover_changed = self.hover_areas.iter().any(|r| {
                    old.is_some_and(|(ox, oy)| r.has(ox, oy)) != r.has(x, y)
                });
                if is_dragging || hover_changed {
                    self.dirty = true;
                }
            }
            Input::Leave => {
                self.active_track = None;
                self.dragging_field = None;
                let old = self.mouse.take();
                if old.is_some_and(|(ox, oy)| self.hover_areas.iter().any(|r| r.has(ox, oy))) {
                    self.dirty = true;
                }
            }
            Input::Press => {
                self.chosen = None;
                self.dragging_field = None;
                if let Some((x, y)) = self.mouse {
                    let hit = self.tracks.iter().find(|(area, track)| {
                        *track == Track::Size
                            && Rect::new(area.x - 8.0, area.y, area.w + 16.0, area.h).has(x, y)
                    });
                    if let Some(&(area, track)) = hit {
                        self.active_track = Some((track, area));
                        self.slide_size(((x - area.x) / area.w.max(1.0)).clamp(0.0, 1.0));
                        self.pressed = None;
                        return;
                    }
                }
                let zone = self.mouse.and_then(|(x, y)| self.zone_at(x, y)).cloned();
                self.pressed = zone.map(|z| z.action);
                if let (Some(Action::Focus(id)), Some((x, y))) = (self.pressed.clone(), self.mouse) {
                    if self.field == Some(id) {
                        self.place_field_caret(id, x, y, false);
                        self.dragging_field = Some(id);
                        self.pressed = None;
                        return;
                    }
                }
                // Pressing anything else ends the naming of a shelf.
                if self.field == Some(FieldId::ShelfName)
                    && matches!(self.screen, Screen::Edit(_) | Screen::Shelves | Screen::Shelf(_))
                    && !matches!(self.pressed, Some(Action::KeepShelf | Action::CancelShelf | Action::Focus(_)))
                {
                    self.field = None;
                    self.notice = None;
                }
                if self.screen == Screen::Reading {
                    self.notice = None;
                }
                if !matches!(self.pressed, Some(Action::Focus(_)))
                    && !matches!(self.screen, Screen::All | Screen::Arrivals | Screen::Notes)
                {
                    self.leave_field();
                }
                if self.screen == Screen::Reading {
                    if let (None, Some((x, y))) = (&self.pressed, self.mouse) {
                        self.start_drag(x, y);
                    }
                }
            }
            Input::Release => {
                let pressed = self.pressed.take();
                if self.active_track.take().is_some() {
                    return;
                }
                if self.dragging_field.take().is_some() {
                    return;
                }
                if self.end_drag() {
                    return;
                }
                let Some((x, y)) = self.mouse else { return };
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
            Input::Text(text) => {
                self.composing.clear();
                self.type_text(&text);
            }
            Input::Compose(text) => {
                // The first letters of a search in the library, as in `type_text`.
                if !text.is_empty() && self.field.is_none() && self.is_ready_to_search() {
                    self.go(Screen::All);
                }
                self.composing = if self.field.is_some() { text } else { String::new() };
            }
            Input::Drop(path) => self.add(vec![path]),
            Input::NavigateBack => {
                let has_link_back = self.screen == Screen::Reading
                    && !self.has_panel()
                    && !self.is_writing()
                    && self.reader.as_ref().is_some_and(|r| !r.history.is_empty());
                if has_link_back {
                    self.go_back();
                } else {
                    self.key(Key::Escape);
                }
            }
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
            .or_else(|| areas.first().filter(|(id, _)| !sideways_only || id.is_row()));
        if let Some((id, _)) = found {
            let scroll = self.scrolls.entry(id.clone()).or_default();
            scroll.target -= if sideways_only { dx } else { dy };
            if is_smooth {
                // A touchpad already moves smoothly.
                scroll.target = scroll.target.clamp(0.0, scroll.limit);
                scroll.at = scroll.target;
            }
        } else if self.screen == Screen::Reading {
            self.wheel_pages(if sideways_only { dx } else { dy }, is_smooth);
        }
    }

    fn is_ready_to_search(&self) -> bool {
        matches!(self.screen, Screen::Shelves | Screen::Shelf(_) | Screen::Book(_))
    }

    fn type_text(&mut self, text: &str) {
        self.chosen = None;
        if let Some(id) = self.field {
            if !self.fields.entry(id).or_default().insert(text, id.limit()) {
                self.notice = Some(format!("Not all of that fits here. There is room for {} letters.", id.limit()));
            }
            self.field_changed(id);
            return;
        }
        match (self.screen.clone(), text) {
            (Screen::Reading, " ") => self.turn(1),
            (Screen::Reading, "t" | "T") => self.do_action(Action::Panel(Panel::Type), None),
            (Screen::Reading, "n" | "N") => self.do_action(Action::ToggleNotes, None),
            (Screen::Reading, "f" | "F" | "/") => self.do_action(Action::Panel(Panel::Find), None),
            (Screen::Reading, "b" | "B") => self.do_action(Action::ToggleBookmark, None),
            (Screen::Reading, "r" | "R") => self.do_action(Action::ReadAloud, None),
            (Screen::Reading, "c" | "C") => self.do_action(Action::Panel(Panel::Contents), None),
            // Typing anywhere in the library looks for a book.
            (_, text)
                if self.is_ready_to_search()
                    && !text.trim().is_empty()
                    && !text.chars().any(char::is_control) =>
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
                    self.current = found.first().map(|&i| self.lib.books[i].id.clone());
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
            FieldId::FindNotes => self.scroll_from(ScrollId::Notes, 0.0),
            FieldId::FindInBook => self.find_in_book(),
            FieldId::ShelfName | FieldId::Note => {}
        }
    }

    pub(crate) fn leave_field(&mut self) {
        if self.field == Some(FieldId::Note) {
            self.field = None;
            self.typing = None;
            self.composing.clear();
            return self.keep_note();
        }
        if self.field == Some(FieldId::FindInBook) {
            self.field = None;
            return self.composing.clear();
        }
        let Some(id @ (FieldId::Title | FieldId::Author)) = self.field else { return };
        self.field = None;
        self.composing.clear();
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
            Key::Command('a') if self.field.is_some() => {
                self.composing.clear();
                if let Some(field) = self.field.and_then(|id| self.fields.get_mut(&id)) {
                    field.select_all();
                }
                return;
            }
            Key::Command('c') if self.field.is_some() => {
                if let Some(text) = self
                    .field
                    .and_then(|id| self.fields.get(&id))
                    .and_then(Field::selected_text)
                    .map(str::to_string)
                {
                    self.requests.push(Request::Copy(text));
                }
                return;
            }
            Key::Command('x') if self.field.is_some() => {
                if let Some(id) = self.field {
                    self.composing.clear();
                    let cut = self.fields.get_mut(&id).and_then(|field| {
                        let text = field.selected_text()?.to_string();
                        field.delete_selection();
                        Some(text)
                    });
                    if let Some(text) = cut {
                        self.requests.push(Request::Copy(text));
                        self.field_changed(id);
                    }
                }
                return;
            }
            Key::Command('v') if self.field.is_some() => return self.requests.push(Request::Paste),
            Key::Command('c') if self.screen == Screen::Reading => return self.copy_passage(),
            Key::Command('f') if self.screen != Screen::Reading => return self.go(Screen::All),
            Key::Command('f') if self.is_finding() => return self.field = Some(FieldId::FindInBook),
            Key::Command('f') => return self.toggle_panel(Panel::Find),
            Key::Tab | Key::BackTab => return self.choose_next(key == Key::Tab),
            Key::Enter => {
                // In a field it means that the text is finished.
                let chosen = self.chosen.as_ref().filter(|(a, _)| !matches!(a, Action::Focus(_)));
                if let Some(zone) = chosen.and_then(|c| self.chosen_zone(c)).cloned() {
                    return self.press(zone);
                }
            }
            _ => self.chosen = None,
        }
        if let Some(id) = self.field {
            if id == FieldId::Note
                && matches!(key, Key::Up | Key::Down | Key::SelectUp | Key::SelectDown)
            {
                let by = if matches!(key, Key::Up | Key::SelectUp) { -1 } else { 1 };
                let select = matches!(key, Key::SelectUp | Key::SelectDown);
                return self.move_caret(id, by, select);
            }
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
                (FieldId::Title | FieldId::Author | FieldId::Note, Key::Enter | Key::Escape) => {
                    return self.leave_field();
                }
                (FieldId::FindInBook, Key::Enter) => return self.go_to_next_found(),
                (FieldId::FindInBook, Key::Up | Key::Down | Key::PageUp | Key::PageDown) => {
                    let page = self.cv.height - 240.0;
                    let step = match key {
                        Key::Up => -80.0,
                        Key::Down => 80.0,
                        Key::PageUp => -page,
                        _ => page,
                    };
                    return self.scrolls.entry(ScrollId::Found).or_default().target += step;
                }
                (FieldId::Find | FieldId::FindNotes, Key::Escape) if !self.field_text(id).is_empty() => {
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
                let from_start = self.lib.get(&id).is_none_or(|b| !b.is_being_read());
                self.do_action(Action::Read { book_id: id, from_start }, None);
            }
            (Screen::Book(_), Key::Escape) => self.leave_book(),
            (Screen::Edit(id), Key::Escape) => {
                let back = self.before_edit(&id);
                self.go(back);
            }
            (Screen::Shelves, Key::Escape) => {}
            (Screen::Settings, Key::Escape) => self.leave_settings(),
            (_, Key::Escape) => self.go(Screen::Shelves),
            (Screen::Shelves | Screen::Notes | Screen::Settings, key) => {
                let step = match key {
                    Key::Up => -160.0,
                    Key::Down => 160.0,
                    Key::PageUp => 160.0 - self.cv.height,
                    Key::PageDown => self.cv.height - 160.0,
                    Key::Home => f32::MIN / 4.0,
                    Key::End => f32::MAX / 4.0,
                    _ => return,
                };
                let id = match self.screen {
                    Screen::Notes => ScrollId::Notes,
                    Screen::Settings => ScrollId::Settings,
                    _ => ScrollId::Shelves,
                };
                self.scrolls.entry(id).or_default().target += step;
            }
            (Screen::Shelf(kind), Key::Left | Key::Right) => {
                let step = if key == Key::Left { -400.0 } else { 400.0 };
                self.scrolls.entry(ScrollId::Shelf(kind)).or_default().target += step;
            }
            _ => {}
        }
    }

    fn choose_next(&mut self, forward: bool) {
        let is_button = |z: &&Zone| z.action != Action::Nothing && z.area.w > 0.0 && z.area.h > 0.0;
        // With how many before it do the same.
        let mut seen: Vec<&Action> = Vec::new();
        let mut zones: Vec<(&Zone, usize)> = Vec::new();
        for zone in &self.zones {
            let nth = seen.iter().filter(|a| **a == &zone.action).count();
            seen.push(&zone.action);
            if is_button(&zone) {
                zones.push((zone, nth));
            }
        }
        // In reading order. Zones are in the order in which they were drawn.
        zones.sort_by(|(a, _), (b, _)| {
            let row = |z: &Zone| (z.area.y / 40.0) as i32;
            row(a).cmp(&row(b)).then(a.area.x.total_cmp(&b.area.x))
        });
        if zones.is_empty() {
            return;
        }
        let is_chosen = |(z, nth): &(&Zone, usize)| {
            self.chosen.as_ref().is_some_and(|c| (&c.0, c.1) == (&z.action, *nth))
        };
        let at = zones.iter().position(is_chosen);
        let next = match (at, forward) {
            (None, true) => 0,
            (None, false) => zones.len() - 1,
            (Some(at), true) => (at + 1) % zones.len(),
            (Some(at), false) => (at + zones.len() - 1) % zones.len(),
        };
        let chosen = (zones[next].0.action.clone(), zones[next].1);
        self.leave_field();
        if let Action::Focus(id) = chosen.0 {
            self.field = Some(id);
        }
        self.chosen = Some(chosen);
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

    /// Return from [`Screen::Book`] to where it was opened from.
    pub(crate) fn leave_book(&mut self) {
        match self.before_book.take() {
            Some(Screen::All) => {
                let sought = self.fields.get(&FieldId::Find).cloned().unwrap_or_default();
                let on_phone = self.is_phone();
                self.go(Screen::All);
                self.fields.insert(FieldId::Find, sought);
                if on_phone {
                    self.field = None;
                }
            }
            Some(screen @ (Screen::Shelf(_) | Screen::Notes)) => self.go(screen),
            _ => self.go(Screen::Shelves),
        }
    }

    /// Show another screen.
    pub(crate) fn go(&mut self, screen: Screen) {
        self.leave_field();
        self.field = None;
        self.composing.clear();
        self.growth = None;
        self.notice = None;
        self.removed_shelf = None;
        self.turned = None;
        self.chosen = None;
        if matches!(screen, Screen::Book(_))
            && matches!(self.screen, Screen::Shelves | Screen::Shelf(_) | Screen::All | Screen::Notes)
        {
            self.before_book = Some(self.screen.clone());
        } else if !matches!(screen, Screen::Book(_) | Screen::Edit(_) | Screen::Reading | Screen::Removed(_)) {
            self.before_book = None;
        }
        if matches!(screen, Screen::Edit(_)) && !matches!(self.screen, Screen::Edit(_) | Screen::Removed(_)) {
            self.edit_from_arrivals = self.screen == Screen::Arrivals;
        }
        if self.screen == Screen::Arrivals && screen != Screen::Arrivals {
            self.fields.remove(&FieldId::ShelfName);
        }
        // Once the person has moved on, "New" is about whatever is on no shelf.
        let is_elsewhere = matches!(screen, Screen::Shelves | Screen::Shelf(_) | Screen::All | Screen::Notes | Screen::Settings);
        if is_elsewhere && self.import.running == 0 {
            self.import = Import::default();
        }
        match &screen {
            Screen::All => {
                self.field = Some(FieldId::Find);
                self.fields.insert(FieldId::Find, Field::default());
                if self.current.is_none() {
                    self.current = self.lib.books.first().map(|b| b.id.clone());
                }
            }
            Screen::Notes => {
                self.load_notebook();
                self.field = Some(FieldId::FindNotes);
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
            Action::Search => self.go(Screen::All),
            Action::Request(request) => self.requests.push(request),
            Action::OpenBook(id) => {
                self.go(Screen::Book(id));
                self.growth = cover.map(|r| (Instant::now(), r));
            }
            Action::TurnRound(id) => {
                self.turned = (self.turned.as_ref() != Some(&id)).then_some(id);
            }
            Action::MarkFinished(id) => {
                let progress = self.lib.get(&id).and_then(|b| b.progress.as_ref());
                let place = progress.map_or(Place::default(), |p| Place::from(&p.locator)).locator();
                if let Err(err) = self.engine.set_reading_progress(&id, place, 1.0) {
                    self.notice = Some(format!("That could not be saved ({err})."));
                }
                self.reload();
            }
            Action::Step(by) => {
                let mut order = Vec::new();
                for index in self.lib.rows().into_iter().flat_map(|r| r.books) {
                    if !order.contains(&index) {
                        order.push(index);
                    }
                }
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
                let current = match &self.screen {
                    Screen::Shelf(ShelfKind::Named(id)) => {
                        self.lib.shelves.iter().find(|s| s.id == *id).map(|s| s.name.as_str())
                    }
                    _ => None,
                };
                self.fields.insert(FieldId::ShelfName, Field::new(current.unwrap_or_default()));
                self.field = Some(FieldId::ShelfName);
                self.notice = None;
                self.removed_shelf = None;
            }
            Action::CancelShelf => {
                self.field = None;
                self.notice = None;
            }
            Action::KeepShelf => {
                let name = self.field_text(FieldId::ShelfName).trim().to_string();
                if name.is_empty() {
                    return;
                }
                if let Screen::Shelf(ShelfKind::Named(id)) = self.screen.clone() {
                    let unchanged = self.lib.shelves.iter().any(|s| s.id == id && s.name == name);
                    if unchanged {
                        self.field = None;
                        self.notice = None;
                        return;
                    }
                    if let Some(why) = reserved_shelf_reason(&name) {
                        self.notice = Some(why.into());
                        return;
                    }
                    let taken = self
                        .lib
                        .shelves
                        .iter()
                        .any(|s| s.id != id && s.name.eq_ignore_ascii_case(&name));
                    if taken {
                        self.notice = Some("There is already a shelf by that name.".into());
                        return;
                    }
                    match self.engine.rename_shelf(&id, &name) {
                        Ok(_) => {
                            self.field = None;
                            self.notice = None;
                            self.reload();
                        }
                        Err(_) => self.notice = Some("There is already a shelf by that name.".into()),
                    }
                    return;
                }
                if let Some(why) = reserved_shelf_reason(&name) {
                    self.notice = Some(why.into());
                    return;
                }
                let existing = self
                    .lib
                    .shelves
                    .iter()
                    .find(|s| s.name.eq_ignore_ascii_case(&name))
                    .cloned();
                if self.screen == Screen::Shelves && existing.is_some() {
                    self.notice = Some("There is already a shelf by that name.".into());
                    return;
                }
                let created = match existing {
                    Some(shelf) => Ok(shelf),
                    None => self.engine.create_shelf(&name),
                };
                match created {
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
                let name = self.lib.shelves.iter().find(|s| s.id == id).map(|s| s.name.clone());
                let books = self.lib.books_of_shelf(&id);
                match self.engine.delete_shelf(&id) {
                    Ok(_) => {
                        self.reload();
                        self.go(Screen::Shelves);
                        self.removed_shelf = name.map(|name| RemovedShelf { name, books });
                    }
                    Err(err) => {
                        self.notice = Some(format!("The shelf could not be removed ({err})."));
                    }
                }
            }
            Action::UndoRemoveShelf => {
                let Some(removed) = self.removed_shelf.take() else { return };
                match self.engine.create_shelf(&removed.name) {
                    Ok(shelf) => {
                        for book_id in removed.books {
                            let is_unplaced = self
                                .lib
                                .get(&book_id)
                                .is_some_and(|b| b.card.shelf_id.is_none());
                            if is_unplaced {
                                self.change_card(&book_id, |card| {
                                    card.shelf_id = Some(shelf.id.clone());
                                });
                            }
                        }
                        self.reload();
                    }
                    Err(err) => {
                        self.notice = Some(format!("The shelf could not be restored ({err})."));
                    }
                }
            }
            Action::Remove(id) => {
                self.leave_field();
                // The file and the card stay, so this can be undone.
                match self.engine.delete_book(&id) {
                    Ok(_) => self.go(Screen::Removed(id)),
                    Err(err) => self.notice = Some(format!("The book could not be removed ({err}).")),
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
                let was_active = self.field == Some(id);
                if !was_active {
                    self.leave_field();
                    self.field = Some(id);
                }
                if id == FieldId::Note {
                    let Some((x, y)) = self.mouse else { return };
                    return self.place_field_caret(id, x, y, false);
                }
                if id == FieldId::ShelfName && matches!(self.screen, Screen::Edit(_)) {
                    self.scroll_to(ScrollId::Edit, f32::MAX / 4.0);
                }
                let placed = self
                    .mouse
                    .filter(|_| self.composing.is_empty())
                    .zip(self.field_areas.get(&id).copied());
                if let (Some(((x, _), (area, t, shift))), Some(text)) =
                    (placed, self.fields.get(&id).map(|f| f.text.clone()))
                {
                    let is_shortened = !was_active && self.text_width(&text, t) > area.w;
                    let caret = if is_shortened && x >= area.x + area.w - 24.0 {
                        text.len()
                    } else {
                        let from = area.x - shift;
                        let places = letters(&text).map(|(i, _)| i).chain([text.len()]);
                        let distance = |i: &usize| (from + self.text_width(&text[..*i], t) - x).abs();
                        places.min_by(|a, b| distance(a).total_cmp(&distance(b))).unwrap_or(text.len())
                    };
                    if let Some(field) = self.fields.get_mut(&id) {
                        field.move_to(caret, false);
                    }
                    return;
                }
                if let Some(field) = self.fields.get_mut(&id) {
                    field.move_to(field.text.len(), false);
                }
            }
            Action::TurnBack => self.turn(-1),
            Action::TurnOn => self.turn(1),
            Action::Close => {
                self.close_reader();
                if matches!(self.screen, Screen::Book(_)) {
                    self.go(Screen::Shelves);
                }
            }
            Action::LeaveBook => self.leave_book(),
            Action::GoBack => self.go_back(),
            Action::Panel(panel) => self.toggle_panel(panel),
            Action::Choose(choice) => self.choose(choice),
            Action::OpenSettings => self.open_settings(),
            Action::LeaveSettings => self.leave_settings(),
            Action::OpenHours(end) => {
                let hour = &mut self.settings_page.hour;
                *hour = (*hour != Some(end)).then_some(end);
                self.settings_page.is_hour_new = self.settings_page.hour.is_some();
            }
            Action::ToggleCredits => {
                self.settings_page.shows_credits = !self.settings_page.shows_credits;
            }
            Action::ResetSettings => self.reset_settings(),
            Action::UndoReset => self.undo_reset(),
            Action::Contents(index) => self.go_to_entry(index),
            Action::ToggleBookmark => self.toggle_bookmark(),
            Action::GoToBookmark(nth) => self.go_to_bookmark(nth),
            Action::GoToFound(nth) => self.go_to_found(nth),
            Action::GoTo(place) => self.go_to(place, true),
            Action::Mark(colour) => {
                self.mark_passage(colour);
            }
            Action::WriteOnPassage => self.write_on_passage(),
            Action::WriteNote(id) => self.write_note(&id),
            Action::FinishNote => self.leave_field(),
            Action::CopyPassage => self.copy_passage(),
            Action::LookUp => self.look_up(),
            Action::ReadAloud => self.toggle_aloud(),
            Action::GetDictionary => self.get_dictionary(),
            Action::RemoveMark => self.remove_mark(),
            Action::RestoreMark => self.restore_mark(),
            Action::ToggleNotes => self.toggle_notes(),
            Action::OpenMark { book_id, mark_id } => self.open_at_mark(&book_id, &mark_id),
            Action::ShowColour(colour) => self.show_colour(colour),
            Action::SaveNotes => self.save_notes(),
        }
    }

    fn shelf_chosen(&mut self, id: String, name: String) {
        self.field = None;
        self.notice = None;
        match self.screen.clone() {
            Screen::Edit(book_id) => {
                self.change_card(&book_id, |card| card.shelf_id = Some(id));
                self.reload();
            }
            Screen::Shelves => self.reload(),
            _ => self.put_arrivals(Some((id, name))),
        }
    }

    pub(crate) fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        if let Err(err) = self.settings.save(&self.folders.settings()) {
            self.notice = Some(format!("The setting could not be saved ({err})."));
        }
    }

    /// Use a picture from a file as the cover of a book.
    pub fn choose_cover(&mut self, book_id: &str, path: &std::path::Path) {
        self.workers.cover(book_id.to_string(), path.to_path_buf());
    }

    /// Save what is not saved yet, before the window closes.
    pub fn finish(&mut self) {
        self.stop_aloud();
        self.leave_field();
        self.save_place();
        self.save_counts();
    }

    fn save_counts(&mut self) {
        if !self.counts_dirty {
            return;
        }
        self.counts_dirty = false;
        let kept: HashMap<&str, &Counts> = self
            .counts
            .iter()
            .filter(|(k, _)| k.ends_with("|[]"))
            .take(MAX_SAVED_COUNTS)
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        if let Ok(json) = serde_json::to_vec(&kept) {
            let _ = crate::library::write_whole(&self.folders.counts(), &json);
        }
    }

    /// Where the reader is, for tests: the left page, by chapter and page.
    pub fn reading_at(&self) -> Option<(u32, u32)> {
        match self.reader.as_ref()?.at {
            Leaf::Cover => None,
            Leaf::Page { chapter, page } => Some((chapter, page)),
        }
    }
}

/// Load cached page counts from `counts.json`. Missing or damaged files are ignored.
fn load_counts(path: &std::path::Path) -> HashMap<String, Counts> {
    let Ok(bytes) = std::fs::read(path) else { return HashMap::new() };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Minutes since midnight, where the person is.
fn minute_of_day() -> u32 {
    let now = jiff::ZonedDateTime::now();
    now.hour() as u32 * 60 + now.minute() as u32
}

/// The line that holds the character after the caret, or the last one.
fn line_at(lines: &[Range<usize>], caret: usize) -> usize {
    lines.iter().position(|line| caret < line.end).unwrap_or(lines.len().saturating_sub(1))
}

/// Keeps light covers apart from the background.
pub(crate) const COVER_EDGE: Ink = Ink(0x14161a, 0.13);
