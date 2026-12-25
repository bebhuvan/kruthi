//! Every marked passage and note, in one column.

use super::{
    is_kannada, Action, App, Colour, Columns, FieldId, Rect, ScrollId, Section, Set, Type,
};
use crate::app::Screen;

const SIDE: f32 = 26.0;
const T17: Type = Type::size(17.0);
const T19: Type = Type::size(19.0);
const PASSAGE: Type = Type::size(22.0);
const NOTE: Type = Type::size(20.0);
const COVER: f32 = 84.0;
/// From the top row to the first book.
const HEAD: f32 = 202.0;

fn passage_leading(text: &str) -> f32 {
    if is_kannada(text) { 41.0 } else { 32.0 }
}

fn note_leading(text: &str) -> f32 {
    if is_kannada(text) { 34.0 } else { 27.0 }
}

impl Columns {
    pub(super) fn phone(w: f32) -> Self {
        Self { cover: COVER, number: 0.0, text: SIDE, width: w - 2.0 * SIDE, is_phone: true }
    }
}

impl App {
    pub(super) fn set_phone_notebook(&mut self, columns: &Columns, words: &[String]) {
        let setter = &self.cv.setter;
        let mut sections = Vec::new();
        for (index, notes) in self.notebook.books.iter().enumerate() {
            let Some(book) = self.lib.get(&notes.book_id) else { continue };
            let shown = notes.entries.iter().enumerate();
            let shown = shown.filter(|(_, e)| self.notebook.shows(e, book, words));
            let sets: Vec<Set> = shown
                .map(|(entry, e)| {
                    let text = setter.wrap_typed(&e.text, PASSAGE, columns.width);
                    let mut lines = text.len() as f32;
                    // Room for the page number after the last line, or below it.
                    let last = text.last().map_or("", |r| e.text[r.clone()].trim_end());
                    if setter.width(last, PASSAGE) + 58.0 > columns.width {
                        lines += 1.0;
                    }
                    let mut height = lines * passage_leading(&e.text) + 24.0;
                    let mut note = Vec::new();
                    if !e.note.is_empty() {
                        note = setter.wrap_typed(&e.note, NOTE, columns.width);
                        height += 8.0 + note.len() as f32 * note_leading(&e.note);
                    }
                    Set { entry, text, note, height }
                })
                .collect();
            if sets.is_empty() {
                continue;
            }
            let title = setter.wrap(&book.title, Type::size(21.0), columns.width - COVER - 16.0);
            let tall = (COVER / book.cover_ratio()).round();
            let height = tall + 22.0 + sets.iter().map(|s| s.height).sum::<f32>() + 34.0;
            sections.push(Section { book: index, sets, title, height });
        }
        self.notebook.sections = sections;
    }

    pub(crate) fn draw_phone_notebook(&mut self) {
        let palette = self.palette();
        let (w, h, insets) = (self.cv.width, self.cv.height, self.phone.insets);
        let columns = Columns::phone(w);
        self.set_notebook(&columns);
        let sections = std::mem::take(&mut self.notebook.sections);
        let row = insets.top + 6.0;
        let area = Rect::new(0.0, row + 44.0, w, h - row - 44.0);
        let below = insets.keyboard.max(insets.bottom);
        let total = HEAD - 44.0 + sections.iter().map(|s| s.height).sum::<f32>() + below;
        let at = self.scrolled(ScrollId::Notes, area, false, total - area.h);
        self.cv.push_clip(area);
        let top = row - at;
        let title = Type::size(64.0).tracked(-0.03);
        self.cv.text_in(SIDE - 2.0, top + 64.0, 70.0, "Notes", title, palette.ink);
        if !self.notebook.books.is_empty() {
            let mut x = w - SIDE - 4.0 * 32.0 - 3.0 * 5.0;
            for colour in Colour::ALL {
                let action = Action::ShowColour(colour);
                self.draw_colour(colour, (x, top + 86.0, 32.0), false, action, self.notebook.colour);
                x += 37.0;
            }
            let field = Rect::new(SIDE, top + 142.0, columns.width, 48.0);
            self.draw_field(FieldId::FindNotes, field, Type::size(23.0), "Find in your notes");
        }
        let mut y = top + HEAD;
        for section in &sections {
            if self.cv.shows(&Rect::new(0.0, y, w, section.height)) {
                self.draw_phone_section(section, y, &columns);
            }
            y += section.height;
        }
        if sections.is_empty() {
            let has_notes = !self.notebook.books.is_empty();
            let words = if has_notes {
                "Nothing found."
            } else {
                "Nothing here yet. Hold a word in a book to mark it."
            };
            let from = if has_notes { y } else { top + 146.0 };
            for (i, line) in self.cv.setter.wrap(words, T19, columns.width).iter().enumerate() {
                self.cv.text_in(SIDE, from + 10.0 + i as f32 * 26.0, 26.0, line, T19, palette.quiet);
            }
        }
        let can_save = !sections.is_empty();
        self.notebook.sections = sections;
        self.cv.pop_clip();
        self.cv.fill(Rect::new(0.0, 0.0, w, area.y), palette.page);
        self.button((SIDE, row, 44.0), "Shelves", T19, palette.ink, Action::Go(Screen::Shelves));
        if let Some(notice) = self.notice.clone() {
            let notice = self.cv.setter.shorten(&notice, T17, columns.width);
            self.cv.text_in(SIDE, row + 40.0, 24.0, &notice, T17, palette.red);
        } else if can_save {
            let save = "Save as a file";
            let x = w - SIDE - self.text_width(save, T19);
            self.button((x, row, 44.0), save, T19, palette.ink, Action::SaveNotes);
        }
    }

