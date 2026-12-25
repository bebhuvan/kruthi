//! Reading: pages side by side, turning them, notes in the margin, and type and paper.

mod marks;

use std::collections::VecDeque;
use std::time::Instant;

use kruthi_core::{
    CoreLocator, DisplayItemDto, HitTestResultDto, KruthiError, LinkTargetDto, ReaderStyle, TextAlign, TocEntryDto,
    Viewport,
};

pub(crate) use self::phone::measures as phone_measures;
pub(crate) use self::marks::{in_one_line, notes_by_mark};
use self::marks::Marks;
use crate::app::{Action, App, Key, Request, Screen, ScrollId, EDGE};
use crate::canvas::{families, is_kannada, Face, Rect, Type};
use crate::covers::Cover;
use crate::settings::{Choice, Pages, Paper, Settings, Size};
use crate::worker::{CountJob, Counts};

mod phone;

/// Top of the text on a page.
const TOP: f32 = 76.0;
/// Between the text of two pages side by side.
const GUTTER: f32 = 96.0;
/// Below this width one page is shown.
const TWO_PAGES: f32 = 1080.0;
const TWO_AT_LEAST: f32 = 920.0;
/// How far one notch of a mouse wheel moves things.
const NOTCH: f32 = 120.0;
const T20: Type = Type::size(20.0);
/// Places kept for going back after following links.
const MAX_HISTORY: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Type,
    Contents,
}

/// A page, or the cover in front of the first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaf {
    Cover,
    Page { chapter: u32, page: u32 },
}

/// A footnote shown beside the line that refers to it.
#[derive(Debug, Clone)]
struct MarginNote {
    leaf: Leaf,
    y: f32,
    text: String,
    place: (u32, u32),
}

pub(crate) struct Reader {
    pub book_id: String,
    /// The left page, or the only one.
    pub at: Leaf,
    /// First character of `at`, which stays when the page size or the type changes.
    pub place: (u32, u32),
    /// [`Sheet::key`] that `at` belongs to.
    key: String,
    chapters: u32,
    /// The book's first page is a picture of its cover.
    starts_with_cover: bool,
    /// Entries of the table of contents, with their depth.
    contents: Vec<(usize, TocEntryDto)>,
    panel: Option<Panel>,
    /// How visible the buttons at the top are.
    buttons: f32,
    note: Option<MarginNote>,
    pub marks: Marks,
    /// Where closing the book leads, if not to its own screen.
    back_to: Option<Screen>,
    history: VecDeque<(u32, u32)>,
    /// When the page was turned, if the place has not been saved since.
    pub moved_at: Option<Instant>,
    wheel: f32,
    last_wheel: Instant,
}

/// The size and position of pages in the window.
#[derive(Debug, Clone)]
struct Sheet {
    is_double: bool,
    /// Left edges of the text of both pages.
    x: [f32; 2],
    /// Top of the text.
    top: f32,
    width: f32,
    /// From one line to the next.
    leading: f32,
    viewport: Viewport,
    style: ReaderStyle,
    key: String,
}

fn flatten(entries: Vec<TocEntryDto>, depth: usize, out: &mut Vec<(usize, TocEntryDto)>) {
    for mut entry in entries {
        let children = std::mem::take(&mut entry.children);
        out.push((depth, entry));
        flatten(children, depth + 1, out);
    }
}

impl App {
    fn sheet(&self) -> Sheet {
        if self.is_phone() {
            return self.phone_sheet();
        }
        let (w, h) = (self.cv.width, self.cv.height);
        let (size, leading) = self.settings.size.measures();
        // Lines hold up to about 72 letters, and no more than are easy to follow.
        let widest = size * 25.5;
        let is_double = match self.settings.pages {
            Pages::One => false,
            // As long as both can still be read.
            Pages::Two => w >= TWO_AT_LEAST,
            Pages::AsFit => w >= TWO_PAGES,
        };
        let (width, x) = if is_double {
            let width = ((w - GUTTER) * 0.5 - 192.0).clamp(380.0, widest);
            let left = (w - GUTTER) * 0.5 - width;
            (width, [left, left + width + GUTTER])
        } else {
            let width = (w - 2.0 * EDGE).clamp(200.0, widest);
            (width, [(w - width) * 0.5; 2])
        };
        let (width, x) = (width.floor(), x.map(f32::round));
        let top = TOP;
        let lines = ((h - top - 88.0) / leading).floor().max(4.0);
        let size = size * self.settings.face.scale();
        let viewport = Viewport {
            width,
            height: lines * leading + 0.5,
            margin_top: 0.0,
            margin_bottom: 0.0,
            margin_left: 0.0,
            margin_right: 0.0,
            base_font_size: size,
            ..Viewport::default()
        };
        let style = ReaderStyle {
            font_family: Some(families(self.settings.face, self.settings.kannada)),
            line_height: Some(leading / size),
            text_align: Some(TextAlign::Justify),
            force_override: true,
            ..ReaderStyle::default()
        };
        let Settings { size, face, kannada, .. } = self.settings;
        let key = format!("{width}/{lines}/{size:?}/{face:?}/{kannada:?}");
        Sheet { is_double, x, top, width, leading, viewport, style, key }
    }

