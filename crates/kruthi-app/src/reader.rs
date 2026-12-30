//! Reading: pages side by side, turning them, notes in the margin, and type and paper.

mod aloud;
mod bookmarks;
mod controls;
mod find;
mod marks;

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use vello_cpu::Pixmap;

use kruthi_core::{
    CoreLocator, DisplayItemDto, HitTestResultDto, KruthiError, LinkTargetDto, Locator, PlaceDto, ReaderStyle, TextAlign,
    TocEntryDto, Viewport,
};

pub(crate) use self::controls::{Track, PICTURE, ROW as CONTROL_ROW};
pub use self::find::ChapterText;
#[cfg(test)]
pub(crate) use self::marks::Answer;
pub(crate) use self::marks::{in_one_line, notes_by_mark};
pub(crate) use self::aloud::Aloud;
pub use self::aloud::{Speech, Spoken};
use self::bookmarks::Bookmark;
use self::find::Find;
use self::marks::Marks;
use crate::app::{Action, App, FieldId, Key, Request, Screen, ScrollId, EDGE};
use crate::canvas::{families, is_kannada, Ink, Rect, Type};
use crate::covers::Cover;
use crate::library::{numerals, place_words};
use crate::settings::{Align, Pages, Paper, Settings};
use crate::worker::{CountJob, Counts};

mod phone;

/// Top of the text on a page.
const TOP: f32 = 92.0;
/// From the foot of the window to the line that shows how much has been read.
const READ_LINE: f32 = 70.0;
/// Between the text of two pages side by side.
const GUTTER: f32 = 96.0;
/// Lines shorter than this, in sizes of their type, never end evenly.
const FEW_WORDS: f32 = 12.0;
/// What lies over a page at night.
const RAISED_AT_NIGHT: Ink = Ink::new(0x212429);
/// Below this width one page is shown.
const TWO_PAGES: f32 = 1080.0;
const TWO_AT_LEAST: f32 = 920.0;
/// How far one notch of a mouse wheel moves things.
const NOTCH: f32 = 120.0;
const BODY: Type = Type::size(15.0);
const SMALL: Type = Type::size(14.0);
/// Places kept for going back after following links.
const MAX_HISTORY: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Type,
    Contents,
    Find,
}

/// A page, or the cover in front of the first one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leaf {
    Cover,
    Page { chapter: u32, page: u32 },
}

/// A place in a book, which stays when the page size or the type changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Place {
    pub chapter: u32,
    pub offset: u32,
    /// For a page that begins with a picture, as in [`CoreLocator::picture`].
    pub picture: Option<u32>,
}

impl Place {
    pub fn locator(self) -> CoreLocator {
        CoreLocator::new(self.chapter, self.offset).with_picture(self.picture)
    }
}

impl From<(u32, u32)> for Place {
    fn from((chapter, offset): (u32, u32)) -> Self {
        Self { chapter, offset, picture: None }
    }
}

impl From<&Locator> for Place {
    fn from(saved: &Locator) -> Self {
        let place = CoreLocator::from(saved);
        Self { chapter: place.chapter_index, offset: place.char_offset, picture: place.picture }
    }
}

impl From<&PlaceDto> for Place {
    fn from(place: &PlaceDto) -> Self {
        Self { chapter: place.chapter_index, offset: place.char_offset, picture: place.picture }
    }
}

/// Margin around a cached page bitmap so italic overhangs and Kannada marks never clip.
const LAYER_PAD: f32 = 24.0;
/// Cached rasterised page bitmaps held for the open book (covers a spread or phone swipe).
const MAX_PAGE_LAYERS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageLayerKey {
    chapter: u32,
    page: u32,
    sheet_key: String,
    scale_bits: u32,
    ink: u32,
    blue: u32,
    bolder_bits: u32,
    pic_opacity_bits: u32,
    w_px: u16,
    h_px: u16,
}

/// A footnote shown beside the line that refers to it.
#[derive(Debug, Clone)]
struct MarginNote {
    leaf: Leaf,
    y: f32,
    text: String,
    place: Place,
}

pub(crate) struct Reader {
    pub book_id: String,
    /// The left page, or the only one.
    pub at: Leaf,
    /// Where `at` begins.
    pub place: Place,
    /// [`Sheet::key`] that `at` belongs to.
    key: String,
    chapters: u32,
    /// The book's first page is a picture of its cover.
    pub(crate) starts_with_cover: bool,
    /// Entries of the table of contents, with their depth.
    pub(crate) contents: Vec<(usize, TocEntryDto)>,
    /// Where each entry of `contents` starts, including `#fragment` sections inside one file.
    toc_places: Vec<Option<Place>>,
    pub panel: Option<Panel>,
    note: Option<MarginNote>,
    pub marks: Marks,
    pub find: Find,
    /// In reading order.
    pub bookmarks: Vec<Bookmark>,
    /// Words that were found and gone to, until the page is turned: chapter, start and end.
    pub hit: Option<(u32, u32, u32)>,
    /// Where closing the book leads, if not to its own screen.
    pub(crate) back_to: Option<Screen>,
    pub(crate) history: VecDeque<Place>,
    /// When the page was turned, if the place has not been saved since.
    pub moved_at: Option<Instant>,
    wheel: f32,
    last_wheel: Instant,
    /// Rasterised transparent page layers reused across redraws and swipes.
    page_layers: VecDeque<(PageLayerKey, Arc<Pixmap>)>,
}

impl Reader {
    /// Keep the place on screen, for the way back to it.
    fn remember_place(&mut self) {
        if self.at == Leaf::Cover {
            return;
        }
        if self.history.len() == MAX_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(self.place);
    }
}

