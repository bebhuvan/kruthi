//! Marking a passage, writing beside it, and the notes in the margin.
//!
//! A passage is chosen by dragging over it, or by pressing one that is marked already. What
//! can be done with it then stands in the margin beside its first line, or along the foot of
//! a window that has no room there.

mod meaning;
mod phone;

use kruthi_core::{CoreLocator, DisplayItemDto, KruthiError};

#[cfg(test)]
pub(crate) use self::meaning::Answer;
use self::meaning::Lookup;
use super::{Leaf, Panel, Sheet, BODY, TOP};
use crate::app::{Action, App, Field, FieldId, Request, Screen, EDGE};
use crate::canvas::{is_kannada, Ink, Rect, Type};
use crate::settings::{Colour, Paper};
use std::time::{Duration, Instant};

const NOTE: Type = Type::page(18.0);
/// How far the mouse moves before it marks a passage rather than pressing something.
const DRAG: f32 = 4.0;
/// Two presses within this time choose a word.
const TWICE: Duration = Duration::from_millis(450);
/// Between the text of a page and the notes beside it.
const BESIDE: f32 = 20.0;
/// The narrowest margin that notes are written in.
const NARROWEST: f32 = 130.0;

/// A marked passage of the open book.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Mark {
    pub id: String,
    pub chapter: u32,
    pub start: u32,
    pub end: u32,
    pub colour: Colour,
    pub note: String,
}

/// A passage that something can be done with.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Passage {
    pub chapter: u32,
    pub start: u32,
    pub end: u32,
    /// The mark that it is, if it has been kept.
    pub mark: Option<String>,
}

/// The mouse button is down on the text of a page.
#[derive(Debug, Clone)]
pub(super) struct Drag {
    chapter: u32,
    from: u32,
    at: (f32, f32),
    /// It marks a passage.
    is_marking: bool,
    /// The chapter, once it is needed.
    text: Vec<char>,
}

/// Everything about marks in the open book.
#[derive(Default)]
pub(crate) struct Marks {
    /// In reading order.
    pub all: Vec<Mark>,
    pub passage: Option<Passage>,
    /// The mark whose note is being written.
    pub writing: Option<String>,
    /// The mark that was just removed.
    pub removed: Option<Mark>,
    /// What the words of the passage mean.
    pub lookup: Option<Lookup>,
    drag: Option<Drag>,
    last_press: Option<(Instant, (f32, f32))>,
    is_copied: bool,
}

impl Marks {
    fn get(&self, id: &str) -> Option<&Mark> {
        self.all.iter().find(|m| m.id == id)
    }

    /// The passage is still being chosen.
    fn is_choosing(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.is_marking)
    }

    pub(crate) fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Put away what is open beside the text.
    pub fn close(&mut self) {
        self.passage = None;
        self.removed = None;
        self.lookup = None;
        self.is_copied = false;
    }

    fn sort(&mut self) {
        self.all.sort_by_key(|m| (m.chapter, m.start, m.end));
    }
}

/// `from` to before `to`, widened to whole words, or `None` if there are only spaces.
fn whole_words(text: &[char], from: u32, to: u32) -> Option<(u32, u32)> {
    let is_double_hyphen = |i: usize| {
        text[i] == '-'
            && ((i > 0 && text[i - 1] == '-') || (i + 1 < text.len() && text[i + 1] == '-'))
    };
    let is_between = |i: usize| {
        let c = text[i];
        c.is_whitespace() || matches!(c, '—' | '–' | '―' | '/') || is_double_hyphen(i)
    };
    let mut end = (to as usize).min(text.len());
    let mut start = (from as usize).min(end);
    while start < end && is_between(start) {
        start += 1;
    }
    while end > start && is_between(end - 1) {
        end -= 1;
    }
    if start == end {
        return None;
    }
    let click_end = end;
    while start > 0 && !is_between(start - 1) {
        start -= 1;
    }
    while end < text.len() && !is_between(end) {
        end += 1;
    }
    // Leave out a trailing footnote number attached to a word or its punctuation (`circulation.¹`,
    // `circulation.1`, `ಪುಸ್ತಕ¹`), unless the person clicked directly on that number.
    let is_super = |c: char| matches!(c, '⁰' | '¹' | '²' | '³' | '⁴'..='⁹');
    let is_digit = |c: char| c.is_ascii_digit() || ('\u{CE6}'..='\u{CEF}').contains(&c);
    let mut trimmed = end;
    while trimmed > start + 1 && is_super(text[trimmed - 1]) {
        trimmed -= 1;
    }
    if trimmed == end {
        let mut d = end;
        while d > start + 2 && is_digit(text[d - 1]) {
            d -= 1;
        }
        let is_kannada_letter = |c: char| ('\u{C80}'..='\u{CFF}').contains(&c) && !is_digit(c);
        if d < end
            && (matches!(text[d - 1], '.' | ',' | ';' | ':' | '!' | '?' | '”' | '’' | '"')
                || is_kannada_letter(text[d - 1]))
        {
            trimmed = d;
        }
    }
    if trimmed < end && click_end <= trimmed {
        end = trimmed;
    }
    Some((start as u32, end as u32))
}