    fn count_job(&self, index: usize, sheet: &Sheet, places: Vec<(u32, u32)>) -> CountJob {
        let book = &self.lib.books[index];
        CountJob {
            book_id: book.id.clone(),
            file: book.file.clone(),
            key: format!("{}|{}|{places:?}", book.id, sheet.key),
            viewport: sheet.viewport,
            style: sheet.style.clone(),
            places,
        }
    }

    /// The page a book is open at and its number of pages, once they have been counted.
    pub(crate) fn place_of(&mut self, index: usize) -> Option<(u32, u32)> {
        let locator = &self.lib.books[index].progress.as_ref()?.locator;
        let place = (locator.chapter_index, locator.char_offset);
        let counts = self.pages_of(index, vec![place])?;
        Some((counts.places.first().copied().flatten()?, counts.pages.iter().sum()))
    }

    /// The pages of places in a book, once they have been counted.
    pub(crate) fn pages_of(&mut self, index: usize, places: Vec<(u32, u32)>) -> Option<Counts> {
        let job = self.count_job(index, &self.sheet(), places);
        self.count(job)
    }

    // ── Opening and closing ──────────────────────────────────────────────────

    pub(crate) fn open_reader(&mut self, book_id: &str, from_start: bool) {
        let opened = self.try_open(book_id, from_start);
        if let Err(err) = opened {
            self.notice = Some(match err {
                KruthiError::Io(_) => "The file of this book is no longer there. Add it again.".into(),
                err => format!("This book could not be opened ({err})."),
            });
        }
    }

    fn try_open(&mut self, book_id: &str, from_start: bool) -> Result<(), KruthiError> {
        let file = self.lib.get(book_id).map(|b| b.file.clone()).unwrap_or_default();
        let progress = self.engine.get_reading_progress(book_id)?;
        let summary = self.engine.open_book(&file.to_string_lossy())?;
        let id = summary.book_id;
        let place = progress
            .filter(|_| !from_start)
            .map(|p| (p.locator.chapter_index, p.locator.char_offset));
        let mut contents = Vec::new();
        flatten(summary.toc, 0, &mut contents);
        self.scroll_from(ScrollId::Contents, 0.0);
        self.reader = Some(Reader {
            book_id: id.clone(),
            at: Leaf::Cover,
            place: place.unwrap_or((0, 0)),
            key: String::new(),
            chapters: summary.chapter_count.max(1),
            starts_with_cover: false,
            contents,
            panel: None,
            buttons: 0.0,
            note: None,
            marks: Marks::default(),
            back_to: None,
            history: VecDeque::new(),
            moved_at: None,
            wheel: 0.0,
            last_wheel: Instant::now(),
        });
        self.go(Screen::Reading);
        self.current = Some(id);
        let sheet = self.sheet();
        self.engine.set_reader_style(sheet.style.clone());
        let starts_with_cover = self.is_cover_page(&sheet);
        let has_cover = self.current_index().is_some_and(|i| self.lib.books[i].cover_is_picture());
        let first = Leaf::Page { chapter: 0, page: 0 };
        let first = if self.page_count(0, &sheet) == 0 { self.after(first, &sheet) } else { Some(first) };
        if let Some(reader) = &mut self.reader {
            reader.starts_with_cover = starts_with_cover;
            reader.key = sheet.key.clone();
            // It starts with the cover on the left, unless there is no picture of it.
            reader.at = if starts_with_cover || has_cover { Leaf::Cover } else { first.unwrap_or(Leaf::Cover) };
        }
        if let Some((chapter, offset)) = place {
            if (chapter, offset) != (0, 0) {
                self.show_place(chapter, offset, &sheet);
            }
        }
        if let Some(reader) = &mut self.reader {
            reader.moved_at = Some(Instant::now());
        }
        self.load_marks();
        Ok(())
    }

    pub(crate) fn close_reader(&mut self) {
        self.leave_field();
        self.save_place();
        if let Some(reader) = self.reader.take() {
            self.engine.close_book(&reader.book_id);
            self.reload();
            self.go(reader.back_to.unwrap_or(Screen::Book(reader.book_id)));
        }
    }

    pub(crate) fn save_place(&mut self) {
        let sheet = self.sheet();
        let Some(reader) = &mut self.reader else { return };
        if reader.moved_at.take().is_none() {
            return;
        }
        let (id, place) = (reader.book_id.clone(), reader.place);
        let part = self.part_read(&sheet);
        let locator = CoreLocator::new(place.0, place.1);
        if let Err(err) = self.engine.set_reading_progress(&id, locator, part) {
            self.notice = Some(format!("Your place could not be saved ({err})."));
        }
    }

