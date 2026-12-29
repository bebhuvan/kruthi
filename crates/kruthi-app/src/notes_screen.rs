//! Every marked passage and note, book by book.

mod phone;

use std::collections::HashMap;
use std::ops::Range;

use kruthi_core::KruthiError;

use crate::app::{Action, App, FieldId, Request, Screen, ScrollId, EDGE};
use crate::canvas::{is_kannada, Rect, Type};
use crate::library::{has_words, numerals, search_words, Book};
use crate::reader::{in_one_line, notes_by_mark, Place};
use crate::settings::Colour;

const SMALL: Type = Type::size(14.0);
const BODY: Type = Type::size(15.0);
const PASSAGE: Type = Type::page(25.0);
const NOTE: Type = Type::page(21.0);
/// Height of the row with the app's name.
const TOP: f32 = 76.0;
/// Height of the title above the notes.
const HEAD: f32 = 172.0;

/// A marked passage.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    id: String,
    place: (u32, u32),
    made_at: i64,
    colour: Colour,
    text: String,
    note: String,
}

#[derive(Debug, Clone, PartialEq)]
struct BookNotes {
    book_id: String,
    entries: Vec<Entry>,
}

/// An entry divided into lines.
#[derive(Debug, Clone)]
struct Set {
    /// Index in [`BookNotes::entries`].
    entry: usize,
    text: Vec<Range<usize>>,
    note: Vec<Range<usize>>,
    height: f32,
}

/// A book and those of its notes that are shown.
#[derive(Debug, Clone)]
struct Section {
    /// Index in [`Notebook::books`].
    book: usize,
    sets: Vec<Set>,
    title: Vec<String>,
    height: f32,
}

/// What the page of all notes shows.
#[derive(Debug, Default)]
pub(crate) struct Notebook {
    /// The book that was marked last comes first.
    books: Vec<BookNotes>,
    /// Only passages of this colour.
    pub colour: Option<Colour>,
    /// Lines are divided again only when something changed.
    sections: Vec<Section>,
    sections_for: Option<(f32, String, Option<Colour>)>,
}

impl Notebook {
    /// Whether an entry is among those that were asked for.
    fn shows(&self, e: &Entry, book: &Book, words: &[String]) -> bool {
        self.colour.is_none_or(|c| c == e.colour)
            && has_words(&format!("{} {} {} {}", e.text, e.note, book.title, book.author), words)
    }
}

/// The columns of the page.
#[derive(Debug, Clone, Copy)]
struct Columns {
    cover: f32,
    /// Right edge of the page numbers.
    number: f32,
    text: f32,
    width: f32,
    is_phone: bool,
}

impl Columns {
    fn new(w: f32) -> Self {
        let is_wide = w >= 1080.0;
        let (cover, text) = if is_wide { (180.0, 420.0) } else { (110.0, 264.0) };
        Self { cover, number: text - 28.0, text, width: (w - EDGE - text).clamp(120.0, 760.0), is_phone: false }
    }
}

fn passage_leading(text: &str) -> f32 {
    if is_kannada(text) { 46.0 } else { 36.0 }
}

fn note_leading(text: &str) -> f32 {
    if is_kannada(text) { 36.0 } else { 28.0 }
}

impl Notebook {
    pub(crate) fn is_empty(&self) -> bool {
        self.books.is_empty()
    }

    /// Notes of every colour again.
    pub(crate) fn show_all(&mut self) {
        self.colour = None;
    }
}

impl App {
    /// Read the notes of all books again.
    pub(crate) fn load_notebook(&mut self) {
        let read = || -> Result<Vec<BookNotes>, KruthiError> {
            let mut books = Vec::new();
            for book in &self.lib.books {
                let marks = self.engine.list_highlights(&book.id)?;
                if marks.is_empty() {
                    continue;
                }
                let mut notes: HashMap<String, String> = notes_by_mark(&self.engine, &book.id)?;
                let entries = marks.into_iter().map(|m| Entry {
                    place: (m.anchor.start.chapter_index, m.anchor.start.char_offset),
                    made_at: m.created_at,
                    colour: Colour::named(&m.color),
                    text: in_one_line(&m.anchor.exact),
                    note: notes.remove(&m.id).unwrap_or_default(),
                    id: m.id,
                });
                books.push(BookNotes { book_id: book.id.clone(), entries: entries.collect() });
            }
            books.sort_by_key(|b| {
                std::cmp::Reverse(b.entries.iter().map(|e| e.made_at).max())
            });
            Ok(books)
        };
        match read() {
            Ok(books) => self.notebook.books = books,
            Err(err) => self.notice = Some(format!("Your notes could not be read ({err}).")),
        }
        self.notebook.sections_for = None;
    }