/// The size and position of pages in the window.
#[derive(Debug, Clone)]
pub(crate) struct Sheet {
    is_double: bool,
    /// Left edges of the text of both pages.
    x: [f32; 2],
    /// Top of the text.
    pub(crate) top: f32,
    width: f32,
    /// From one line to the next.
    leading: f32,
    pub(crate) viewport: Viewport,
    pub style: ReaderStyle,
    key: String,
}

/// The entry of the contents that a place in the book belongs to: the last one that starts at
/// or before `(chapter, offset)`. Where several start at the exact same place, the first names it.
fn entry_at(
    contents: &[(usize, TocEntryDto)],
    places: &[Option<Place>],
    at: (u32, u32),
) -> Option<usize> {
    let key = |i: usize| {
        places
            .get(i)
            .and_then(|p| *p)
            .map(|p| (p.chapter, p.offset))
            .or_else(|| contents[i].1.spine_index.map(|c| (c, 0)))
            .filter(|&k| k <= at)
    };
    let last = (0..contents.len()).filter_map(key).max()?;
    (0..contents.len()).position(|i| key(i) == Some(last))
}

fn flatten(entries: Vec<TocEntryDto>, depth: usize, out: &mut Vec<(usize, TocEntryDto)>) {
    for mut entry in entries {
        let children = std::mem::take(&mut entry.children);
        out.push((depth, entry));
        flatten(children, depth + 1, out);
    }
}

impl App {
    pub(crate) fn sheet(&self) -> Sheet {
        if self.is_phone() {
            return self.phone_sheet();
        }
        let (w, h) = (self.cv.width, self.cv.height);
        let (size, leading) = self.settings.measures(false);
        let widest = size * self.settings.margins.longest_line();
        let is_double = match self.settings.pages {
            Pages::One => false,
            // As long as both can still be read.
            Pages::Two => w >= TWO_AT_LEAST,
            Pages::AsFit => w >= TWO_PAGES,
        };
        let (width, x) = if is_double {
            let width = ((w - GUTTER) * 0.5 - 192.0).min(widest).max(300.0);
            let left = (w - GUTTER) * 0.5 - width;
            (width, [left, left + width + GUTTER])
        } else {
            let width = (w - 2.0 * EDGE).min(widest).max(200.0);
            (width, [(w - width) * 0.5; 2])
        };
        let (width, x) = (width.floor(), x.map(f32::round));
        let base_top = TOP + self.phone.insets.top;
        let lines = ((h - base_top - 88.0) / leading).floor().max(4.0);
        let scale = if self.open_book_is_kannada() { 1.0 } else { self.settings.face.scale() };
        let size = size * scale;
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
        let style = self.page_style(size, leading, width);
        let key = self.page_key(width, lines);
        let top = base_top - self.phone.raised;
        Sheet { is_double, x, top, width, leading, viewport, style, key }
    }

    /// `size` is that of the type, and `width` that of the page.
    fn page_style(&self, size: f32, leading: f32, width: f32) -> ReaderStyle {
        let align = match self.settings.align() {
            // With only a few words in a line, there would be holes between them.
            Align::Even if width >= size * FEW_WORDS => TextAlign::Justify,
            _ => TextAlign::Left,
        };
        ReaderStyle {
            font_family: Some(families(self.settings.face, self.settings.kannada)),
            line_height: Some(leading / size),
            text_align: Some(align),
            force_override: true,
            spacing: self.settings.spacing(),
            ..ReaderStyle::default()
        }
    }

    /// Everything that where pages begin depends on.
    fn page_key(&self, width: f32, lines: f32) -> String {
        let Settings { size, lines: spacing, face, kannada, letters, words, .. } = self.settings;
        let align = self.settings.align();
        format!("{width}/{lines}/{size:?}/{spacing:?}/{align:?}/{face:?}/{kannada:?}/{letters:?}/{words:?}")
    }

    pub(crate) fn count_job(&self, index: usize, sheet: &Sheet, places: Vec<Place>) -> CountJob {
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
        let place = Place::from(&self.lib.books[index].progress.as_ref()?.locator);
        let counts = self.pages_of(index, vec![place])?;
        Some((counts.places.first().copied().flatten()?, counts.pages.iter().sum()))
    }