    /// How much of the book has been read, up to the end of the pages on screen.
    fn part_read(&mut self, sheet: &Sheet) -> f64 {
        let Some(reader) = &self.reader else { return 0.0 };
        let (at, chapters) = (reader.at, reader.chapters);
        let Leaf::Page { chapter, page } = self.last_shown(at, sheet) else { return 0.0 };
        if self.after(Leaf::Page { chapter, page }, sheet).is_none() {
            return 1.0;
        }
        let part = match self.book_pages(sheet) {
            Some(pages) => {
                let before: u32 = pages.iter().take(chapter as usize).sum();
                f64::from(before + page + 1) / f64::from(pages.iter().sum::<u32>().max(1))
            }
            None => f64::from(chapter) / f64::from(chapters),
        };
        part.clamp(0.0, 0.99)
    }

    fn current_index(&self) -> Option<usize> {
        self.lib.index(&self.reader.as_ref()?.book_id)
    }

    /// Pages of each chapter, once they have been counted.
    fn book_pages(&mut self, sheet: &Sheet) -> Option<Vec<u32>> {
        let index = self.current_index()?;
        let job = self.count_job(index, sheet, Vec::new());
        self.count(job).map(|c| c.pages)
    }

    // ── Pages ────────────────────────────────────────────────────────────────

    fn page_count(&mut self, chapter: u32, sheet: &Sheet) -> u32 {
        let Some(reader) = &self.reader else { return 0 };
        let id = reader.book_id.clone();
        // A chapter that cannot be read is one empty page, which says so.
        self.engine.paginate_chapter(&id, chapter, sheet.viewport).map_or(1, |c| c.page_count)
    }

    fn is_cover_page(&mut self, sheet: &Sheet) -> bool {
        let Some(reader) = &self.reader else { return false };
        let id = reader.book_id.clone();
        if self.page_count(0, sheet) != 1 {
            return false;
        }
        let Ok(page) = self.engine.get_page(&id, 0, 0, sheet.viewport) else { return false };
        let is_picture = |i: &DisplayItemDto| matches!(i, DisplayItemDto::Image { .. });
        let has_words = |i: &DisplayItemDto| {
            matches!(i, DisplayItemDto::TextRun { text, .. } if !text.trim().is_empty())
        };
        page.items.iter().any(is_picture) && !page.items.iter().any(has_words)
    }

    fn after(&mut self, leaf: Leaf, sheet: &Sheet) -> Option<Leaf> {
        let (chapters, starts_with_cover) =
            self.reader.as_ref().map(|r| (r.chapters, r.starts_with_cover))?;
        let (mut chapter, mut page) = match leaf {
            Leaf::Cover if starts_with_cover => (1, 0),
            Leaf::Cover => (0, 0),
            Leaf::Page { chapter, page } => (chapter, page + 1),
        };
        while chapter < chapters {
            if page < self.page_count(chapter, sheet) {
                return Some(Leaf::Page { chapter, page });
            }
            (chapter, page) = (chapter + 1, 0);
        }
        None
    }

    fn before(&mut self, leaf: Leaf, sheet: &Sheet) -> Option<Leaf> {
        let starts_with_cover = self.reader.as_ref()?.starts_with_cover;
        let Leaf::Page { mut chapter, page } = leaf else { return None };
        if page > 0 {
            return Some(Leaf::Page { chapter, page: page - 1 });
        }
        let first = u32::from(starts_with_cover);
        while chapter > first {
            chapter -= 1;
            let count = self.page_count(chapter, sheet);
            if count > 0 {
                return Some(Leaf::Page { chapter, page: count - 1 });
            }
        }
        let has_cover = self.current_index().is_some_and(|i| self.lib.books[i].cover_is_picture());
        (starts_with_cover || has_cover).then_some(Leaf::Cover)
    }

    fn last_shown(&mut self, at: Leaf, sheet: &Sheet) -> Leaf {
        let next = if sheet.is_double { self.after(at, sheet) } else { None };
        next.unwrap_or(at)
    }

    fn set_leaf(&mut self, leaf: Leaf, sheet: &Sheet) {
        self.leave_field();
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let place = match leaf {
            Leaf::Cover => (0, 0),
            Leaf::Page { chapter, page } => {
                let page = self.engine.get_page(&id, chapter, page, sheet.viewport);
                (chapter, page.map_or(0, |p| p.char_offset_start))
            }
        };
        if let Some(reader) = &mut self.reader {
            reader.at = leaf;
            reader.place = place;
            reader.note = None;
            reader.marks.close();
            reader.moved_at = Some(Instant::now());
        }
    }