    /// Divide what is shown into lines, unless that has been done.
    fn set_notebook(&mut self, columns: &Columns) {
        let query = self.field_text(FieldId::FindNotes).to_string();
        let wanted = (columns.width, query, self.notebook.colour);
        if self.notebook.sections_for.as_ref() == Some(&wanted) {
            return;
        }
        let words = search_words(&wanted.1);
        if columns.is_phone {
            self.set_phone_notebook(columns, &words);
            self.notebook.sections_for = Some(wanted);
            return;
        }
        let setter = &self.cv.setter;
        let mut sections = Vec::new();
        for (index, notes) in self.notebook.books.iter().enumerate() {
            let Some(book) = self.lib.get(&notes.book_id) else { continue };
            let sets: Vec<Set> = notes
                .entries
                .iter()
                .enumerate()
                .filter(|(_, e)| self.notebook.shows(e, book, &words))
                .map(|(entry, e)| {
                    let text = setter.wrap_typed(&e.text, PASSAGE, columns.width);
                    let mut height = text.len() as f32 * passage_leading(&e.text) + 40.0;
                    let mut note = Vec::new();
                    if !e.note.is_empty() {
                        note = setter.wrap_typed(&e.note, NOTE, columns.width);
                        height += 12.0 + note.len() as f32 * note_leading(&e.note);
                    }
                    Set { entry, text, note, height }
                })
                .collect();
            if sets.is_empty() {
                continue;
            }
            let title = setter.wrap(&book.title, BODY, columns.cover);
            let beside = columns.cover / book.cover_ratio() + title.len() as f32 * 30.0 + 44.0;
            let height = 96.0 + sets.iter().map(|s| s.height).sum::<f32>().max(beside);
            sections.push(Section { book: index, sets, title, height });
        }
        self.notebook.sections = sections;
        self.notebook.sections_for = Some(wanted);
    }

    pub(crate) fn draw_notebook(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let columns = Columns::new(w);
        self.set_notebook(&columns);
        let sections = std::mem::take(&mut self.notebook.sections);
        let top_bar = TOP + self.phone.insets.top;
        let head = HEAD + self.phone.insets.top;
        let total = head + sections.iter().map(|s| s.height).sum::<f32>();
        let area = Rect::new(0.0, top_bar, w, h - top_bar);
        let at = self.scrolled(ScrollId::Notes, area, false, total - h);
        self.cv.push_clip(area);
        let mut y = head - at;
        for section in &sections {
            if self.cv.shows(&Rect::new(0.0, y, w, section.height)) {
                self.draw_section(section, y, &columns);
            }
            y += section.height;
        }
        if sections.is_empty() {
            let has_notes = !self.notebook.books.is_empty();
            let words = if has_notes { "Nothing found." } else { "Nothing here yet." };
            self.cv.text_in(columns.text, y + 44.0, 34.0, words, Type::size(18.0), palette.quiet);
        }
        self.notebook.sections = sections;
        self.draw_notebook_head(self.phone.insets.top - at, &columns);
        self.cv.pop_clip();
        self.nav();
    }