    /// The pages of places in a book, once they have been counted.
    pub(crate) fn pages_of(&mut self, index: usize, places: Vec<Place>) -> Option<Counts> {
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
        self.phone.raised = 0.0;
        let file = self.lib.get(book_id).map(|b| b.file.clone()).unwrap_or_default();
        let summary = self.engine.open_book(&file.to_string_lossy())?;
        let id = summary.book_id;
        // Only now, as opening another edition moves the place to the same words in it.
        let progress = self.engine.get_reading_progress(&id)?.filter(|_| !from_start);
        let past_cover = progress.as_ref().is_some_and(|p| p.percentage > 0.0);
        let place = progress.map(|p| Place::from(&p.locator));
        let mut contents = Vec::new();
        flatten(summary.toc, 0, &mut contents);
        let peek_sheet = self.sheet();
        let toc_places: Vec<Option<Place>> = contents
            .iter()
            .map(|(_, entry)| {
                if entry.fragment.is_none() {
                    entry.spine_index.map(|c| Place::from((c, 0)))
                } else {
                    self.engine
                        .resolve_toc_entry(&id, entry, peek_sheet.viewport)
                        .ok()
                        .flatten()
                        .map(|p| Place::from(&p))
                        .or_else(|| entry.spine_index.map(|c| Place::from((c, 0))))
                }
            })
            .collect();
        self.scroll_from(ScrollId::Contents, 0.0);
        self.fields.remove(&FieldId::FindInBook);
        self.reader = Some(Reader {
            book_id: id.clone(),
            at: Leaf::Cover,
            place: place.unwrap_or_default(),
            key: String::new(),
            chapters: summary.chapter_count.max(1),
            starts_with_cover: false,
            contents,
            toc_places,
            panel: None,
            note: None,
            marks: Marks::default(),
            find: Find::default(),
            bookmarks: Vec::new(),
            hit: None,
            back_to: None,
            history: VecDeque::new(),
            moved_at: None,
            wheel: 0.0,
            last_wheel: Instant::now(),
            page_layers: VecDeque::new(),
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
        let at_first_text = past_cover && !sheet.is_double;
        if let Some(place) = place.filter(|place| at_first_text || *place != Place::default()) {
            self.show_place(place, &sheet);
        }
        if let Some(reader) = &mut self.reader {
            reader.moved_at = Some(Instant::now());
        }
        self.load_marks();
        self.load_bookmarks();
        Ok(())
    }

    pub(crate) fn close_reader(&mut self) {
        let was_told = self.notice.is_some();
        self.leave_field();
        // A note that could not be saved keeps the book open, but not for ever.
        if self.is_writing() && !was_told {
            return;
        }
        self.stop_aloud();
        self.phone.raised = 0.0;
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
        if let Err(err) = self.engine.set_reading_progress(&id, place.locator(), part) {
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
            None => {
                let in_chapter =
                    f64::from(page + 1) / f64::from(self.page_count(chapter, sheet).max(1));
                (f64::from(chapter) + in_chapter) / f64::from(chapters.max(1))
            }
        };
        part.clamp(0.0, 0.99)
    }

    pub(crate) fn current_index(&self) -> Option<usize> {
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
            Leaf::Cover => Place::default(),
            Leaf::Page { chapter, page } => {
                let page = self.engine.get_page(&id, chapter, page, sheet.viewport).ok();
                let picture = page.as_ref().and_then(|p| p.picture);
                let start = page.map_or(0, |p| p.char_offset_start);
                Place {
                    chapter,
                    offset: picture.map_or(start, |(offset, _)| offset),
                    picture: picture.map(|(_, n)| n),
                }
            }
        };
        if let Some(reader) = &mut self.reader {
            reader.at = leaf;
            reader.place = place;
            reader.note = None;
            reader.hit = None;
            reader.marks.close();
            reader.moved_at = Some(Instant::now());
        }
    }

    /// Show the page that has a character, without moving the place that is remembered.
    pub(crate) fn show_place(&mut self, place: Place, sheet: &Sheet) {
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let chapter = place.chapter.min(reader.chapters - 1);
        let place = Place { chapter, ..place };
        let found = self.engine.resolve_locator(&id, place.locator(), sheet.viewport);
        let page = found.map_or(0, |r| r.page_index);
        if let Some(reader) = &mut self.reader {
            reader.at = Leaf::Page { chapter, page };
            reader.place = place;
            reader.note = None;
            reader.marks.close();
        }
    }

    pub(crate) fn go_to(&mut self, place: impl Into<Place>, remember: bool) {
        let sheet = self.sheet();
        let Some(reader) = &mut self.reader else { return };
        if remember {
            reader.remember_place();
        }
        reader.moved_at = Some(Instant::now());
        reader.hit = None;
        self.show_place(place.into(), &sheet);
    }

    pub(crate) fn go_back(&mut self) {
        let last = self.reader.as_mut().and_then(|r| r.history.pop_back());
        if let Some(place) = last {
            self.go_to(place, false);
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
            self.go_to(&place, true);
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
            // On a phone the panel rises from below.
            self.phone.lowered = 300.0;
            reader.note = None;
            reader.marks.close();
        }
        self.show_chosen_face();
        if self.is_finding() {
            self.open_find();
        }
    }

    // ── Input ────────────────────────────────────────────────────────────────

    pub(crate) fn reading_key(&mut self, key: Key) {
        match key {
            Key::Right | Key::Down | Key::PageDown | Key::Enter => self.turn(1),
            Key::Left | Key::Up | Key::PageUp => self.turn(-1),
            Key::Backspace => self.go_back(),
            Key::Home => self.go_to(Place { picture: Some(0), ..Place::default() }, true),
            Key::End => {
                let last = self.reader.as_ref().map_or(0, |r| r.chapters - 1);
                self.go_to((last, u32::MAX), true);
            }
            Key::Escape => {
                self.leave_field();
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
        let is_covered = matches!(panel, Some(Panel::Contents | Panel::Find));
        if is_covered && (is_right || !sheet.is_double) {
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
        for (dx, dy) in [(0.0, 0.0), (-4.0, 0.0), (4.0, 0.0), (0.0, -4.0), (0.0, 4.0)] {
            if let Some((leaf, hit)) = self.hit(x + dx, y + dy) {
                if hit.link_href.is_some() {
                    return Some((leaf, hit.char_offset));
                }
            }
        }
        None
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
                    place: Place::from(&place),
                };
                if let Some(reader) = &mut self.reader {
                    reader.note = Some(note);
                }
            }
            Ok(Some(LinkTargetDto::Place { place, note: None })) => {
                self.go_to(&place, true);
            }
            _ => {}
        }
    }

    // ── For screen readers ───────────────────────────────────────────────────

    pub(crate) fn shown_leaves(&mut self) -> Vec<Leaf> {
        let sheet = self.sheet();
        let Some(at) = self.reader.as_ref().map(|r| r.at) else { return Vec::new() };
        let right = if sheet.is_double { self.after(at, &sheet) } else { None };
        std::iter::once(at).chain(right).collect()
    }

    pub(crate) fn leaf_text(&mut self, leaf: Leaf) -> String {
        let Leaf::Page { chapter, page } = leaf else { return String::new() };
        let sheet = self.sheet();
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return String::new() };
        let Ok(content) = self.engine.get_page(&id, chapter, page, sheet.viewport) else {
            return String::new();
        };
        let (start, end) = (content.char_offset_start as usize, content.char_offset_end as usize);
        let text = self.engine.chapter_text(&id, chapter).unwrap_or_default();
        let text: String = text.chars().skip(start).take(end.saturating_sub(start)).collect();
        text.trim().replace('\u{AD}', "")
    }