    /// Show the page that has a character, without moving the place that is remembered.
    fn show_place(&mut self, chapter: u32, offset: u32, sheet: &Sheet) {
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let chapter = chapter.min(reader.chapters - 1);
        let locator = CoreLocator::new(chapter, offset);
        let found = self.engine.resolve_locator(&id, locator, sheet.viewport);
        let page = found.map_or(0, |r| r.page_index);
        if let Some(reader) = &mut self.reader {
            reader.at = Leaf::Page { chapter, page };
            reader.place = (chapter, offset);
            reader.note = None;
            reader.marks.close();
        }
    }

    pub(crate) fn go_to(&mut self, chapter: u32, offset: u32, remember: bool) {
        let sheet = self.sheet();
        let Some(reader) = &mut self.reader else { return };
        if remember && reader.at != Leaf::Cover {
            if reader.history.len() == MAX_HISTORY {
                reader.history.pop_front();
            }
            reader.history.push_back(reader.place);
        }
        reader.moved_at = Some(Instant::now());
        self.show_place(chapter, offset, &sheet);
    }

    pub(crate) fn go_back(&mut self) {
        let last = self.reader.as_mut().and_then(|r| r.history.pop_back());
        if let Some((chapter, offset)) = last {
            self.go_to(chapter, offset, false);
        }
    }

    pub(crate) fn go_to_entry(&mut self, index: usize) {
        let sheet = self.sheet();
        let Some(reader) = &mut self.reader else { return };
        let Some((_, entry)) = reader.contents.get(index).cloned() else { return };
        let id = reader.book_id.clone();
        if let Ok(Some(place)) = self.engine.resolve_toc_entry(&id, &entry, sheet.viewport) {
            if let Some(reader) = &mut self.reader {
                reader.panel = None;
            }
            self.go_to(place.chapter_index, place.char_offset, true);
        }
    }

    /// Turn one page or spread back (-1) or on (1).
    pub(crate) fn turn(&mut self, by: i32) {
        let sheet = self.sheet();
        let Some(reader) = &mut self.reader else { return };
        reader.panel = None;
        let steps = if sheet.is_double { 2 } else { 1 };
        let mut leaf = reader.at;
        if by > 0 {
            for _ in 0..steps {
                match self.after(leaf, &sheet) {
                    Some(next) => leaf = next,
                    None => return, // The end is already on screen.
                }
            }
        } else {
            for _ in 0..steps {
                match self.before(leaf, &sheet) {
                    Some(previous) => leaf = previous,
                    None => break,
                }
            }
        }
        self.set_leaf(leaf, &sheet);
    }

    pub(crate) fn toggle_panel(&mut self, panel: Panel) {
        self.leave_field();
        if let Some(reader) = &mut self.reader {
            reader.panel = (reader.panel != Some(panel)).then_some(panel);
            reader.note = None;
            reader.marks.close();
        }
    }

    // ── Input ────────────────────────────────────────────────────────────────

    pub(crate) fn reading_key(&mut self, key: Key) {
        match key {
            Key::Right | Key::Down | Key::PageDown | Key::Enter => self.turn(1),
            Key::Left | Key::Up | Key::PageUp => self.turn(-1),
            Key::Backspace => self.go_back(),
            Key::Home => self.go_to(0, 0, true),
            Key::End => {
                let last = self.reader.as_ref().map_or(0, |r| r.chapters - 1);
                self.go_to(last, u32::MAX, true);
            }
            Key::Escape => {
                let Some(reader) = &mut self.reader else { return };
                let has_passage = reader.marks.passage.is_some();
                reader.marks.close();
                if has_passage {
                    return;
                }
                if reader.panel.take().is_none() && reader.note.take().is_none() {
                    self.close_reader();
                }
            }
            _ => {}
        }
    }

    /// One page for each turn of a wheel, or each swipe of a touchpad.
    pub(crate) fn wheel_pages(&mut self, delta: f32, is_smooth: bool) {
        let Some(reader) = &mut self.reader else { return };
        let is_new = reader.last_wheel.elapsed().as_millis() > 160;
        reader.last_wheel = Instant::now();
        let is_turned_round = !is_smooth && reader.wheel * delta < 0.0;
        if is_new && is_smooth || is_turned_round {
            reader.wheel = 0.0;
        }
        let before = reader.wheel;
        reader.wheel += delta;
        if !is_smooth {
            // Every notch of a wheel is one page. Some wheels report parts of a notch.
            if reader.wheel.abs() >= NOTCH {
                let by = if reader.wheel < 0.0 { 1 } else { -1 };
                reader.wheel = 0.0;
                self.turn(by);
            }
            return;
        }
        let enough = 40.0;
        // The rest of the swipe, and what the touchpad adds after it, does nothing more.
        if before.abs() < enough && reader.wheel.abs() >= enough {
            let by = if reader.wheel < 0.0 { 1 } else { -1 };
            self.turn(by);
        }
    }