    fn draw_notebook_head(&mut self, y: f32, columns: &Columns) {
        let palette = self.palette();
        let w = self.cv.width;
        self.cv.text_in(EDGE, y + 100.0, 48.0, "Notes", Type::size(32.0), palette.ink);
        self.cv.rule(EDGE, y + HEAD - 1.0, w - 2.0 * EDGE, palette.line);
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(columns.text, y + HEAD + 6.0, 34.0, &notice, SMALL, palette.red);
        }
        if self.notebook.books.is_empty() {
            return;
        }
        let save = "Save as a file";
        let mut x = w - EDGE - self.text_width(save, BODY);
        self.hover_button((x, y + 102.0, 44.0), save, BODY, palette.ink, Action::SaveNotes);
        x -= 30.0 + 4.0 * 34.0 + 3.0 * 6.0;
        let field = Rect::new(columns.text, y + 100.0, x - 24.0 - columns.text, 48.0);
        let hint = if field.w >= 220.0 { "Find in your notes" } else { "Find" };
        self.draw_field(FieldId::FindNotes, field, Type::size(18.0), hint);
        for colour in Colour::ALL {
            let action = Action::ShowColour(colour);
            self.draw_colour(colour, (x, y + 104.0, 34.0), false, action, self.notebook.colour);
            x += 40.0;
        }
    }

    fn draw_section(&mut self, section: &Section, y: f32, columns: &Columns) {
        let palette = self.palette();
        let notes = self.notebook.books[section.book].clone();
        let Some(index) = self.lib.index(&notes.book_id) else { return };
        let book = self.lib.books[index].clone();
        // The cover stays in sight while its notes move past.
        let tall = columns.cover / book.cover_ratio();
        let beside = tall + 14.0 + section.title.len() as f32 * 30.0 + 30.0;
        let lowest = y + section.height - 52.0 - beside;
        let top = (y + 44.0).max((TOP + self.phone.insets.top + 24.0).min(lowest));
        let cover = Rect::new(EDGE, top, columns.cover, tall);
        self.draw_cover(index, book.cover, cover, cover);
        self.zone(cover, Action::OpenBook(book.id.clone()));
        let mut below = top + tall + 14.0;
        for line in &section.title {
            let leading = if is_kannada(line) { 30.0 } else { 26.0 };
            self.cv.text_in(EDGE, below, leading, line, BODY, palette.ink);
            below += leading;
        }
        let author = self.cv.setter.shorten(&book.author, SMALL, columns.cover);
        self.cv.text_in(EDGE, below, 28.0, &author, SMALL, palette.quiet);

        let pages = self.pages_of(index, notes.entries.iter().map(|e| e.place.into()).collect());
        let mut y = y + 44.0;
        for set in &section.sets {
            let entry = &notes.entries[set.entry];
            let leading = passage_leading(&entry.text);
            let area = Rect::new(columns.text, y, columns.width, set.height);
            let mut line_y = y;
            y += set.height;
            if !self.cv.shows(&area) {
                continue;
            }
            let page = pages.as_ref().and_then(|p| p.places.get(set.entry).copied().flatten());
            let baseline = self.cv.setter.baseline_for(&entry.text, PASSAGE, leading);
            if let Some(page) = page {
                let page = numerals(page, &book.title);
                let x = columns.number - self.text_width(&page, BODY);
                self.cv.text(x, line_y + baseline, &page, BODY, palette.quiet);
            }
            for line in &set.text {
                let line = entry.text[line.clone()].trim_end();
                let line_base = self.cv.setter.baseline_for(line, PASSAGE, leading);
                let width = self.text_width(line, PASSAGE);
                let back = Rect::new(columns.text, line_y + 1.0, width, leading - 2.0);
                self.cv.fill(back, entry.colour.ink(false));
                self.cv.text(columns.text, line_y + line_base, line, PASSAGE, palette.ink);
                line_y += leading;
            }
            line_y += 12.0;
            let leading = note_leading(&entry.note);
            for line in &set.note {
                let line = entry.note[line.clone()].trim_end();
                self.cv.text_in(columns.text, line_y, leading, line, NOTE, palette.red);
                line_y += leading;
            }
            let area = Rect::new(area.x, area.y, area.w, area.h - 40.0);
            let open = Action::OpenMark { book_id: book.id.clone(), mark_id: entry.id.clone() };
            self.zone(area, open);
        }
    }

    pub(crate) fn show_colour(&mut self, colour: Colour) {
        let known = &mut self.notebook.colour;
        *known = (*known != Some(colour)).then_some(colour);
        self.scroll_to(ScrollId::Notes, 0.0);
    }

    pub(crate) fn save_waiting_notes(&mut self) {
        if std::mem::take(&mut self.has_notes_waiting) && self.screen == Screen::Notes {
            self.notice = None;
            self.save_notes();
        }
    }

    /// Offer the notes that are shown as a text file.
    pub(crate) fn save_notes(&mut self) {
        let columns = if self.is_phone() { Columns::phone(self.cv.width) } else { Columns::new(self.cv.width) };
        self.set_notebook(&columns);
        let mut parts = Vec::new();
        self.has_notes_waiting = false;
        for section in self.notebook.sections.clone() {
            let notes = self.notebook.books[section.book].clone();
            let Some(index) = self.lib.index(&notes.book_id) else { continue };
            let places: Vec<Place> = notes.entries.iter().map(|e| e.place.into()).collect();
            let key = self.count_job(index, &self.sheet(), places.clone()).key;
            let pages = self.pages_of(index, places);
            self.has_notes_waiting |= pages.is_none() && !self.uncountable.contains(&key);
            let book = &self.lib.books[index];
            let names = [book.title.as_str(), book.author.as_str()];
            let names: Vec<&str> = names.into_iter().filter(|n| !n.is_empty()).collect();
            parts.push(format!("# {}", names.join(", ")));
            for set in &section.sets {
                let entry = &notes.entries[set.entry];
                parts.push(format!("> {}", entry.text));
                if !entry.note.is_empty() {
                    parts.push(entry.note.clone());
                }
                let page = pages.as_ref().and_then(|p| p.places.get(set.entry).copied().flatten());
                parts.extend(page.map(|page| format!("Page {page}")));
            }
        }
        if self.has_notes_waiting {
            self.notice = Some("Your notes will be saved once their pages have been counted.".into());
        } else if !parts.is_empty() {
            let text = parts.join("\n\n") + "\n";
            self.requests.push(Request::SaveText { name: "Kruthi notes.md".into(), text });
        }
    }
}
