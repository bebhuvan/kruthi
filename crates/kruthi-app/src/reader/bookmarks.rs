//! Bookmarks: pages to come back to, without marking any of their words.

use kruthi_core::KruthiError;

use super::marks::in_one_line;
use super::{Leaf, Sheet};
use crate::app::{Action, App};
use crate::canvas::{is_kannada, Ink, Rect, Type};

/// How much of a page is kept with its bookmark, to name it and to find it again in another
/// edition.
const KEPT: u32 = 120;
/// Size of the ribbon.
const RIBBON: (f32, f32) = (13.0, 22.0);

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Bookmark {
    id: String,
    chapter: u32,
    start: u32,
    /// The first words of the page.
    words: String,
}

impl App {
    /// Find the bookmarks of the open book.
    pub(super) fn load_bookmarks(&mut self) {
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return };
        let read = || -> Result<Vec<Bookmark>, KruthiError> {
            let mut words: std::collections::HashMap<String, String> =
                self.engine.list_bookmarks(&id)?.into_iter().map(|b| (b.id, b.anchor.exact)).collect();
            let mut found: Vec<Bookmark> = self
                .engine
                .resolve_bookmarks(&id)?
                .into_iter()
                .filter_map(|b| {
                    let words = in_one_line(&words.remove(&b.highlight_id)?);
                    Some(Bookmark { chapter: b.chapter_index, start: b.start_char?, words, id: b.highlight_id })
                })
                .collect();
            found.sort_by_key(|b| (b.chapter, b.start));
            Ok(found)
        };
        match read() {
            Ok(found) => {
                if let Some(reader) = &mut self.reader {
                    reader.bookmarks = found;
                }
            }
            Err(err) => self.notice = Some(format!("Your bookmarks could not be read ({err}).")),
        }
    }

    /// Bookmarks on the pages that are shown.
    pub(super) fn bookmarks_here(&mut self, sheet: &Sheet) -> Vec<String> {
        let Some(at) = self.reader.as_ref().map(|r| r.at) else { return Vec::new() };
        let mut here = vec![at];
        if sheet.is_double {
            here.extend(self.after(at, sheet));
        }
        here.into_iter().flat_map(|leaf| self.bookmarks_on(leaf, sheet)).collect()
    }

    fn bookmarks_on(&mut self, leaf: Leaf, sheet: &Sheet) -> Vec<String> {
        let (Leaf::Page { chapter, page }, Some(reader)) = (leaf, &self.reader) else { return Vec::new() };
        if reader.bookmarks.is_empty() {
            return Vec::new();
        }
        let Ok(page) = self.engine.get_page(&reader.book_id, chapter, page, sheet.viewport) else {
            return Vec::new();
        };
        let here = page.char_offset_start..page.char_offset_end;
        let is_here = |b: &&Bookmark| b.chapter == chapter && here.contains(&b.start);
        reader.bookmarks.iter().filter(is_here).map(|b| b.id.clone()).collect()
    }

    /// Put a bookmark on the page, or take away the one that is there.
    pub(crate) fn toggle_bookmark(&mut self) {
        let sheet = self.sheet();
        let known = self.bookmarks_here(&sheet);
        let kept = if known.is_empty() {
            self.add_bookmark(&sheet)
        } else {
            known.iter().try_for_each(|id| self.engine.delete_highlight(id).map(|_| ()))
        };
        if let Err(err) = kept {
            self.notice = Some(format!("The bookmark could not be saved ({err})."));
        }
        self.load_bookmarks();
    }

    fn add_bookmark(&mut self, sheet: &Sheet) -> Result<(), KruthiError> {
        let Some(at) = self.reader.as_ref().map(|r| r.at) else { return Ok(()) };
        // The cover has no words to put it on, so the page beside it gets the bookmark.
        let leaf = match at {
            Leaf::Cover if sheet.is_double => self.after(at, sheet),
            at => Some(at),
        };
        let (Some(Leaf::Page { chapter, page }), Some(reader)) = (leaf, &self.reader) else { return Ok(()) };
        let id = reader.book_id.clone();
        let start = self.engine.get_page(&id, chapter, page, sheet.viewport)?.char_offset_start;
        let text: Vec<char> = self.engine.chapter_text(&id, chapter)?.chars().collect();
        let mut end = (start + KEPT).min(text.len() as u32);
        // Up to the end of a word, if there is one.
        while end > start + 1 && (end as usize) < text.len() && !text[end as usize].is_whitespace() {
            end -= 1;
        }
        if end <= start {
            self.notice = Some("There are no words here to put a bookmark on.".into());
            return Ok(());
        }
        self.engine.create_bookmark(&id, chapter, start, end).map(|_| ())
    }

    pub(crate) fn go_to_bookmark(&mut self, nth: usize) {
        let Some(reader) = &mut self.reader else { return };
        let Some(place) = reader.bookmarks.get(nth).map(|b| (b.chapter, b.start)) else { return };
        reader.panel = None;
        self.go_to(place.0, place.1, true);
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    /// A ribbon whose top is in the middle of `x`, filled or as a line.
    pub(super) fn draw_ribbon(&mut self, (x, top): (f32, f32), ink: Ink, is_filled: bool) {
        let (w, h) = (RIBBON.0 * 0.5, RIBBON.1);
        let shape = [(-w, 0.0), (w, 0.0), (w, h), (0.0, h - 6.0), (-w, h), (-w, 0.0)];
        if is_filled {
            self.cv.shape((x, top), &shape, ink);
        } else {
            self.cv.sign((x, top), &shape, ink);
        }
    }

    /// The ribbon at the outer corner of the pages on a computer.
    pub(super) fn draw_page_ribbon(&mut self, sheet: &Sheet) {
        if !sheet.is_double && self.reader.as_ref().is_none_or(|r| r.at == Leaf::Cover) {
            return;
        }
        let palette = self.palette();
        let is_on = !self.bookmarks_here(sheet).is_empty();
        let x = sheet.x[usize::from(sheet.is_double)] + sheet.width - RIBBON.0 * 0.5;
        let area = Rect::new(x - 20.0, 56.0, 40.0, 34.0);
        let ink = match (is_on, self.is_under_mouse(&area)) {
            (true, _) => palette.red,
            (_, true) => palette.quiet,
            _ => palette.line,
        };
        self.draw_ribbon((x, 60.0), ink, is_on);
        self.zone(area, Action::ToggleBookmark);
    }

    /// The ribbon that stays on a page of a phone when the buttons are away.
    pub(super) fn draw_phone_ribbon(&mut self, leaf: Leaf, shift: f32, sheet: &Sheet) {
        if !self.phone.has_buttons && !self.bookmarks_on(leaf, sheet).is_empty() {
            let x = self.cv.width - 26.0 - RIBBON.0 * 0.5 + shift;
            let red = self.palette().red;
            self.draw_ribbon((x, self.phone.insets.top + 16.0), red, true);
        }
    }

    /// The ribbon among the buttons of a phone.
    pub(super) fn draw_ribbon_sign(&mut self, (x, y): (f32, f32)) {
        let sheet = self.sheet();
        let palette = self.palette();
        let is_on = !self.bookmarks_here(&sheet).is_empty();
        let ink = if is_on { palette.red } else { palette.ink };
        self.draw_ribbon((x, y - RIBBON.1 * 0.5 + 1.0), ink, is_on);
    }

    /// Height of [`Self::draw_bookmarks`].
    pub(super) fn bookmarks_height(&self, row: f32) -> f32 {
        let count = self.reader.as_ref().map_or(0, |r| r.bookmarks.len());
        if count == 0 { 0.0 } else { count as f32 * row + 2.0 * row + 16.0 }
    }

    /// Bookmarks above the table of contents, in rows. Returns where they end.
    pub(super) fn draw_bookmarks(&mut self, left: f32, right: f32, mut y: f32, row: f32, number: Type) -> f32 {
        let bookmarks = self.reader.as_ref().map(|r| r.bookmarks.clone()).unwrap_or_default();
        let Some(index) = self.current_index().filter(|_| !bookmarks.is_empty()) else { return y };
        let palette = self.palette();
        let pages = self.pages_of(index, bookmarks.iter().map(|b| (b.chapter, b.start)).collect());
        self.cv.text_in(left, y, row, "Bookmarks", number, palette.quiet);
        y += row;
        for (i, bookmark) in bookmarks.iter().enumerate() {
            let r = Rect::new(left, y, right - left, row);
            y += row;
            if !self.cv.shows(&r) {
                continue;
            }
            let page = pages.as_ref().and_then(|p| p.places.get(i).copied().flatten());
            let page = page.map(|p| p.to_string()).unwrap_or_default();
            let width = self.text_width(&page, number);
            let t = Type::page(if is_kannada(&bookmark.words) { 17.0 } else { 19.0 });
            let words = self.cv.setter.shorten(&format!("{} …", bookmark.words), t, r.w - width - 24.0);
            let baseline = r.y + self.cv.setter.baseline(t, row);
            self.cv.text(left, baseline, &words, t, palette.ink);
            self.cv.text(right - width, baseline, &page, number, palette.quiet);
            self.zone(r, Action::GoToBookmark(i));
        }
        y += 16.0;
        self.cv.text_in(left, y, row, "Contents", number, palette.quiet);
        y + row
    }
}