    pub(crate) fn point_at(&mut self, x: f32, y: f32) {
        self.is_over_link = false;
        self.is_over_text = false;
        if self.screen == Screen::Reading {
            self.is_over_link = self.link_at(x, y).is_some() || self.mark_at(x, y).is_some();
            self.is_over_text = !self.is_over_link && self.hit(x, y).is_some();
        }
    }

    /// The page under a point, and the side it is on.
    fn leaf_at(&mut self, x: f32, sheet: &Sheet) -> Option<(Leaf, usize)> {
        let reader = self.reader.as_ref()?;
        let (left, panel) = (reader.at, reader.panel);
        let is_right = sheet.is_double && x >= sheet.x[1] - GUTTER * 0.5;
        if panel.is_some() && (is_right || !sheet.is_double) {
            return None;
        }
        let leaf = if is_right { self.after(left, sheet)? } else { left };
        Some((leaf, usize::from(is_right)))
    }

    /// The character under a point, and the page it is on.
    fn hit(&mut self, x: f32, y: f32) -> Option<(Leaf, HitTestResultDto)> {
        let sheet = self.sheet();
        let (leaf, side) = self.leaf_at(x, &sheet)?;
        let Leaf::Page { chapter, page } = leaf else { return None };
        let id = self.reader.as_ref()?.book_id.clone();
        let (x, y) = (x - sheet.x[side], y - sheet.top);
        let hit = self.engine.hit_test(&id, chapter, page, sheet.viewport, x, y).ok()??;
        Some((leaf, hit))
    }

    /// The page under a point, and the character of the link there.
    fn link_at(&mut self, x: f32, y: f32) -> Option<(Leaf, u32)> {
        let (leaf, hit) = self.hit(x, y)?;
        hit.link_href.is_some().then_some((leaf, hit.char_offset))
    }

    pub(crate) fn press_page(&mut self, x: f32, y: f32) {
        if let Some(reader) = &mut self.reader {
            reader.note = None;
            reader.marks.close();
        }
        let Some((leaf @ Leaf::Page { chapter, .. }, offset)) = self.link_at(x, y) else {
            if let Some(mark) = self.mark_at(x, y) {
                self.open_mark(&mark);
            }
            return;
        };
        let sheet = self.sheet();
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return };
        let target = self.engine.follow_link(&id, chapter, offset, sheet.viewport);
        match target {
            Ok(Some(LinkTargetDto::External { url })) => {
                self.requests.push(Request::OpenAddress(url));
            }
            Ok(Some(LinkTargetDto::Place { place, note: Some(note) })) => {
                let line = ((y - sheet.top) / sheet.leading).floor().max(0.0);
                let note = MarginNote {
                    leaf,
                    y: sheet.top + line * sheet.leading + (sheet.leading - 22.0) * 0.5 + 1.0,
                    text: note.text,
                    place: (place.chapter_index, place.char_offset),
                };
                if let Some(reader) = &mut self.reader {
                    reader.note = Some(note);
                }
            }
            Ok(Some(LinkTargetDto::Place { place, note: None })) => {
                self.go_to(place.chapter_index, place.char_offset, true);
            }
            _ => {}
        }
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    pub(crate) fn draw_reading(&mut self) {
        let sheet = self.sheet();
        self.engine.set_reader_style(sheet.style.clone());
        let Some(reader) = &mut self.reader else { return self.go(Screen::Shelves) };
        if reader.key != sheet.key {
            // Another page size or type: stay with the same words.
            reader.key.clone_from(&sheet.key);
            if reader.at != Leaf::Cover {
                let (chapter, offset) = reader.place;
                self.show_place(chapter, offset, &sheet);
            }
        }
        let Some(reader) = &self.reader else { return };
        let (at, panel) = (reader.at, reader.panel);
        let (w, h) = (self.cv.width, self.cv.height);
        let palette = self.palette();
        let pages = self.book_pages(&sheet);

        let covers_page = panel.is_some() && !sheet.is_double;
        if !covers_page {
            let mut shown = vec![(at, 0)];
            self.draw_leaf(at, 0, &sheet, pages.as_deref());
            if sheet.is_double && panel.is_none() {
                if let Some(right) = self.after(at, &sheet) {
                    self.draw_leaf(right, 1, &sheet, pages.as_deref());
                    shown.push((right, 1));
                }
            }
            if panel.is_none() {
                let margin = (sheet.x[0] - 2.0).max(EDGE);
                self.zone(Rect::new(0.0, 90.0, margin, h - 180.0), Action::TurnBack);
                self.zone(Rect::new(w - margin, 90.0, margin, h - 180.0), Action::TurnOn);
            }
            let taken = self.draw_footnote(&sheet);
            self.draw_beside(&shown, &sheet, taken);
        }
        if let Some(panel) = panel {
            let left = if sheet.is_double { (w * 0.5).round() } else { 0.0 };
            let area = Rect::new(left, 0.0, w - left, h);
            self.cv.fill(area, palette.page);
            self.zone(area, Action::Nothing);
            match panel {
                Panel::Type => self.draw_type_panel(area),
                Panel::Contents => self.draw_contents(area, pages.as_deref()),
            }
            let right = w - EDGE - self.text_width("Done", T20);
            self.button((right, 14.0, 44.0), "Done", T20, palette.ink, Action::Panel(panel));
        }
        self.draw_reading_buttons(at, panel.is_some());
    }