    fn draw_phone_section(&mut self, section: &Section, y: f32, columns: &Columns) {
        let palette = self.palette();
        let notes = self.notebook.books[section.book].clone();
        let Some(index) = self.lib.index(&notes.book_id) else { return };
        let book = self.lib.books[index].clone();
        self.cv.rule(0.0, y, self.cv.width, palette.ink);
        let tall = (COVER / book.cover_ratio()).round();
        let cover = Rect::new(SIDE, y + 1.0, COVER, tall);
        self.draw_cover(index, book.cover, cover, cover);
        self.zone(cover, Action::OpenBook(book.id.clone()));
        let x = SIDE + COVER + 16.0;
        let room = columns.width - COVER - 16.0;
        let author = self.cv.setter.shorten(&book.author, T17, room);
        let mut line_y = cover.y + tall - 24.0;
        self.cv.text_in(x, line_y, 24.0, &author, T17, palette.quiet);
        for line in section.title.iter().rev().take(3) {
            let leading = if is_kannada(line) { 34.0 } else { 28.0 };
            line_y -= leading;
            self.cv.text_in(x, line_y, leading, line, Type::size(21.0), palette.ink);
        }
        let pages = self.pages_of(index, notes.entries.iter().map(|e| e.place).collect());
        let mut y = cover.y + tall + 21.0;
        for set in &section.sets {
            let entry = &notes.entries[set.entry];
            let leading = passage_leading(&entry.text);
            let area = Rect::new(SIDE, y, columns.width, set.height);
            let bottom = y + set.height;
            if !self.cv.shows(&area) {
                y = bottom;
                continue;
            }
            let mut end = SIDE;
            for line in &set.text {
                let line = entry.text[line.clone()].trim_end();
                let width = self.text_width(line, PASSAGE);
                self.cv.fill(Rect::new(SIDE, y + 2.0, width, leading - 4.0), entry.colour.ink(false));
                self.cv.text_in(SIDE, y, leading, line, PASSAGE, palette.ink);
                end = SIDE + width;
                y += leading;
            }
            let page = pages.as_ref().and_then(|p| p.places.get(set.entry).copied().flatten());
            let fits = end - SIDE + 58.0 <= columns.width;
            if let Some(page) = page {
                let baseline = self.cv.setter.baseline(PASSAGE, leading);
                let (x, top) = if fits { (end + 10.0, y - leading) } else { (SIDE, y) };
                self.cv.text(x, top + baseline, &page.to_string(), T17, palette.quiet);
            }
            if !fits {
                y += leading;
            }
            y += 8.0;
            let leading = note_leading(&entry.note);
            for line in &set.note {
                let line = entry.note[line.clone()].trim_end();
                self.cv.text_in(SIDE, y, leading, line, NOTE, palette.red);
                y += leading;
            }
            let area = Rect::new(area.x, area.y, area.w, area.h - 16.0);
            let open = Action::OpenMark { book_id: book.id.clone(), mark_id: entry.id.clone() };
            self.zone(area, open);
            y = bottom;
        }
    }
}