/// Text from a book in one line, without what is only there for dividing words.
pub(crate) fn in_one_line(text: &str) -> String {
    let text = text.replace(['\u{AD}', '\u{FFFC}'], "");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The words of a note by the mark it stands on.
pub(crate) fn notes_by_mark(
    engine: &kruthi_core::KruthiEngine,
    book_id: &str,
) -> Result<std::collections::HashMap<String, String>, KruthiError> {
    let notes = engine.list_notes(book_id)?;
    Ok(notes.into_iter().filter_map(|n| Some((n.highlight_id?, n.body))).collect())
}

/// Where notes stand beside a page.
#[derive(Debug, Clone, Copy)]
struct Margin {
    left: f32,
    width: f32,
    /// Lines end at the text of the page.
    is_left: bool,
}

impl Margin {
    fn x(&self, width: f32) -> f32 {
        if self.is_left { self.left + self.width - width } else { self.left }
    }
}

/// Part of a margin that is taken: which side, from where, to where.
type Taken = (usize, f32, f32);

fn note_leading(text: &str) -> f32 {
    if is_kannada(text) { 27.0 } else { 22.0 }
}

impl App {
    /// Find the marks of the book that was just opened.
    pub(super) fn load_marks(&mut self) {
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return };
        let read = || -> Result<Vec<Mark>, KruthiError> {
            let colours: std::collections::HashMap<String, String> =
                self.engine.list_highlights(&id)?.into_iter().map(|h| (h.id, h.color)).collect();
            if colours.is_empty() {
                return Ok(Vec::new());
            }
            let mut notes = notes_by_mark(&self.engine, &id)?;
            // Those whose words are no longer in the book stay on the page of all notes.
            let found = self.engine.resolve_highlights(&id)?.into_iter();
            Ok(found
                .filter_map(|f| {
                    Some(Mark {
                        chapter: f.chapter_index,
                        start: f.start_char?,
                        end: f.end_char?,
                        colour: Colour::named(colours.get(&f.highlight_id)?),
                        note: notes.remove(&f.highlight_id).unwrap_or_default(),
                        id: f.highlight_id,
                    })
                })
                .collect())
        };
        let marks = read();
        match marks {
            Ok(all) => {
                if let Some(reader) = &mut self.reader {
                    reader.marks.all = all;
                    reader.marks.sort();
                }
            }
            Err(err) => self.notice = Some(format!("Your notes could not be read ({err}).")),
        }
    }

    fn marks(&mut self) -> Option<&mut Marks> {
        self.reader.as_mut().map(|r| &mut r.marks)
    }

    // ── Choosing a passage ───────────────────────────────────────────────────

    /// The character nearest to a point, on the page under it.
    fn nearest(&mut self, x: f32, y: f32) -> Option<(u32, u32)> {
        let sheet = self.sheet();
        let (leaf, side) = self.leaf_at(x, &sheet)?;
        let Leaf::Page { chapter, page } = leaf else { return None };
        let id = self.reader.as_ref()?.book_id.clone();
        let (x, y) = (x - sheet.x[side], y - sheet.top);
        let offset = self.engine.nearest_char(&id, chapter, page, sheet.viewport, x, y).ok()??;
        Some((chapter, offset))
    }

    /// The button went down on a page. The second time it chooses the word there.
    pub(crate) fn start_drag(&mut self, x: f32, y: f32) {
        let now = Instant::now();
        let Some(marks) = self.marks() else { return };
        let last = marks.last_press.replace((now, (x, y)));
        let is_twice = last.is_some_and(|(at, (px, py))| {
            now.duration_since(at) < TWICE && (px - x).abs().max((py - y).abs()) < DRAG
        });
        if is_twice {
            self.choose_word(x, y);
        } else {
            self.take_hold(x, y);
        }
    }

    fn take_hold(&mut self, x: f32, y: f32) -> Option<(u32, u32)> {
        let base_top = if self.is_phone() { self.page_top() } else { TOP + self.phone.insets.top };
        let sheet = self.sheet();
        if y < (base_top - 4.0).max(sheet.top - BESIDE)
            || y > sheet.top + sheet.viewport.height + BESIDE
        {
            return None;
        }
        let is_beside = |left: f32| x < left - BESIDE || x > left + sheet.width + BESIDE;
        if sheet.x.iter().all(|&left| is_beside(left)) {
            return None;
        }
        let (chapter, from) = self.nearest(x, y)?;
        let drag = Drag { chapter, from, at: (x, y), is_marking: false, text: Vec::new() };
        self.marks()?.drag = Some(drag);
        Some((chapter, from))
    }

    /// Choose the word at a point. Returns whether there is one, which more can be added to
    /// with [`Self::drag_to`] until [`Self::end_drag`].
    pub(crate) fn choose_word(&mut self, x: f32, y: f32) -> bool {
        if let Some((chapter, from)) = self.take_hold(x, y) {
            self.mark_to(chapter, from);
        }
        self.reader.as_ref().is_some_and(|r| r.marks.passage.is_some())
    }

    /// The mouse moved with the button down.
    pub(crate) fn drag_to(&mut self, x: f32, y: f32) {
        let Some(drag) = self.reader.as_ref().and_then(|r| r.marks.drag.as_ref()) else { return };
        let moved = (drag.at.0 - x).abs().max((drag.at.1 - y).abs());
        if !drag.is_marking && moved < DRAG {
            return;
        }
        // A passage stays inside its chapter.
        let chapter = drag.chapter;
        if let Some((_, to)) = self.nearest(x, y).filter(|(c, _)| *c == chapter) {
            self.mark_to(chapter, to);
        }
    }

    fn mark_to(&mut self, chapter: u32, to: u32) {
        let Some(reader) = &mut self.reader else { return };
        let Some(drag) = &mut reader.marks.drag else { return };
        if !drag.is_marking {
            let text = self.engine.chapter_text(&reader.book_id, chapter).unwrap_or_default();
            drag.text = text.chars().collect();
            drag.is_marking = true;
        }
        let words = whole_words(&drag.text, drag.from.min(to), drag.from.max(to) + 1);
        reader.note = None;
        reader.marks.close();
        reader.marks.passage =
            words.map(|(start, end)| Passage { chapter, start, end, mark: None });
    }

    /// The button came up. Returns whether that ended the choice of a passage.
    pub(crate) fn end_drag(&mut self) -> bool {
        let Some(marks) = self.marks() else { return false };
        let is_marking = marks.is_choosing();
        marks.drag = None;
        if let Some(passage) = marks.passage.as_mut().filter(|_| is_marking) {
            // The same words again are the mark that is already there.
            let is_same = |m: &&Mark| {
                (m.chapter, m.start, m.end) == (passage.chapter, passage.start, passage.end)
            };
            passage.mark = marks.all.iter().find(is_same).map(|m| m.id.clone());
        }
        is_marking
    }

    /// The mark under a point.
    pub(super) fn mark_at(&mut self, x: f32, y: f32) -> Option<String> {
        if self.settings.hides_notes || self.reader.as_ref()?.marks.all.is_empty() {
            return None;
        }
        let base_top = if self.is_phone() { self.page_top() } else { TOP + self.phone.insets.top };
        if y < base_top - 4.0 {
            return None;
        }
        let sheet = self.sheet();
        let (Leaf::Page { chapter, page }, side) = self.leaf_at(x, &sheet)? else { return None };
        let (x, y) = (x - sheet.x[side], y - sheet.top);
        let reader = self.reader.as_ref()?;
        // Anywhere on its colour, also between two words.
        let mut marks = reader.marks.all.iter().rev().filter(|m| m.chapter == chapter);
        let engine = &mut self.engine;
        let found = marks.find(|m| {
            let rects = engine
                .passage_rects(&reader.book_id, chapter, page, sheet.viewport, m.start, m.end)
                .unwrap_or_default();
            rects.iter().any(|r| Rect::new(r.x, r.y, r.width, r.height).has(x, y))
        });
        found.map(|m| m.id.clone())
    }

    /// Offer what can be done with a mark.
    pub(crate) fn open_mark(&mut self, id: &str) {
        let Some(marks) = self.marks() else { return };
        let passage = marks.get(id).map(|m| Passage {
            chapter: m.chapter,
            start: m.start,
            end: m.end,
            mark: Some(m.id.clone()),
        });
        marks.close();
        marks.passage = passage;
    }

    // ── What can be done with it ─────────────────────────────────────────────

    fn not_kept(&mut self, err: &KruthiError) {
        self.notice = Some(format!("That could not be saved ({err})."));
    }

    /// Mark the passage in a colour, or change the colour of its mark. Returns the mark.
    pub(crate) fn mark_passage(&mut self, colour: Colour) -> Option<String> {
        let reader = self.reader.as_ref()?;
        let (book_id, passage) = (reader.book_id.clone(), reader.marks.passage.clone()?);
        self.change_settings(|s| {
            s.colour = colour;
            // A new mark would seem to be lost if marks stayed hidden.
            s.hides_notes = false;
        });
        let kept = match &passage.mark {
            Some(id) => self.engine.recolor_highlight(id, colour.name()).map(|()| id.clone()),
            None => {
                let Passage { chapter, start, end, .. } = passage;
                self.engine
                    .create_highlight_from_range(&book_id, chapter, start, end, colour.name())
                    .map(|h| h.id)
            }
        };
        let id = match kept {
            Ok(id) => id,
            Err(err) => {
                self.not_kept(&err);
                return None;
            }
        };
        let marks = self.marks()?;
        if let Some(mark) = marks.all.iter_mut().find(|m| m.id == id) {
            mark.colour = colour;
        } else {
            let Passage { chapter, start, end, .. } = passage;
            let note = String::new();
            marks.all.push(Mark { id: id.clone(), chapter, start, end, colour, note });
            marks.sort();
        }
        marks.close();
        Some(id)
    }

    /// Write beside the passage, which is marked for it if it was not.
    pub(crate) fn write_on_passage(&mut self) {
        let passage = self.reader.as_ref().and_then(|r| r.marks.passage.clone());
        let id = match passage {
            Some(Passage { mark: Some(id), .. }) => Some(id),
            Some(_) => self.mark_passage(self.settings.colour),
            None => None,
        };
        if let Some(id) = id {
            self.write_note(&id);
        }
    }

    pub(crate) fn write_note(&mut self, id: &str) {
        self.leave_field();
        if self.is_writing() {
            return; // The last one could not be saved.
        }
        let Some(marks) = self.marks() else { return };
        let Some(note) = marks.get(id).map(|m| m.note.clone()) else { return };
        marks.close();
        marks.writing = Some(id.to_string());
        self.fields.insert(FieldId::Note, Field::new(&note));
        self.field = Some(FieldId::Note);
    }

    /// Save the note that was being written.
    pub(crate) fn keep_note(&mut self) {
        let text = in_one_line(self.field_text(FieldId::Note));
        let Some(id) = self.marks().and_then(|m| m.writing.take()) else { return };
        let known = self.marks().and_then(|m| m.get(&id).map(|m| m.note.clone()));
        if known.as_ref() == Some(&text) {
            return;
        }
        let text = match self.engine.change_highlight_note(&id, &known.unwrap_or_default(), &text) {
            Ok(text) => text,
            Err(err) => {
                // Nothing that was typed is lost: it stays open, to be saved again.
                if let Some(marks) = self.marks() {
                    marks.writing = Some(id);
                }
                self.field = Some(FieldId::Note);
                return self.not_kept(&err);
            }
        };
        let marks = self.marks().map(|m| m.all.iter_mut()).into_iter().flatten();
        marks.filter(|m| m.id == id).for_each(|m| m.note.clone_from(&text));
    }

    /// The words from one character of a chapter to before another.
    fn words_of(&mut self, (chapter, start, end): (u32, u32, u32)) -> String {
        let Some(reader) = &self.reader else { return String::new() };
        let text = self.engine.chapter_text(&reader.book_id, chapter).unwrap_or_default();
        let words = text.chars().skip(start as usize).take(end.saturating_sub(start) as usize);
        in_one_line(&words.collect::<String>())
    }

    /// The passage with the names of its author and book, and the page.
    pub(crate) fn copy_passage(&mut self) {
        let Some(reader) = &self.reader else { return };
        let Some(passage) = reader.marks.passage.clone() else { return };
        let id = reader.book_id.clone();
        let mut copy = format!("“{}”", self.words_of((passage.chapter, passage.start, passage.end)));
        let sheet = self.sheet();
        let locator = CoreLocator::new(passage.chapter, passage.start);
        let page = self.engine.resolve_locator(&id, locator, sheet.viewport).ok();
        let before = self
            .book_pages(&sheet)
            .map(|pages| pages.iter().take(passage.chapter as usize).sum::<u32>());
        if let Some(book) = self.lib.get(&id) {
            let names = [book.author.clone(), book.title.clone()];
            let page = page.zip(before).map(|(p, before)| format!("page {}", before + p.page_index + 1));
            let from: Vec<String> =
                names.into_iter().chain(page).filter(|part| !part.is_empty()).collect();
            copy = format!("{copy}\n{}", from.join(", "));
        }
        self.requests.push(Request::Copy(copy));
        if let Some(marks) = self.marks() {
            marks.is_copied = true;
        }
    }

    pub(crate) fn remove_mark(&mut self) {
        let Some(marks) = self.marks() else { return };
        let Some(id) = marks.passage.as_ref().and_then(|p| p.mark.clone()) else { return };
        if let Err(err) = self.engine.delete_highlight(&id) {
            return self.not_kept(&err);
        }
        let Some(marks) = self.marks() else { return };
        marks.close();
        if let Some(at) = marks.all.iter().position(|m| m.id == id) {
            marks.removed = Some(marks.all.remove(at));
        }
    }

    /// Bring back the mark that was just removed, with its note.
    pub(crate) fn restore_mark(&mut self) {
        let Some(reader) = &mut self.reader else { return };
        let Some(mut mark) = reader.marks.removed.take() else { return };
        let (id, colour) = (reader.book_id.clone(), mark.colour.name());
        let made = self
            .engine
            .create_highlight_from_range(&id, mark.chapter, mark.start, mark.end, colour)
            .and_then(|made| {
                if !mark.note.is_empty() {
                    self.engine.update_highlight_note(&made.id, &mark.note)?;
                }
                Ok(made.id)
            });
        match made {
            Ok(id) => {
                mark.id = id;
                if let Some(marks) = self.marks() {
                    marks.all.push(mark);
                    marks.sort();
                }
            }
            Err(err) => self.not_kept(&err),
        }
    }

    pub(crate) fn toggle_notes(&mut self) {
        self.leave_field();
        if let Some(marks) = self.marks() {
            marks.close();
        }
        self.change_settings(|s| s.hides_notes = !s.hides_notes);
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    /// How far to move a page up so `passage` stays clear of a bottom sheet at `covered_top`,
    /// snapped to a whole line at `base_top`.
    pub(super) fn raise_for_passage(
        &mut self,
        leaf: Leaf,
        (on, start, end): (u32, u32, u32),
        base_top: f32,
        covered_top: f32,
        base_sheet: &Sheet,
    ) -> f32 {
        let Leaf::Page { chapter, page } = leaf else { return 0.0 };
        if chapter != on {
            return 0.0;
        }
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return 0.0 };
        self.engine.set_reader_style(base_sheet.style.clone());
        let rects = self
            .engine
            .passage_rects(&id, chapter, page, base_sheet.viewport, start, end)
            .unwrap_or_default();
        let (Some(first), Some(last)) = (rects.first(), rects.last()) else { return 0.0 };
        let items = self
            .engine
            .get_page(&id, chapter, page, base_sheet.viewport)
            .map(|c| c.items)
            .unwrap_or_default();
        let mut last_end = last.y + last.height;
        let mut runs: Vec<(f32, f32)> = Vec::new();
        for item in &items {
            if let DisplayItemDto::TextRun { y, height, baseline, font_size_px, .. } = item {
                let run_end = (y + height).max(baseline + font_size_px * 0.65);
                if *y < last.y + last.height && *y + *height > last.y {
                    last_end = last_end.max(run_end);
                }
                runs.push((*y, y + height));
            }
        }
        let needed = base_top + last_end - (covered_top - 12.0);
        if needed <= 0.0 {
            return 0.0;
        }
        runs.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut lines: Vec<(f32, f32)> = Vec::new();
        for (top, bottom) in runs {
            if let Some(prev) = lines.last_mut().filter(|p| top < p.1 - 2.0) {
                prev.0 = prev.0.min(top);
                prev.1 = prev.1.max(bottom);
            } else {
                lines.push((top, bottom));
            }
        }
        let first_line_top = lines
            .iter()
            .rev()
            .find(|&&(top, _)| top <= first.y + 2.0)
            .map_or(first.y, |&(top, _)| top)
            .max(0.0);
        if needed >= first_line_top {
            return first_line_top;
        }
        lines
            .iter()
            .map(|&(top, _)| top)
            .find(|&top| top >= needed && top <= first_line_top)
            .unwrap_or(first_line_top)
    }

    /// Raise a narrow desktop page when the bottom mark bar would cover the chosen passage.
    pub(super) fn raise_desktop_page(&mut self) -> Option<f32> {
        self.phone.raised = 0.0;
        if self.is_phone() {
            return None;
        }
        let base_sheet = self.sheet();
        if Self::margin(&base_sheet, 0).is_some() {
            return None;
        }
        let reader = self.reader.as_ref()?;
        if matches!(reader.panel, Some(Panel::Contents | Panel::Find)) || reader.marks.is_choosing() {
            return None;
        }
        let at = reader.at;
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let (covered_top, passage) = if let Some(mark) =
            reader.marks.writing.as_ref().and_then(|id| reader.marks.get(id)).cloned()
        {
            let field = self.composed_field(FieldId::Note);
            let leading = note_leading(&field.text);
            let width = (base_sheet.x[usize::from(base_sheet.is_double)] + base_sheet.width
                - base_sheet.x[0])
                .max(base_sheet.width);
            let lines = self.cv.setter.wrap_typed(&field.text, NOTE, width);
            let height = lines.len().clamp(2, 6) as f32 * leading + 40.0;
            let top = (self.cv.height - below - height).max(self.phone.insets.top);
            (top, (mark.chapter, mark.start, mark.end))
        } else {
            let passage = reader.marks.passage.clone()?;
            let note = passage
                .mark
                .as_ref()
                .and_then(|id| reader.marks.get(id))
                .map(|m| m.note.clone())
                .unwrap_or_default();
            let right = base_sheet.x[usize::from(base_sheet.is_double)] + base_sheet.width;
            let bar_w = (right - base_sheet.x[0]).max(200.0);
            let count = if note.trim().is_empty() {
                0
            } else {
                self.cv.setter.wrap_typed(&note, NOTE, bar_w).len().min(6)
            };
            let height = count as f32 * note_leading(&note) + 72.0;
            let top = (self.cv.height - below - height).max(self.phone.insets.top);
            (top, (passage.chapter, passage.start, passage.end))
        };
        let base_top = TOP + self.phone.insets.top;
        let mut raised = self.raise_for_passage(at, passage, base_top, covered_top, &base_sheet);
        if raised == 0.0 && base_sheet.is_double {
            if let Some(right) = self.after(at, &base_sheet) {
                raised = self.raise_for_passage(right, passage, base_top, covered_top, &base_sheet);
            }
        }
        self.phone.raised = raised;
        (raised > 0.0).then_some(covered_top)
    }

    fn margin(sheet: &Sheet, side: usize) -> Option<Margin> {
        let room = sheet.x[0] - BESIDE - 24.0;
        if room < NARROWEST {
            return None;
        }
        let width = room.min(230.0);
        let left = if side == 1 {
            sheet.x[1] + sheet.width + BESIDE
        } else {
            sheet.x[0] - BESIDE - width
        };
        Some(Margin { left, width, is_left: side == 0 })
    }

    /// Behind words that are chosen, but not marked.
    pub(super) fn chosen_ink(&self) -> Ink {
        Ink::new(if self.paper() == Paper::Night { 0x3a4152 } else { 0xc5cfe6 })
    }

    /// Colour behind the marked words of a page.
    pub(super) fn draw_marks(&mut self, (chapter, page): (u32, u32), side: usize, sheet: &Sheet) {
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let is_night = self.paper() == Paper::Night;
        // A phone has a star in the margin instead.
        let has_margin = self.is_phone() || Self::margin(sheet, side).is_some();
        let is_shown = !self.settings.hides_notes;
        let mut areas: Vec<(u32, u32, Ink, bool)> = reader
            .marks
            .all
            .iter()
            .filter(|m| is_shown && m.chapter == chapter)
            .map(|m| (m.start, m.end, m.colour.ink(is_night), !has_margin && !m.note.is_empty()))
            .collect();
        if let Some(passage) = &reader.marks.passage {
            if passage.mark.is_none() && passage.chapter == chapter {
                areas.push((passage.start, passage.end, self.chosen_ink(), false));
            }
        }
        let red = self.palette().red;
        for (start, end, ink, is_underlined) in areas {
            let rects =
                self.engine.passage_rects(&id, chapter, page, sheet.viewport, start, end);
            for r in rects.unwrap_or_default() {
                let (x, y) = (sheet.x[side] + r.x, sheet.top + r.y);
                // With a hairline of the page between two lines.
                self.cv.fill(Rect::new(x, y + 1.0, r.width, r.height - 2.0), ink);
                if is_underlined {
                    // There is no room for the note, so this shows that there is one.
                    self.cv.rule(x, y + r.height - 1.0, r.width, red);
                }
            }
        }
    }

    /// The middle of the first line of a passage, and the side it is on, if it is shown.
    fn line_of(
        &mut self,
        shown: &[(Leaf, usize)],
        (on, start, end): (u32, u32, u32),
        sheet: &Sheet,
    ) -> Option<(usize, f32)> {
        let id = self.reader.as_ref()?.book_id.clone();
        shown.iter().find_map(|&(leaf, side)| {
            let Leaf::Page { chapter, page } = leaf else { return None };
            if chapter != on {
                return None;
            }
            let rects = self.engine.passage_rects(&id, chapter, page, sheet.viewport, start, end);
            rects.ok()?.first().map(|r| (side, sheet.top + r.y + r.height * 0.5))
        })
    }

    /// Notes beside the pages, and what can be done with the open passage. `taken` is where
    /// a footnote is shown.
    pub(super) fn draw_beside(
        &mut self,
        shown: &[(Leaf, usize)],
        sheet: &Sheet,
        taken: Option<Taken>,
    ) {
        let Some(reader) = &self.reader else { return };
        let marks = &reader.marks;
        let writing = marks.writing.as_ref().and_then(|id| marks.get(id)).cloned();
        let passage = marks.passage.clone().filter(|_| !marks.is_choosing());
        let removed = marks.removed.clone();
        let has_lookup = marks.lookup.is_some();
        let mut open: Option<String> = None;
        let mut taken = taken;
        let mut looked_up = None;
        if let Some(mark) = writing {
            if let Some(at) = self.line_of(shown, (mark.chapter, mark.start, mark.end), sheet) {
                taken = self.draw_writing(at, sheet);
            }
            open = Some(mark.id);
        } else if let Some(p) = passage {
            if let Some(at) = self.line_of(shown, (p.chapter, p.start, p.end), sheet) {
                taken = self.draw_tools(&p, at, sheet);
                looked_up = has_lookup.then_some(at);
            }
            open = p.mark;
        } else if let Some(m) = removed {
            if let Some((side, y)) = self.line_of(shown, (m.chapter, m.start, m.end), sheet) {
                let ink = self.palette().ink;
                let width = self.text_width("Undo", BODY);
                let y = y - 17.0;
                if let Some(margin) = Self::margin(sheet, side) {
                    let place = (margin.x(width), y, 34.0);
                    self.link(place, "Undo", BODY, ink, Action::RestoreMark);
                    taken = Some((side, y, y + 34.0));
                } else {
                    let top = self.foot(60.0);
                    let place = (sheet.x[side], top + 8.0, 44.0);
                    self.link(place, "Undo", BODY, ink, Action::RestoreMark);
                }
            }
        }
        if !self.settings.hides_notes {
            for &(leaf, side) in shown {
                self.draw_notes(leaf, side, sheet, open.as_deref(), taken);
            }
        }
        if let Some(at) = looked_up {
            self.draw_lookup(at, sheet);
        }
        if let Some(notice) = self.notice.clone() {
            let top = self.foot(60.0);
            let red = self.palette().red;
            self.cv.text_in(sheet.x[0], top + 8.0, 44.0, &notice, BODY, red);
        }
    }

    /// The notes of one page, each beside its line or below the note before it.
    fn draw_notes(
        &mut self,
        leaf: Leaf,
        side: usize,
        sheet: &Sheet,
        open: Option<&str>,
        taken: Option<Taken>,
    ) {
        let (Leaf::Page { chapter, page }, Some(margin)) = (leaf, Self::margin(sheet, side)) else {
            return;
        };
        let Some(reader) = &self.reader else { return };
        let id = reader.book_id.clone();
        let has_note =
            |m: &&Mark| m.chapter == chapter && !m.note.is_empty() && Some(m.id.as_str()) != open;
        let marks: Vec<Mark> = reader.marks.all.iter().filter(has_note).cloned().collect();
        if marks.is_empty() {
            return;
        }
        let Ok(content) = self.engine.get_page(&id, chapter, page, sheet.viewport) else { return };
        let starts_here = content.char_offset_start..content.char_offset_end;
        let bottom = self.cv.height - 88.0;
        let mut notes = Vec::new();
        let mut next = sheet.top;
        for mark in marks.into_iter().filter(|m| starts_here.contains(&m.start)) {
            let place = (chapter, mark.start, mark.end);
            let Some((_, middle)) = self.line_of(&[(leaf, side)], place, sheet) else { continue };
            let leading = note_leading(&mark.note);
            let most = ((bottom - sheet.top) / leading).max(1.0) as usize;
            let mut lines = self.cv.setter.wrap_evenly(&mark.note, NOTE, margin.width);
            if lines.iter().any(|l| self.text_width(l, NOTE) > margin.width) {
                // A word that is too wide is divided.
                let ranges = self.cv.setter.wrap_typed(&mark.note, NOTE, margin.width);
                lines = ranges.into_iter().map(|r| mark.note[r].trim_end().to_string()).collect();
            }
            if lines.len() > most {
                lines.truncate(most);
                let last = format!("{} …", lines[most - 1]);
                lines[most - 1] = self.cv.setter.shorten(&last, NOTE, margin.width);
            }
            let y = next.max(middle - leading * 0.5 + 1.0);
            next = y + lines.len() as f32 * leading + 8.0;
            notes.push((mark.id, y, leading, lines));
        }
        // Those that would run out of the window move up, and push up the ones above.
        let mut limit = bottom;
        for (_, y, leading, lines) in notes.iter_mut().rev() {
            let height = lines.len() as f32 * *leading;
            *y = y.min(limit - height);
            limit = *y - 8.0;
        }
        let red = self.palette().red;
        for (id, y, leading, lines) in notes {
            let height = lines.len() as f32 * leading;
            let is_covered = |(on, from, to): Taken| on == side && y < to + 4.0 && y + height > from - 4.0;
            // Without room for all of them, the first ones are left out.
            if taken.is_some_and(is_covered) || y < sheet.top - 1.0 {
                continue;
            }
            for (i, line) in lines.iter().enumerate() {
                let x = margin.x(self.text_width(line, NOTE));
                self.cv.text_in(x, y + i as f32 * leading, leading, line, NOTE, red);
            }
            let area = Rect::new(margin.left, y, margin.width, height);
            self.zone(area, Action::WriteNote(id));
        }
    }

    /// A strip along the foot of the window, for what has no room beside the page.
    pub(super) fn foot(&mut self, height: f32) -> f32 {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let top = (h - below - height).max(self.phone.insets.top);
        let area = Rect::new(0.0, top, w, (h - top).max(0.0));
        self.cv.fill(area, palette.page);
        self.cv.rule(0.0, area.y, w, palette.line);
        self.zone(area, Action::Nothing);
        area.y
    }

    /// The colours, and the words below them.
    fn draw_tools(
        &mut self,
        passage: &Passage,
        (side, middle): (usize, f32),
        sheet: &Sheet,
    ) -> Option<Taken> {
        let ink = self.palette().ink;
        let can_look_up = self.can_look_up();
        let marks = &self.reader.as_ref()?.marks;
        let mark = passage.mark.as_ref().and_then(|id| marks.get(id)).cloned();
        let note = mark.as_ref().map(|m| m.note.clone()).unwrap_or_default();
        let copy = if marks.is_copied { "Copied" } else { "Copy" };
        let write = if note.is_empty() { "Note" } else { "Change note" };
        let mut words = vec![(write, Action::WriteOnPassage), (copy, Action::CopyPassage)];
        if can_look_up {
            words.insert(0, ("Meaning", Action::LookUp));
        }
        if mark.is_some() {
            words.push(("Remove", Action::RemoveMark));
        }
        let is_night = self.paper() == Paper::Night;
        let current = mark.map(|m| m.colour);
        let Some(margin) = Self::margin(sheet, side) else {
            let left = sheet.x[0];
            let right = sheet.x[usize::from(sheet.is_double)] + sheet.width;
            let bar_w = (right - left).max(200.0);
            let lines: Vec<String> = if note.trim().is_empty() {
                Vec::new()
            } else {
                self.cv
                    .setter
                    .wrap_typed(&note, NOTE, bar_w)
                    .into_iter()
                    .map(|r| note[r].trim_end().to_string())
                    .collect()
            };
            let leading = note_leading(&note);
            let above = lines.len().min(6) as f32 * leading;
            let top = self.foot(above + 72.0);
            let red = self.palette().red;
            for (i, line) in lines.iter().take(6).enumerate() {
                let y = top + 10.0 + i as f32 * leading;
                self.cv.text_in(left, y, leading, line, NOTE, red);
            }
            let y = top + above + 18.0;
            let swatches_w = Colour::ALL.len() as f32 * 38.0 + 20.0;
            let words_w: f32 = words.iter().map(|(t, _)| self.text_width(t, BODY) + 28.0).sum::<f32>() - 28.0;
            let needed = swatches_w + words_w.max(0.0);
            let mut x = left.min((self.cv.width - EDGE - needed).max(16.0));
            for colour in Colour::ALL {
                self.draw_colour(colour, (x, y, 34.0), is_night, Action::Mark(colour), current);
                x += 38.0;
            }
            x += 20.0;
            let gap = if x + words_w > self.cv.width - 16.0 && words.len() > 1 {
                let sum: f32 = words.iter().map(|(t, _)| self.text_width(t, BODY)).sum();
                ((self.cv.width - 16.0 - x - sum) / (words.len() - 1) as f32).clamp(12.0, 28.0)
            } else {
                28.0
            };
            for (text, action) in words {
                x += self.button((x, y - 5.0, 44.0), text, BODY, ink, action) + gap;
            }
            return None;
        };
        let height = 48.0 + 34.0 * words.len() as f32;
        let top = (middle - 11.0).min(self.cv.height - 60.0 - height).max(sheet.top);
        let size = ((margin.width - 12.0) / 4.0).min(34.0);
        let mut x = margin.x(size * 4.0 + 12.0);
        for colour in Colour::ALL {
            self.draw_colour(colour, (x, top, size), is_night, Action::Mark(colour), current);
            x += size + 4.0;
        }
        let mut y = top + 48.0;
        for (text, action) in words {
            let width = self.text_width(text, BODY);
            let x = margin.x(width);
            self.hover_button((x, y, 34.0), text, BODY, ink, action);
            y += 34.0;
        }
        Some((side, top, y))
    }

    /// Words that are underlined while the mouse is on them.
    pub(crate) fn hover_button(
        &mut self,
        (x, top, height): (f32, f32, f32),
        text: &str,
        t: Type,
        ink: Ink,
        action: Action,
    ) -> f32 {
        let width = self.text_width(text, t);
        if self.is_under_mouse(&Rect::new(x - 6.0, top, width + 12.0, height)) {
            self.link((x, top, height), text, t, ink, action)
        } else {
            self.button((x, top, height), text, t, ink, action)
        }
    }

    /// A square of a colour, with a line under the one that is chosen.
    pub(crate) fn draw_colour(
        &mut self,
        colour: Colour,
        (x, y, size): (f32, f32, f32),
        is_night: bool,
        action: Action,
        current: Option<Colour>,
    ) {
        self.cv.fill(Rect::new(x, y, size, size), colour.ink(is_night));
        if current == Some(colour) {
            let ink = self.palette().ink;
            self.cv.fill(Rect::new(x, y + size + 4.0, size, 2.0), ink);
        }
        self.zone(Rect::new(x - 2.0, y - 2.0, size + 4.0, size + 8.0), action);
    }

    /// The note while it is written.
    fn draw_writing(&mut self, (side, middle): (usize, f32), sheet: &Sheet) -> Option<Taken> {
        let field = self.composed_field(FieldId::Note);
        let margin = Self::margin(sheet, side);
        let leading = note_leading(&field.text);
        let width = margin.map_or_else(
            || (sheet.x[usize::from(sheet.is_double)] + sheet.width - sheet.x[0]).max(sheet.width),
            |m| m.width,
        );
        let lines = self.cv.setter.wrap_typed(&field.text, NOTE, width);
        let bottom = self.cv.height - 88.0 - self.phone.insets.keyboard;
        let (top, most) = match margin {
            Some(_) => {
                let most = ((bottom - sheet.top) / leading).max(1.0) as usize;
                let height = lines.len().min(most) as f32 * leading;
                ((middle - leading * 0.5 + 1.0).min(bottom - height).max(sheet.top), most)
            }
            None => {
                let height = lines.len().clamp(2, 6) as f32 * leading;
                (self.foot(height + 40.0) + 16.0, 6)
            }
        };
        let place = margin.unwrap_or(Margin { left: sheet.x[0], width, is_left: false });
        let area = Rect::new(place.left, top, width, lines.len().min(most) as f32 * leading);
        self.draw_typing(FieldId::Note, area, leading, place.is_left, lines, "Write here");
        margin.map(|_| (side, top, top + area.h + leading))
    }

    /// Open a book where a passage in it is marked, and come back to the notes afterwards.
    pub(crate) fn open_at_mark(&mut self, book_id: &str, mark_id: &str) {
        self.open_reader(book_id, false);
        if self.screen != Screen::Reading {
            return;
        }
        let Some(reader) = &mut self.reader else { return };
        reader.back_to = Some(Screen::Notes);
        // Looking something up does not move the place that the person has reached.
        reader.moved_at = None;
        let place = reader.marks.get(mark_id).map(|m| (m.chapter, m.start));
        self.settings.hides_notes = false;
        if let Some((chapter, start)) = place {
            let was = self.reader.as_ref().map(|r| (r.at, r.place));
            let sheet = self.sheet();
            self.show_place((chapter, start).into(), &sheet);
            // On a phone "Back to your page" explains what this does; on a computer "All notes"
            // already leads back without moving the saved place in the book.
            if self.is_phone() {
                if let (Some(reader), Some((at, was))) = (&mut self.reader, was) {
                    if at != Leaf::Cover && reader.place != was {
                        reader.history.push_back(was);
                    }
                }
            }
        } else {
            self.notice = Some("These words are no longer in the book.".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passages_are_made_of_whole_words() {
        let text: Vec<char> = "The sea is quiet—now. ಕಡಲು ಶಾಂತ.".chars().collect();
        let words = |from, to| {
            whole_words(&text, from, to)
                .map(|(a, b)| text[a as usize..b as usize].iter().collect::<String>())
        };
        assert_eq!(words(5, 9).as_deref(), Some("sea is"));
        assert_eq!(words(12, 13).as_deref(), Some("quiet"));
        assert_eq!(words(16, 18).as_deref(), Some("now."));
        assert_eq!(words(3, 4), None);
        assert_eq!(words(23, 24).as_deref(), Some("ಕಡಲು"));
        assert_eq!(words(0, 1000).map(|w| w.chars().count()), Some(text.len()));
        assert_eq!(words(1000, 1001), None);

        let tricky: Vec<char> = "circulation.¹ ago–never mind--how sea/sky ಪುಸ್ತಕ¹ ಪುಸ್ತಕ೧".chars().collect();
        let at = |needle: &str| {
            let byte = tricky.iter().collect::<String>().find(needle).unwrap();
            let idx = tricky.iter().collect::<String>()[..byte].chars().count() as u32;
            whole_words(&tricky, idx, idx + 1)
                .map(|(a, b)| tricky[a as usize..b as usize].iter().collect::<String>())
        };
        assert_eq!(at("circulation").as_deref(), Some("circulation."));
        assert_eq!(at("ago").as_deref(), Some("ago"));
        assert_eq!(at("never").as_deref(), Some("never"));
        assert_eq!(at("mind").as_deref(), Some("mind"));
        assert_eq!(at("how").as_deref(), Some("how"));
        assert_eq!(at("sea").as_deref(), Some("sea"));
        assert_eq!(at("sky").as_deref(), Some("sky"));
        assert_eq!(at("ಪುಸ್ತಕ¹").as_deref(), Some("ಪುಸ್ತಕ"));
        assert_eq!(at("ಪುಸ್ತಕ೧").as_deref(), Some("ಪುಸ್ತಕ"));
    }
}