    /// Close, and the panels: shown while the mouse is at the top of the window.
    fn draw_reading_buttons(&mut self, at: Leaf, has_panel: bool) {
        let palette = self.palette();
        let is_near = self.mouse.is_some_and(|(_, y)| y < TOP) || has_panel;
        let step = self.seconds / 0.2;
        let Some(reader) = &mut self.reader else { return };
        let target = if is_near { 1.0 } else { 0.0 };
        let change = (target - reader.buttons).clamp(-step, step);
        reader.buttons += change;
        let (opacity, can_go_back) = (reader.buttons, !reader.history.is_empty());
        self.is_moving |= change != 0.0;
        if opacity == 0.0 {
            return;
        }
        // On the cover, the words stand on a strip of the page's colour.
        if at == Leaf::Cover && !has_panel {
            let strip = Rect::new(0.0, 0.0, self.cv.width, 72.0);
            self.cv.fill(strip, palette.page.faded(opacity));
        }
        let ink = palette.ink.faded(opacity);
        let mut x = EDGE;
        x += self.button((x, 14.0, 44.0), "Close", T20, ink, Action::Close) + 36.0;
        if can_go_back {
            self.button((x, 14.0, 44.0), "Back", T20, ink, Action::GoBack);
        }
        if !has_panel {
            let mut x = self.cv.width - EDGE;
            for (words, panel) in [("Type", Panel::Type), ("Contents", Panel::Contents)] {
                x -= self.text_width(words, T20);
                self.button((x, 14.0, 44.0), words, T20, ink, Action::Panel(panel));
                x -= 36.0;
            }
            let place = (x - self.text_width("Notes", T20), 14.0, 44.0);
            if self.settings.hides_notes {
                self.button(place, "Notes", T20, ink, Action::ToggleNotes);
            } else {
                self.link(place, "Notes", T20, ink, Action::ToggleNotes);
            }
        }
    }

    fn draw_leaf(&mut self, leaf: Leaf, side: usize, sheet: &Sheet, pages: Option<&[u32]>) {
        let Leaf::Page { chapter, page } = leaf else { return self.draw_front_cover(sheet) };
        let palette = self.palette();
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let x = sheet.x[side];
        let foot = self.cv.height - 62.0;
        match self.engine.get_page(&id, chapter, page, sheet.viewport) {
            Ok(content) => {
                self.draw_marks((chapter, page), side, sheet);
                let runs = self.engine.page_glyphs(&id, chapter, page, sheet.viewport);
                let runs = runs.unwrap_or_default();
                let mut next = runs.iter().peekable();
                for (i, item) in content.items.iter().enumerate() {
                    let is_link =
                        matches!(item, DisplayItemDto::TextRun { link_href: Some(_), .. });
                    let ink = if is_link { palette.blue } else { palette.ink };
                    while let Some(run) = next.next_if(|r| r.item_index as usize <= i) {
                        self.cv.glyph_run(run, x, sheet.top, ink);
                    }
                    self.draw_item(item, x, sheet);
                }
            }
            Err(_) => {
                let words = "This part of the book could not be read.";
                self.cv.text_in(x, sheet.top, sheet.leading, words, T20, palette.quiet);
            }
        }
        if self.is_phone() {
            return;
        }
        if let Some(pages) = pages {
            let before: u32 = pages.iter().take(chapter as usize).sum();
            let number = (before + page + 1).to_string();
            // At the outer edges of a spread, and on the left of a single page.
            let left = if side == 1 { x + sheet.width - self.text_width(&number, T20) } else { x };
            self.cv.text_in(left, foot, 28.0, &number, T20, palette.quiet);
        }
    }

