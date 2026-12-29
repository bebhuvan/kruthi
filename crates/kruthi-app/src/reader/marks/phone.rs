//! Marks on a phone. A finger that rests on a word marks it, and more by moving on. What can be
//! done with a passage stands along the foot of the screen, and a star in the margin shows a note.

use super::{is_kannada, Action, App, FieldId, Leaf, Mark, Paper, Rect, Sheet, Type};
use crate::reader::phone::NEAR;
use crate::settings::Colour;

/// Space at both sides of a page.
const SIDE: f32 = 26.0;
const SMALL: Type = Type::size(14.0);
const BODY: Type = Type::size(16.0);
/// What the person wrote.
const WRITTEN: Type = Type::page(20.0);
/// Height of the colours.
const COLOURS: f32 = 64.0;
/// From the top of the sheet for writing to the note, and the room for the note.
const ABOVE_NOTE: f32 = 88.0;
const NOTE: f32 = 128.0;
/// The most lines of a note that are shown below a page.
const MOST: usize = 8;

fn note_leading(text: &str) -> f32 {
    if is_kannada(text) { 36.0 } else { 29.0 }
}

impl App {
    /// Whether a note is being written.
    pub(crate) fn is_writing(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.marks.writing.is_some())
    }

    /// Put away what can be done with a passage. Returns whether that was shown.
    pub(in crate::reader) fn close_marks(&mut self) -> bool {
        if self.is_writing() {
            self.leave_field();
            return true;
        }
        let Some(marks) = self.marks() else { return false };
        let is_open = marks.passage.is_some() || marks.removed.is_some();
        marks.close();
        is_open
    }

    /// Open the mark or the star under a finger. Returns whether there was one.
    pub(in crate::reader) fn tap_mark(&mut self, x: f32, y: f32) -> bool {
        if self.is_writing() || self.has_panel() || self.link_at(x, y).is_some() {
            return false;
        }
        let id = self.star_at(x, y);
        let id = id.or_else(|| NEAR.iter().find_map(|(dx, dy)| self.mark_at(x + dx, y + dy)));
        let Some(id) = id else { return false };
        if let Some(reader) = &mut self.reader {
            reader.note = None;
        }
        self.phone.has_buttons = false;
        self.open_mark(&id);
        true
    }

    /// Marks with notes that start on a page, with the middle of their first lines.
    fn stars(&mut self, (chapter, page): (u32, u32), sheet: &Sheet) -> Vec<(String, f32)> {
        if self.settings.hides_notes {
            return Vec::new();
        }
        let Some(reader) = &self.reader else { return Vec::new() };
        let has_note = |m: &&Mark| m.chapter == chapter && !m.note.is_empty();
        let marks: Vec<Mark> = reader.marks.all.iter().filter(has_note).cloned().collect();
        if marks.is_empty() {
            return Vec::new();
        }
        let id = reader.book_id.clone();
        let Ok(content) = self.engine.get_page(&id, chapter, page, sheet.viewport) else {
            return Vec::new();
        };
        let here = content.char_offset_start..content.char_offset_end;
        let mut stars = Vec::new();
        for mark in marks.into_iter().filter(|m| here.contains(&m.start)) {
            let shown = [(Leaf::Page { chapter, page }, 0)];
            if let Some((_, y)) = self.line_of(&shown, (chapter, mark.start, mark.end), sheet) {
                stars.push((mark.id, y));
            }
        }
        stars
    }

    fn star_at(&mut self, x: f32, y: f32) -> Option<String> {
        if x < self.cv.width - 44.0 {
            return None;
        }
        let Leaf::Page { chapter, page } = self.reader.as_ref()?.at else { return None };
        let sheet = self.sheet();
        let stars = self.stars((chapter, page), &sheet).into_iter();
        let nearest = stars.min_by(|a, b| (a.1 - y).abs().total_cmp(&(b.1 - y).abs()))?;
        ((nearest.1 - y).abs() < 22.0).then_some(nearest.0)
    }

    pub(in crate::reader) fn draw_stars(&mut self, page: (u32, u32), sheet: &Sheet) {
        let t = Type::page(26.0);
        let red = self.palette().red;
        // The margin of this page, which may be on its way.
        let right = sheet.x[0] + sheet.width + (self.cv.width - sheet.width) * 0.5;
        let x = right - 16.0 - self.text_width("*", t) * 0.5;
        for (_, y) in self.stars(page, sheet) {
            self.cv.text_in(x, y - 22.0, 52.0, "*", t, red);
        }
    }

    // ── Along the foot of the screen ─────────────────────────────────────────

    /// The note of the open passage, divided into lines.
    fn open_note(&self) -> Vec<String> {
        let marks = self.reader.as_ref().map(|r| &r.marks);
        let mark = marks.and_then(|m| m.get(m.passage.as_ref()?.mark.as_ref()?));
        let Some(note) = mark.map(|m| m.note.as_str()).filter(|n| !n.is_empty()) else {
            return Vec::new();
        };
        let mut lines = self.cv.setter.wrap(note, WRITTEN, self.cv.width - 2.0 * SIDE);
        if lines.len() > MOST {
            lines.truncate(MOST);
            lines[MOST - 1].push_str(" …");
        }
        lines
    }

    /// Whether a bottom sheet covers the foot of the page on a phone.
    pub(crate) fn has_phone_sheet(&self) -> bool {
        self.covered().is_some()
            || self.reader.as_ref().is_some_and(|r| r.marks.removed.is_some())
            || (self.screen == crate::app::Screen::Reading && self.notice.is_some())
    }

    /// Top of what covers the page, and the passage it is about.
    fn covered(&self) -> Option<(f32, (u32, u32, u32))> {
        let marks = &self.reader.as_ref()?.marks;
        let (h, insets) = (self.cv.height, self.phone.insets);
        if let Some(mark) = marks.writing.as_ref().and_then(|id| marks.get(id)) {
            let below = insets.keyboard.max(insets.bottom);
            let top = (h - below - 12.0 - NOTE - ABOVE_NOTE).max(insets.top);
            return Some((top, (mark.chapter, mark.start, mark.end)));
        }
        let passage = marks.passage.as_ref().filter(|_| !marks.is_choosing())?;
        if marks.lookup.is_some() {
            let top = h - insets.bottom - self.phone_lookup_height(SIDE);
            return Some((top, (passage.chapter, passage.start, passage.end)));
        }
        let lines = self.open_note();
        let note = match lines.first() {
            Some(line) => 34.0 + lines.len() as f32 * note_leading(line),
            None => 0.0,
        };
        let words = 58.0 + (insets.bottom + 8.0).max(24.0);
        Some((h - words - COLOURS - note, (passage.chapter, passage.start, passage.end)))
    }

    /// Move the page up as far as it takes to see the open passage. Returns the top of what
    /// covers the page.
    pub(in crate::reader) fn raise_page(&mut self) -> Option<f32> {
        if self.reader.as_ref().is_some_and(|r| r.marks.is_choosing()) {
            return None; // Not while a finger is on it.
        }
        self.phone.raised = 0.0;
        let (top, (on, start, end)) = self.covered()?;
        let reader = self.reader.as_ref()?;
        let Leaf::Page { chapter, page } = reader.at else { return Some(top) };
        if chapter != on {
            return Some(top);
        }
        let (id, sheet) = (reader.book_id.clone(), self.sheet());
        self.engine.set_reader_style(sheet.style.clone());
        let rects = self.engine.passage_rects(&id, chapter, page, sheet.viewport, start, end);
        let rects = rects.unwrap_or_default();
        if let (Some(first), Some(last)) = (rects.first(), rects.last()) {
            let shown = ((top - 4.0 - sheet.top) / sheet.leading).floor().max(1.0);
            let first = (first.y / sheet.leading).floor();
            let after = ((last.y + last.height) / sheet.leading).round();
            self.phone.raised = (after - shown).min(first).max(0.0) * sheet.leading;
        }
        Some(top)
    }

    /// A surface over the page, from `top` to the bottom of the screen.
    fn sheet_over_page(&mut self, top: f32, action: Action) {
        let palette = self.palette();
        let area = Rect::new(0.0, top, self.cv.width, self.cv.height - top);
        self.cv.fill(area, palette.page);
        self.cv.rule(0.0, top, area.w, palette.line);
        self.zone(area, action);
    }

    pub(in crate::reader) fn draw_phone_marks(&mut self) {
        let palette = self.palette();
        let below = self.phone.insets.bottom;
        if let Some((top, _)) = self.covered() {
            if self.is_writing() {
                self.draw_phone_writing(top);
            } else {
                self.draw_phone_tools(top);
            }
        } else if self.reader.as_ref().is_some_and(|r| r.marks.removed.is_some()) {
            let top = self.cv.height - below - 60.0;
            self.sheet_over_page(top, Action::Nothing);
            self.link((SIDE, top + 8.0, 44.0), "Undo", BODY, palette.ink, Action::RestoreMark);
        }
        if let Some(notice) = self.notice.clone() {
            let lines = self.cv.setter.wrap(&notice, SMALL, self.cv.width - 2.0 * SIDE);
            let top = self.cv.height - below - 24.0 - lines.len() as f32 * 24.0;
            self.sheet_over_page(top, Action::Nothing);
            for (i, line) in lines.iter().enumerate() {
                let y = top + 12.0 + i as f32 * 24.0;
                self.cv.text_in(SIDE, y, 24.0, line, SMALL, palette.red);
            }
        }
    }

    /// The note, the colours, and the words below them.
    fn draw_phone_tools(&mut self, top: f32) {
        if self.reader.as_ref().is_some_and(|r| r.marks.lookup.is_some()) {
            self.sheet_over_page(top, Action::Nothing);
            return self.draw_phone_lookup(top, SIDE);
        }
        let palette = self.palette();
        let can_look_up = self.can_look_up();
        let w = self.cv.width;
        let Some(reader) = &self.reader else { return };
        let mark = reader.marks.passage.as_ref().and_then(|p| p.mark.as_ref());
        let mark = mark.and_then(|id| reader.marks.get(id)).cloned();
        let copy = if reader.marks.is_copied { "Copied" } else { "Copy" };
        self.sheet_over_page(top, Action::Nothing);
        let mut y = top + 1.0;
        let lines = self.open_note();
        if let Some(first) = lines.first() {
            let leading = note_leading(first);
            for (i, line) in lines.iter().enumerate() {
                let y = y + 18.0 + i as f32 * leading;
                self.cv.text_in(SIDE, y, leading, line, WRITTEN, palette.red);
            }
            let height = 34.0 + lines.len() as f32 * leading;
            self.zone(Rect::new(0.0, y, w, height), Action::WriteOnPassage);
            y += height;
        }
        let is_night = self.paper() == Paper::Night;
        let width = w / Colour::ALL.len() as f32;
        for (i, colour) in Colour::ALL.into_iter().enumerate() {
            let r = Rect::new(i as f32 * width, y, width, COLOURS);
            self.cv.fill(r, colour.ink(is_night));
            if mark.as_ref().is_some_and(|m| m.colour == colour) {
                self.cv.fill(Rect::new(r.x, r.y + r.h - 4.0, r.w, 4.0), palette.ink);
            }
            self.zone(r, Action::Mark(colour));
        }
        y += COLOURS + 10.0;
        let write = if lines.is_empty() { "Note" } else { "Change note" };
        let mut words = vec![(write, Action::WriteOnPassage), (copy, Action::CopyPassage)];
        if can_look_up {
            words.insert(0, ("Meaning", Action::LookUp));
        }
        if mark.is_some() {
            words.push(("Remove", Action::RemoveMark));
        }
        let room = (w - 2.0 * SIDE).max(1.0);
        let sum_body: f32 = words.iter().map(|(text, _)| self.text_width(text, BODY)).sum();
        let min_gaps = (words.len().saturating_sub(1) as f32) * 12.0;
        let t = if sum_body + min_gaps <= room { BODY } else { Type::size(14.0) };
        let sum_w: f32 = words.iter().map(|(text, _)| self.text_width(text, t)).sum();
        let gap = if words.len() > 1 {
            ((room - sum_w) / (words.len() - 1) as f32).clamp(8.0, 26.0)
        } else {
            26.0
        };
        let mut x = SIDE;
        for (text, action) in words {
            x += self.button((x, y, 48.0), text, t, palette.ink, action) + gap;
        }
    }

    /// The note while it is written, above the keyboard.
    fn draw_phone_writing(&mut self, top: f32) {
        let palette = self.palette();
        let w = self.cv.width;
        let Some(marks) = self.reader.as_ref().map(|r| &r.marks) else { return };
        let Some(mark) = marks.writing.as_ref().and_then(|id| marks.get(id)) else { return };
        let words = self.words_of((mark.chapter, mark.start, mark.end));
        self.sheet_over_page(top, Action::Nothing);
        let room = (w - SIDE - 90.0).max(40.0);
        let leading = if is_kannada(&words) { 30.0 } else { 25.0 };
        let mut lines = self.cv.setter.wrap(&words, SMALL, room);
        if lines.len() > 2 {
            lines.truncate(2);
            lines[1] = self.cv.setter.shorten(&format!("{} …", lines[1]), SMALL, room);
        }
        for (i, line) in lines.iter().enumerate() {
            let y = top + 18.0 + i as f32 * leading;
            self.cv.text_in(SIDE, y, leading, line, SMALL, palette.quiet);
        }
        let field = self.composed_field(FieldId::Note);
        let leading = if is_kannada(&field.text) { 42.0 } else { 32.0 };
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let note_h = (self.cv.height - below - 12.0 - top - ABOVE_NOTE).clamp(leading, NOTE);
        let area = Rect::new(SIDE, top + ABOVE_NOTE, (w - 2.0 * SIDE).max(40.0), note_h);
        let lines = self.cv.setter.wrap_typed(&field.text, self.typed(), area.w);
        self.draw_typing(FieldId::Note, area, leading, false, lines, "Write here");
        let t = BODY;
        let right = w - SIDE - self.text_width("Done", t);
        self.button((right, top + 10.0, 44.0), "Done", t, palette.ink, Action::FinishNote);
    }
}