    /// Where the text of the open book is.
    pub(crate) fn page_area(&self) -> Rect {
        let sheet = self.sheet();
        let last = sheet.x[usize::from(sheet.is_double)];
        let bottom = self.cv.height - 88.0;
        Rect::new(sheet.x[0], sheet.top, last + sheet.width - sheet.x[0], bottom - sheet.top)
    }

    pub(crate) fn is_page_marked(&mut self) -> bool {
        let sheet = self.sheet();
        !self.bookmarks_here(&sheet).is_empty()
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    pub(crate) fn draw_reading(&mut self) {
        let mut covered = self.raise_desktop_page();
        let mut sheet = self.sheet();
        self.engine.set_reader_style(sheet.style.clone());
        let has_cover = self.current_index().is_some_and(|i| self.lib.books[i].cover_is_picture());
        let Some(reader) = &mut self.reader else { return self.go(Screen::Shelves) };
        if reader.key != sheet.key {
            // Another page size or type: stay with the same words and drop stale bitmaps.
            reader.key.clone_from(&sheet.key);
            reader.page_layers.clear();
            if sheet.is_double
                && (reader.starts_with_cover || has_cover)
                && reader.place == Place::default()
            {
                reader.at = Leaf::Cover;
            } else if reader.at != Leaf::Cover {
                let place = reader.place;
                self.show_place(place, &sheet);
            }
            covered = self.raise_desktop_page();
            sheet = self.sheet();
        }
        let Some(reader) = &self.reader else { return };
        let (at, panel) = (reader.at, reader.panel);
        let (w, h) = (self.cv.width, self.cv.height);
        let palette = self.palette();
        let pages = self.book_pages(&sheet);

        let has_list = matches!(panel, Some(Panel::Contents | Panel::Find));
        if !has_list || sheet.is_double {
            let base_top = TOP + self.phone.insets.top;
            let draw_clipped_leaf = |app: &mut Self, leaf: Leaf, side: usize| {
                if let Some(covered) = covered {
                    let end = app.last_whole_line(leaf, &sheet, covered - 4.0);
                    app.cv.push_clip(Rect::new(0.0, base_top, w, (end - base_top).max(0.0)));
                    app.draw_leaf(leaf, side, &sheet);
                    app.cv.pop_clip();
                } else {
                    app.draw_leaf(leaf, side, &sheet);
                }
            };
            let mut shown = vec![(at, 0)];
            draw_clipped_leaf(self, at, 0);
            if sheet.is_double && !has_list {
                if let Some(right) = self.after(at, &sheet) {
                    draw_clipped_leaf(self, right, 1);
                    shown.push((right, 1));
                }
            }
            if covered.is_none() {
                if !self.is_phone() && self.aloud.is_none() {
                    self.draw_reading_foot(&shown, &sheet, has_list, pages.as_deref());
                }
                self.draw_read_line(h - READ_LINE, &sheet);
            }
            if self.aloud.is_some() {
                self.draw_aloud(&sheet);
            }
            if !has_list && panel != Some(Panel::Type) {
                self.draw_page_ribbon(&sheet);
            }
            if panel.is_none() {
                let margin = (sheet.x[0] - 2.0).max(EDGE);
                self.zone(Rect::new(0.0, 90.0, margin, h - 180.0), Action::TurnBack);
                self.zone(Rect::new(w - margin, 90.0, margin, h - 180.0), Action::TurnOn);
            }
            let taken = self.draw_footnote(&sheet);
            self.draw_beside(&shown, &sheet, taken);
        }
        match panel {
            Some(panel @ (Panel::Contents | Panel::Find)) => {
                let left = if sheet.is_double { (w * 0.5).round() } else { 0.0 };
                let area = Rect::new(left, 0.0, w - left, h);
                self.cv.fill(area, palette.page);
                self.zone(area, Action::Nothing);
                if panel == Panel::Find {
                    self.draw_find(area);
                } else {
                    self.draw_contents(area, pages.as_deref());
                }
                let right = w - EDGE - self.text_width("Done", BODY);
                let top_y = 14.0 + self.phone.insets.top;
                self.button((right, top_y, 44.0), "Done", BODY, palette.ink, Action::Panel(panel));
            }
            Some(Panel::Type) => {
                self.draw_reading_buttons();
                self.draw_type_panel();
            }
            None => self.draw_reading_buttons(),
        }
    }

    /// The line along the foot of the page, in the colour of the book's cover as far as it has
    /// been read. It is the same line that the book stands on in the library.
    fn draw_read_line(&mut self, y: f32, sheet: &Sheet) {
        let part = self.part_read(sheet) as f32;
        let right = sheet.x[usize::from(sheet.is_double)] + sheet.width;
        self.draw_line_to(sheet.x[0], right, y, part);
    }

    fn draw_line_to(&mut self, left: f32, right: f32, y: f32, part: f32) {
        let Some(index) = self.current_index() else { return };
        let (line, ink) = (self.palette().line, self.line_colour(index));
        self.cv.round_fill(Rect::new(left, y - 1.0, right - left, 2.0), 1.0, line);
        let width = ((right - left) * part).max(3.0);
        self.cv.round_fill(Rect::new(left, y - 1.5, width, 3.0), 1.5, ink);
    }

    /// The way back, the name of the book, and the panels.
    fn draw_reading_buttons(&mut self) {
        let palette = self.palette();
        let w = self.cv.width;
        let Some(index) = self.current_index() else { return };
        let Some(reader) = &self.reader else { return };
        let (can_go_back, is_open) = (!reader.history.is_empty(), reader.panel == Some(Panel::Type));
        let home = if reader.back_to == Some(Screen::Notes) { "All notes" } else { "Shelves" };
        let top_y = 14.0 + self.phone.insets.top;
        let mut left = EDGE;
        left += self.button((left, top_y, 44.0), home, SMALL, palette.quiet, Action::Close) + 28.0;
        if can_go_back {
            left += self.button((left, top_y, 44.0), "Back", SMALL, palette.quiet, Action::GoBack) + 28.0;
        }
        let aa = Type::size(17.0);
        let mut right = w - EDGE - self.text_width("Aa", aa);
        let ink = if is_open { palette.ink } else { palette.quiet };
        self.button((right, top_y, 44.0), "Aa", aa, ink, Action::Panel(Panel::Type));
        right -= 28.0 + self.text_width("Notes", SMALL);
        // Quieter while they are hidden.
        if self.settings.hides_notes {
            self.button((right, top_y, 44.0), "Notes", SMALL, palette.quiet, Action::ToggleNotes);
        } else {
            self.link((right, top_y, 44.0), "Notes", SMALL, palette.quiet, Action::ToggleNotes);
        }
        right -= 28.0 + self.text_width("Find", SMALL);
        self.button((right, top_y, 44.0), "Find", SMALL, palette.quiet, Action::Panel(Panel::Find));
        right -= 28.0 + self.text_width("Contents", SMALL);
        let contents = Action::Panel(Panel::Contents);
        self.button((right, top_y, 44.0), "Contents", SMALL, palette.quiet, contents);
        // In the middle of the window, with as much room at both sides.
        let room = 2.0 * (w * 0.5 - left.max(w - right)) - 56.0;
        if room > 80.0 {
            let title = self.cv.setter.shorten(&self.lib.books[index].title, SMALL, room);
            let x = (w - self.text_width(&title, SMALL)) * 0.5;
            self.cv.text_in(x, top_y, 44.0, &title, SMALL, palette.quiet);
        }
    }

    fn draw_leaf(&mut self, leaf: Leaf, side: usize, sheet: &Sheet) {
        let Leaf::Page { chapter, page } = leaf else { return self.draw_front_cover(sheet) };
        let palette = self.palette();
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let x = sheet.x[side];
        match self.engine.get_page(&id, chapter, page, sheet.viewport) {
            Ok(content) => {
                self.draw_marks((chapter, page), side, sheet);
                self.draw_hit(leaf, side, sheet);
                let scale = self.cv.scale();
                let pad = (LAYER_PAD * scale).round() / scale;
                let w_px = ((sheet.width + 2.0 * pad) * scale).ceil().clamp(0.0, 4096.0) as u16;
                let h_px = ((sheet.viewport.height + 2.0 * pad) * scale).ceil().clamp(0.0, 4096.0) as u16;
                let bolder = self.settings.weight.added();
                let pic_opacity = self.picture_opacity();
                let can_cache = self.cv.said.is_none()
                    && w_px > 0
                    && h_px > 0
                    && w_px < 4096
                    && h_px < 4096;
                let layer_key = can_cache.then(|| PageLayerKey {
                    chapter,
                    page,
                    sheet_key: sheet.key.clone(),
                    scale_bits: scale.to_bits(),
                    ink: palette.ink.0,
                    blue: palette.blue.0,
                    bolder_bits: bolder.to_bits(),
                    pic_opacity_bits: pic_opacity.to_bits(),
                    w_px,
                    h_px,
                });
                let cached = layer_key.as_ref().and_then(|key| {
                    let layers = &mut self.reader.as_mut()?.page_layers;
                    let pos = layers.iter().position(|(k, _)| k == key)?;
                    let entry = layers.remove(pos)?;
                    let pic = Arc::clone(&entry.1);
                    layers.push_front(entry);
                    Some(pic)
                });
                let layer_rect = Rect::new(
                    x - pad,
                    sheet.top - pad,
                    f32::from(w_px) / scale,
                    f32::from(h_px) / scale,
                );
                if let Some(layer) = cached {
                    self.cv.picture(&layer, layer_rect, 1.0);
                } else {
                    let runs = self.engine.page_glyphs_shared(&id, chapter, page, sheet.viewport);
                    let runs = runs.unwrap_or_else(|_| Arc::from([]));
                    let saved = layer_key.as_ref().map(|_| self.cv.begin_layer(w_px, h_px));
                    let (origin_x, origin_y) = if saved.is_some() { (pad, pad) } else { (x, sheet.top) };
                    let all_ready = self.draw_page_items(&content.items, &runs, origin_x, origin_y, bolder, sheet);
                    if let (Some(saved), Some(key)) = (saved, layer_key) {
                        let layer = self.cv.finish_layer(saved);
                        self.cv.picture(&layer, layer_rect, 1.0);
                        if all_ready {
                            if let Some(reader) = &mut self.reader {
                                if reader.page_layers.len() >= MAX_PAGE_LAYERS {
                                    reader.page_layers.pop_back();
                                }
                                reader.page_layers.push_front((key, layer));
                            }
                        }
                    }
                }
            }
            Err(_) => {
                let words = "This part of the book could not be read.";
                self.cv.text_in(x, sheet.top, sheet.leading, words, BODY, palette.quiet);
            }
        }
    }

    /// The name of the chapter that has a page.
    pub(super) fn chapter_name(&mut self, (chapter, page): (u32, u32), sheet: &Sheet) -> Option<String> {
        let id = self.reader.as_ref()?.book_id.clone();
        let offset = self
            .engine
            .get_page(&id, chapter, page, sheet.viewport)
            .map_or(0, |c| c.char_offset_end.saturating_sub(1).max(c.char_offset_start));
        let reader = self.reader.as_ref()?;
        let (_, entry) = &reader.contents[entry_at(&reader.contents, &reader.toc_places, (chapter, offset))?];
        let title = entry.title.trim();
        (!title.is_empty()).then(|| title.to_string())
    }

    /// Page numbers and the name of the chapter along the foot of the window.
    fn draw_reading_foot(
        &mut self,
        shown: &[(Leaf, usize)],
        sheet: &Sheet,
        has_list: bool,
        pages: Option<&[u32]>,
    ) {
        let quiet = self.palette().quiet;
        let foot = self.cv.height - 50.0;
        let title = self
            .current_index()
            .map_or_else(String::new, |i| self.lib.books[i].title.clone());
        let page_of = |(chapter, page): (u32, u32)| {
            pages.map(|pages| {
                let before: u32 = pages.iter().take(chapter as usize).sum();
                (before + page + 1, pages.iter().sum::<u32>())
            })
        };
        if !sheet.is_double || has_list {
            let Some(&(Leaf::Page { chapter, page }, _)) = shown.first() else { return };
            let words = page_of((chapter, page))
                .map_or_else(String::new, |(n, all)| place_words(n, all, &title));
            let right_left = sheet.x[0] + sheet.width - self.text_width(&words, SMALL);
            if let Some(name) = self.chapter_name((chapter, page), sheet) {
                let room = (right_left - sheet.x[0] - 24.0).max(0.0);
                if room > 40.0 {
                    let name = self.cv.setter.shorten(&name, SMALL, room);
                    self.cv.text_in(sheet.x[0], foot, 28.0, &name, SMALL, quiet);
                }
            }
            if !words.is_empty() {
                self.cv.text_in(right_left, foot, 28.0, &words, SMALL, quiet);
            }
            return;
        }
        let mut left_taken = 0.0;
        let mut right_taken = 0.0;
        let mut left_chapter = None;
        let mut right_chapter = None;
        if let Some(&(Leaf::Page { chapter, page }, _)) = shown.first() {
            left_chapter = self.chapter_name((chapter, page), sheet);
            if let Some((n, all)) = page_of((chapter, page)) {
                let words = place_words(n, all, &title);
                left_taken = self.text_width(&words, SMALL);
                self.cv.text_in(sheet.x[0], foot, 28.0, &words, SMALL, quiet);
            }
        }
        if let Some(&(Leaf::Page { chapter, page }, 1)) = shown.get(1) {
            right_chapter = self.chapter_name((chapter, page), sheet);
            if let Some((n, _)) = page_of((chapter, page)) {
                let words = numerals(n, &title);
                right_taken = self.text_width(&words, SMALL);
                let x = sheet.x[1] + sheet.width - right_taken;
                self.cv.text_in(x, foot, 28.0, &words, SMALL, quiet);
            }
        }
        let chapter = match (left_chapter, right_chapter) {
            (Some(l), Some(r)) if l != r => Some(format!("{l}  ·  {r}")),
            (Some(l), _) => Some(l),
            (None, Some(r)) => Some(r),
            (None, None) => None,
        };
        if let Some(name) = chapter {
            let spread_left = sheet.x[0];
            let spread_right = sheet.x[1] + sheet.width;
            let mid = (spread_left + spread_right) * 0.5;
            let from_left = mid - (spread_left + left_taken + 24.0);
            let from_right = (spread_right - right_taken - 24.0) - mid;
            let room = 2.0 * from_left.min(from_right);
            if room > 60.0 {
                let name = self.cv.setter.shorten(&name, SMALL, room);
                let x = mid - self.text_width(&name, SMALL) * 0.5;
                self.cv.text_in(x, foot, 28.0, &name, SMALL, quiet);
            }
        }
    }

    /// Draw text glyphs, decorations, rules, rects and pictures of a page at `(origin_x, origin_y)`.
    /// Returns `false` if any picture on the page is still waiting to be decoded.
    fn draw_page_items(
        &mut self,
        items: &[DisplayItemDto],
        runs: &[kruthi_core::GlyphRun],
        origin_x: f32,
        origin_y: f32,
        bolder: f32,
        sheet: &Sheet,
    ) -> bool {
        let palette = self.palette();
        let mut all_ready = true;
        let mut at = 0usize;
        let mut batch_start = 0usize;
        let mut batch_key: Option<(u16, u32, u32, Ink)> = None;
        let flush = |cv: &mut crate::canvas::Canvas,
                     batch_start: &mut usize,
                     batch_end: usize,
                     batch_key: &mut Option<(u16, u32, u32, Ink)>| {
            if let Some((_, _, b_bits, ink)) = batch_key.take() {
                if batch_end > *batch_start {
                    let run_bolder = f32::from_bits(b_bits);
                    cv.glyph_batch(&runs[*batch_start..batch_end], (origin_x, origin_y), run_bolder, ink);
                }
            }
            *batch_start = batch_end;
        };
        for (i, item) in items.iter().enumerate() {
            let is_text = matches!(item, DisplayItemDto::TextRun { .. });
            let is_link =
                matches!(item, DisplayItemDto::TextRun { link_href: Some(_), .. });
            let is_bold = matches!(
                item,
                DisplayItemDto::TextRun { style, .. }
                    if style.font_weight == kruthi_core::FontWeight::Bold
            );
            let ink = if is_link { palette.blue } else { palette.ink };
            if !is_text {
                flush(&mut self.cv, &mut batch_start, at, &mut batch_key);
            }
            while at < runs.len() && runs[at].item_index as usize <= i {
                let extra = if is_bold && crate::canvas::is_single_weight_font(runs[at].font.0) {
                    0.022
                } else {
                    0.0
                };
                let key = (runs[at].font.0, runs[at].font_size_px.to_bits(), (bolder + extra).to_bits(), ink);
                if batch_key != Some(key) {
                    flush(&mut self.cv, &mut batch_start, at, &mut batch_key);
                    batch_key = Some(key);
                }
                at += 1;
            }
            if !is_text {
                all_ready &= self.draw_item(item, origin_x, origin_y, sheet);
            } else {
                let needs_deco = matches!(
                    item,
                    DisplayItemDto::TextRun { style, link_href, .. }
                        if (style.underline && link_href.is_none()) || style.strikethrough
                );
                if needs_deco {
                    flush(&mut self.cv, &mut batch_start, at, &mut batch_key);
                    all_ready &= self.draw_item(item, origin_x, origin_y, sheet);
                }
            }
        }
        flush(&mut self.cv, &mut batch_start, at, &mut batch_key);
        all_ready
    }

    /// Everything on a page but the letters. Returns `false` if a picture is still decoding.
    fn draw_item(&mut self, item: &DisplayItemDto, left: f32, top: f32, sheet: &Sheet) -> bool {
        let palette = self.palette();
        match item {
            DisplayItemDto::TextRun { x, baseline, width, style, font_size_px, link_href, .. } => {
                if style.underline && link_href.is_none() {
                    let y = top + baseline + font_size_px * 0.14;
                    self.cv.rule(left + x, y, *width, palette.ink);
                }
                if style.strikethrough {
                    let y = top + baseline - font_size_px * 0.24;
                    self.cv.rule(left + x, y, *width, palette.ink);
                }
                true
            }
            // Bars beside quotations (`width <= 6.0`) are left out: they are indented already.
            DisplayItemDto::Rule { x, y, width, .. } if *width > 6.0 => {
                self.cv.rule(left + x, top + y, *width, palette.quiet.faded(0.45));
                true
            }
            DisplayItemDto::Rule { .. } => true,
            DisplayItemDto::Rect { x, y, width, height, .. } if *width > 6.0 => {
                let r = Rect::new(left + x, top + y, *width, *height);
                self.cv.fill(r, palette.ink.faded(0.06));
                true
            }
            DisplayItemDto::Rect { .. } => true,
            DisplayItemDto::Image { x, y, width, height, src, alt, .. } => {
                let r = Rect::new(left + x, top + y, *width, *height);
                let file = self.current_index().map(|i| self.lib.books[i].file.clone());
                let picture = file.and_then(|f| self.picture(f, Some(src.clone()), r));
                match picture {
                    Some(picture) => {
                        let is_night = self.paper() == Paper::Night;
                        if is_night && crate::canvas::pixmap_has_transparency(&picture) {
                            let pad = 6.0;
                            let mat = Rect::new(r.x - pad, r.y - pad, r.w + 2.0 * pad, r.h + 2.0 * pad);
                            self.cv.round_fill(mat, 6.0, Ink::new(0xd4d8dd).faded(0.86));
                            self.cv.picture(&picture, r, 0.92);
                        } else {
                            self.cv.picture(&picture, r, self.picture_opacity());
                        }
                        true
                    }
                    None if !alt.is_empty() && r.h >= sheet.leading => {
                        let t = SMALL;
                        let words = self.cv.setter.shorten(alt, t, r.w);
                        self.cv.text_in(r.x, r.y, 24.0, &words, t, palette.quiet);
                        false
                    }
                    None => false,
                }
            }
        }
    }

    /// Pictures are dimmed at night.
    fn picture_opacity(&self) -> f32 {
        if self.paper() == Paper::Night { 0.75 } else { 1.0 }
    }

    /// The cover is on the left, as when a real book lies open.
    fn draw_front_cover(&mut self, sheet: &Sheet) {
        let Some(index) = self.current_index() else { return };
        let book = &self.lib.books[index];
        let (cover, ratio) = (book.cover, book.cover_ratio());
        let room = (self.cv.height - READ_LINE - 32.0 - sheet.top).max(40.0);
        let tall = room.min(sheet.width / ratio);
        let left = sheet.x[0] + (sheet.width - tall * ratio) * 0.5;
        let r = Rect::new(left, sheet.top + (room - tall) * 0.5, tall * ratio, tall);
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
        let t = Type::page(18.0);
        let h = self.cv.height;
        let leading = if is_kannada(&note.text) { 27.0 } else { 22.0 };
        let margin = sheet.x[0] - 20.0 - 24.0;
        let go = Action::GoTo(note.place);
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

    /// Typefaces, sizes and backgrounds, over the page that they change.
    fn draw_type_panel(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        // Pressing anything else puts the panel away.
        let top_y = 62.0 + self.phone.insets.top;
        let panel_h = if self.open_book_is_kannada() { 522.0 } else { 462.0 };
        self.zone(Rect::new(0.0, top_y - 4.0, w, h), Action::Panel(Panel::Type));
        let area = Rect::new((w - EDGE - 340.0).max(8.0), top_y, 340.0, panel_h);
        self.draw_raised(area, 14.0);
        self.zone(area, Action::Nothing);
        let (x, right) = (area.x + 22.0, area.x + area.w - 22.0);
        let y = self.draw_type_controls(x, right, area.y + 22.0) + 10.0;
        self.button((x, y, 44.0), "All settings", BODY, palette.ink, Action::OpenSettings);
        self.draw_read_aloud(right, y, 44.0);
    }

    /// A surface that lies over the page.
    fn draw_raised(&mut self, area: Rect, radius: f32) {
        let is_dark = self.paper() == Paper::Night;
        let palette = self.palette();
        // A soft shadow, of thin layers. At night the surface is lighter than the page instead.
        for i in 1..=if is_dark { 0 } else { 9_u8 } {
            let out = f32::from(i) * 2.0;
            let r = Rect::new(area.x - out, area.y - out + 2.0, area.w + 2.0 * out, area.h + 2.0 * out);
            self.cv.round_fill(r, radius + out, palette.ink.faded(0.007));
        }
        self.cv.round_fill(area, radius, if is_dark { RAISED_AT_NIGHT } else { palette.page });
        self.cv.round_outline(area, radius, 1.0, palette.line);
    }

    /// Page numbers for every entry of the open book's table of contents, once counted.
    pub(super) fn toc_entry_pages(&mut self, pages: Option<&[u32]>) -> Vec<Option<u32>> {
        let Some(reader) = &self.reader else { return Vec::new() };
        let contents = reader.contents.clone();
        let toc_places = reader.toc_places.clone();
        let Some(index) = self.current_index() else { return vec![None; contents.len()] };
        let has_fragments = contents.iter().any(|(_, e)| e.fragment.is_some());
        let frag_counts = if has_fragments {
            let places: Vec<Place> = toc_places.iter().map(|p| p.unwrap_or_default()).collect();
            self.pages_of(index, places)
        } else {
            None
        };
        contents
            .iter()
            .enumerate()
            .map(|(i, (_, entry))| {
                if entry.fragment.is_some() {
                    frag_counts.as_ref().and_then(|c| c.places.get(i).copied().flatten())
                } else {
                    pages
                        .zip(entry.spine_index)
                        .map(|(pages, c)| pages.iter().take(c as usize).sum::<u32>() + 1)
                }
            })
            .collect()
    }

    /// End offset of the open leaf, so `entry_at` highlights subsections starting mid-page.
    pub(super) fn active_toc_place(&mut self) -> (u32, u32) {
        let sheet = self.sheet();
        let Some(reader) = &self.reader else { return (0, 0) };
        let (id, at, fallback) = (reader.book_id.clone(), reader.at, reader.place);
        if let Leaf::Page { chapter, page } = at {
            if let Ok(content) = self.engine.get_page(&id, chapter, page, sheet.viewport) {
                return (chapter, content.char_offset_end.saturating_sub(1).max(content.char_offset_start));
            }
        }
        (fallback.chapter, fallback.offset)
    }

    fn draw_contents(&mut self, area: Rect, pages: Option<&[u32]>) {
        let palette = self.palette();
        let at_place = self.active_toc_place();
        let entry_pages = self.toc_entry_pages(pages);
        let book_title = self
            .current_index()
            .map(|i| self.lib.books[i].title.clone())
            .unwrap_or_default();
        let Some(reader) = &self.reader else { return };
        let contents = reader.contents.clone();
        let toc_places = reader.toc_places.clone();
        let x = area.x + if area.x > 0.0 { 48.0 } else { EDGE };
        let right = area.x + area.w - EDGE;
        let list_top = TOP + self.phone.insets.top;
        let list = Rect::new(area.x, list_top, area.w, area.h - list_top);
        let t = Type::size(16.0);
        let height = |entry: &TocEntryDto| if is_kannada(&entry.title) { 42.0 } else { 36.0 };
        let total: f32 = contents.iter().map(|(_, e)| height(e)).sum::<f32>() + 48.0 + self.bookmarks_height(38.0);
        let at = self.scrolled(ScrollId::Contents, list, false, total - list.h);
        let current = entry_at(&contents, &toc_places, at_place);
        self.cv.push_clip(list);
        let mut y = self.draw_bookmarks(x, right, list.y - at, 38.0, SMALL);
        for (i, (depth, entry)) in contents.iter().enumerate() {
            let r = Rect::new(x, y, right - x, height(entry));
            y += r.h;
            if !self.cv.shows(&r) {
                continue;
            }
            let ink = if Some(i) == current { palette.ink } else { palette.quiet };
            let page = entry_pages.get(i).copied().flatten();
            let number = page.map(|p| numerals(p, &book_title)).unwrap_or_default();
            let number_width = self.text_width(&number, BODY);
            let left = x + (*depth).min(5) as f32 * 28.0;
            let title = self.cv.setter.shorten(&entry.title, t, right - left - number_width - 24.0);
            let baseline = r.y + self.cv.setter.baseline(t, r.h);
            self.cv.text(left, baseline, &title, t, ink);
            self.cv.text(right - number_width, baseline, &number, BODY, ink);
            if entry.spine_index.is_some() {
                self.zone(r, Action::Contents(i));
            }
        }
        if contents.is_empty() {
            let words = "This book has no table of contents.";
            self.cv.text_in(x, y, 36.0, words, t, palette.quiet);
        }
        self.cv.pop_clip();
    }
}

impl crate::library::Book {
    pub(crate) fn cover_is_picture(&self) -> bool {
        !matches!(self.cover, Cover::Plain(_))
    }
}