    /// Everything on a page but the letters.
    fn draw_item(&mut self, item: &DisplayItemDto, left: f32, sheet: &Sheet) {
        let palette = self.palette();
        match item {
            DisplayItemDto::TextRun { x, baseline, width, style, font_size_px, link_href, .. } => {
                if style.underline && link_href.is_none() {
                    let y = sheet.top + baseline + font_size_px * 0.14;
                    self.cv.rule(left + x, y, *width, palette.ink);
                }
                if style.strikethrough {
                    let y = sheet.top + baseline - font_size_px * 0.24;
                    self.cv.rule(left + x, y, *width, palette.ink);
                }
            }
            DisplayItemDto::Rule { x, y, width, .. } => {
                self.cv.rule(left + x, sheet.top + y, *width, palette.ink);
            }
            // Bars beside quotations are left out: they are set in already.
            DisplayItemDto::Rect { x, y, width, height, .. } if *width > 6.0 => {
                let r = Rect::new(left + x, sheet.top + y, *width, *height);
                self.cv.fill(r, palette.ink.faded(0.06));
            }
            DisplayItemDto::Rect { .. } => {}
            DisplayItemDto::Image { x, y, width, height, src, alt, .. } => {
                let r = Rect::new(left + x, sheet.top + y, *width, *height);
                let file = self.current_index().map(|i| self.lib.books[i].file.clone());
                let picture = file.and_then(|f| self.picture(f, Some(src.clone()), r));
                match picture {
                    Some(picture) => self.cv.picture(&picture, r, self.picture_opacity()),
                    None if !alt.is_empty() && r.h >= sheet.leading => {
                        let t = Type::size(18.0);
                        let words = self.cv.setter.shorten(alt, t, r.w);
                        self.cv.text_in(r.x, r.y, 24.0, &words, t, palette.quiet);
                    }
                    None => {}
                }
            }
        }
    }

    /// Pictures are dimmed at night.
    fn picture_opacity(&self) -> f32 {
        if self.paper() == Paper::Night { 0.75 } else { 1.0 }
    }

    /// The cover fills the left side of the window, as when a real book lies open.
    fn draw_front_cover(&mut self, sheet: &Sheet) {
        let Some(index) = self.current_index() else { return };
        let (w, h) = (self.cv.width, self.cv.height);
        let book = &self.lib.books[index];
        let cover = book.cover;
        let widest = if sheet.is_double { sheet.x[1] - 48.0 } else { w };
        let ratio = book.cover_ratio();
        let tall = h.min(widest / ratio);
        let left = if sheet.is_double { 0.0 } else { (w - tall * ratio) * 0.5 };
        let r = Rect::new(left, 0.0, tall * ratio, tall);
        self.draw_cover(index, cover, r, r);
        if self.paper() == Paper::Night {
            self.cv.fill(r, self.palette().page.faded(0.25));
        }
    }

    /// The footnote that was asked for. Returns the side it is on, and from where to where.
    fn draw_footnote(&mut self, sheet: &Sheet) -> Option<(usize, f32, f32)> {
        let palette = self.palette();
        let note = self.reader.as_ref()?.note.clone()?;
        let is_right = Some(note.leaf) != self.reader.as_ref().map(|r| r.at);
        let t = Type::size(18.0);
        let h = self.cv.height;
        let leading = if is_kannada(&note.text) { 27.0 } else { 22.0 };
        let margin = sheet.x[0] - 20.0 - 24.0;
        let go = Action::GoTo(note.place.0, note.place.1);
        let is_beside = margin >= 130.0;
        let width = if is_beside { margin.min(230.0) } else { sheet.width };
        let mut lines = self.cv.setter.wrap(&note.text, t, width);
        let most = if is_beside { ((h - sheet.top - 120.0) / leading) as usize } else { 7 };
        let is_long = lines.len() > most;
        if is_long {
            lines.truncate(most.saturating_sub(1).max(1));
            if let Some(last) = lines.last_mut() {
                *last = self.cv.setter.shorten(&format!("{last} …"), t, width);
            }
        }
        let height = (lines.len() + usize::from(is_long)) as f32 * leading;
        let (left, mut y) = if is_beside {
            let left = if is_right { sheet.x[1] + sheet.width + 20.0 } else { sheet.x[0] - 20.0 - width };
            let top = note.y.min(h - 88.0 - height).max(sheet.top);
            // Pressing the note does not turn the page.
            self.zone(Rect::new(left, top, width, height), Action::Nothing);
            (left, top)
        } else {
            // No room beside the page: along the foot of the window instead.
            let top = self.foot(height + 48.0);
            (sheet.x[usize::from(is_right)], top + 22.0)
        };
        for text in &lines {
            let text_width = self.text_width(text, t);
            let x = if is_beside && !is_right { left + width - text_width } else { left };
            self.cv.text_in(x, y, leading, text, t, palette.blue);
            y += leading;
        }
        if is_long {
            let words = "Read all of it";
            let text_width = self.text_width(words, t);
            let x = if is_beside && !is_right { left + width - text_width } else { left };
            self.link((x, y, leading), words, t, palette.blue, go);
            y += leading;
        }
        is_beside.then_some((usize::from(is_right), y - height, y))
    }

    fn draw_type_panel(&mut self, area: Rect) {
        let palette = self.palette();
        let x = area.x + if area.x > 0.0 { 48.0 } else { EDGE };
        let (settings, current) = (self.settings, self.paper());
        self.button((x, 14.0, 44.0), "All settings", T20, palette.ink, Action::OpenSettings);
        let ink = |is_on: bool| if is_on { palette.ink } else { palette.quiet };
        // In a low window the names stand closer together.
        let papers = (area.h * 380.0 / 900.0).clamp(130.0, 420.0);
        let row = ((area.h - papers - 76.0 - 80.0) / 3.0).clamp(44.0, 100.0);
        let mut y = 76.0;
        for face in Face::ALL {
            let widest = (area.x + area.w - x - EDGE) / 7.0;
            let size = if face == Face::Garamond { 68.0 } else { 58.0_f32 };
            let t = Type::size(size.min(row * 0.8).min(widest)).face(face).tracked(-0.02);
            self.button((x, y, row), face.name(), t, ink(face == settings.face), Action::Choose(Choice::Face(face)));
            y += row;
        }
        y += 24.0;
        let mut left = x;
        for (size, px) in Size::ALL.into_iter().zip([20.0, 26.0, 34.0]) {
            let t = Type::size(px).face(settings.face);
            // On one baseline, whatever their size.
            let top = y + 40.0 - self.cv.setter.baseline(t, 64.0);
            let color = ink(size == settings.size);
            left += self.button((left, top, 64.0), size.name(), t, color, Action::Choose(Choice::Size(size))) + 52.0;
        }
        let start = area.x + if area.x > 0.0 { 30.0 } else { 0.0 };
        let width = (area.x + area.w - start) / Paper::ALL.len() as f32;
        for (i, paper) in Paper::ALL.into_iter().enumerate() {
            let colors = paper.palette();
            let r = Rect::new(start + i as f32 * width, area.h - papers, width, papers);
            self.cv.fill(r, colors.page);
            let (x, top) = (r.x + 18.0_f32.min(width * 0.15), area.h - 28.0 - 28.0);
            let name_width = self.cv.text_in(x, top, 28.0, paper.name(), T20, colors.ink);
            if paper == current {
                self.underline(x, top, 28.0, name_width, T20, colors.ink);
            }
            self.zone(r, Action::Choose(Choice::Paper(paper)));
        }
    }

    fn draw_contents(&mut self, area: Rect, pages: Option<&[u32]>) {
        let palette = self.palette();
        let Some(reader) = &self.reader else { return };
        let contents = reader.contents.clone();
        let here = reader.place.0;
        let x = area.x + if area.x > 0.0 { 48.0 } else { EDGE };
        let right = area.x + area.w - EDGE;
        let list = Rect::new(area.x, TOP, area.w, area.h - TOP);
        let t = Type::size(23.0);
        let height = |entry: &TocEntryDto| if is_kannada(&entry.title) { 42.0 } else { 36.0 };
        let total: f32 = contents.iter().map(|(_, e)| height(e)).sum::<f32>() + 48.0;
        let at = self.scrolled(ScrollId::Contents, list, false, total - list.h);
        // The last entry that starts in or before the chapter on screen.
        let current = contents.iter().rposition(|(_, e)| e.spine_index.is_some_and(|c| c <= here));
        self.cv.push_clip(list);
        let mut y = list.y - at;
        for (i, (depth, entry)) in contents.iter().enumerate() {
            let r = Rect::new(x, y, right - x, height(entry));
            y += r.h;
            if !self.cv.shows(&r) {
                continue;
            }
            let ink = if Some(i) == current { palette.ink } else { palette.quiet };
            // The start of a file is known. A place inside one is found when it is chosen.
            let page = pages
                .zip(entry.spine_index)
                .filter(|_| entry.fragment.is_none())
                .map(|(pages, c)| pages.iter().take(c as usize).sum::<u32>() + 1);
            let number = page.map(|p| p.to_string()).unwrap_or_default();
            let number_width = self.text_width(&number, T20);
            let left = x + (*depth).min(5) as f32 * 28.0;
            let title = self.cv.setter.shorten(&entry.title, t, right - left - number_width - 24.0);
            let baseline = r.y + self.cv.setter.baseline(t, r.h);
            self.cv.text(left, baseline, &title, t, ink);
            self.cv.text(right - number_width, baseline, &number, T20, ink);
            if entry.spine_index.is_some() {
                self.zone(r, Action::Contents(i));
            }
        }
        if contents.is_empty() {
            let words = "This book has no table of contents.";
            self.cv.text_in(x, list.y, 36.0, words, t, palette.quiet);
        }
        self.cv.pop_clip();
    }
}

impl crate::library::Book {
    pub(crate) fn cover_is_picture(&self) -> bool {
        !matches!(self.cover, Cover::Plain(_))
    }
}
