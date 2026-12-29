//! Reading on a phone: one page at a time, turned by a touch at its side or by pulling it.

use kruthi_core::{DisplayItemDto, Viewport};

use super::controls::Track;
use super::{entry_at, Leaf, Panel, Sheet};
use crate::app::{Action, App, FieldId, Screen, ScrollId};
use crate::canvas::{is_kannada, Ink, Rect, Type};
use crate::library::{numerals, place_words};
use crate::settings::Paper;

/// Space at both sides of everything but the words of the book.
const SIDE: f32 = 26.0;
const BODY: Type = Type::size(15.0);
const SMALL: Type = Type::size(12.5);
/// Height of the row of buttons above the page.
const BUTTONS: f32 = 48.0;
/// From one of its signs to the next.
const STEP: f32 = 44.0;
/// Height of the panel for type and paper.
const PANEL: f32 = 368.0;
/// How far the shadow of the panel reaches above it.
const SHADOW: f32 = 16.0;
/// How far down a finger pulls the panel to put it away.
const PULLED: f32 = 70.0;
/// Fingers are less exact than a mouse, and links and marks in books can be small.
pub(super) const NEAR: [(f32, f32); 15] = [
    (0.0, 0.0),
    (-5.0, 0.0),
    (5.0, 0.0),
    (0.0, -6.0),
    (0.0, 6.0),
    (-5.0, -6.0),
    (5.0, -6.0),
    (0.0, -10.0),
    (0.0, 10.0),
    (-10.0, 0.0),
    (10.0, 0.0),
    (-12.0, -12.0),
    (12.0, -12.0),
    (-12.0, 12.0),
    (12.0, 12.0),
];

impl App {
    pub(crate) fn phone_sheet(&self) -> Sheet {
        let w = self.cv.width;
        let (size, leading) = self.settings.measures(true);
        let margins = self.settings.margins;
        let width = (w - 2.0 * margins.on_phone()).min(size * margins.longest_line()).max(120.0).floor();
        let top = self.page_top();
        let foot = self.number_top() - 22.0;
        let lines = ((foot - top) / leading).floor().max(4.0);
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
        let key = format!("phone/{}", self.page_key(width, lines));
        let x = [((w - width) * 0.5).round(); 2];
        Sheet { is_double: false, top: top - self.phone.raised, x, width, leading, viewport, style, key }
    }

    /// Top of the text, clear of the buttons, which come and go.
    pub(super) fn page_top(&self) -> f32 {
        self.phone.insets.top + BUTTONS + 6.0
    }

    /// Top of the page number.
    pub(super) fn number_top(&self) -> f32 {
        self.cv.height - (self.phone.insets.bottom + 34.0).max(56.0)
    }

    pub(crate) fn has_panel(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.panel.is_some())
    }

    /// Put away a panel or a note. Returns whether there was one.
    pub(crate) fn close_what_covers_the_page(&mut self) -> bool {
        if self.close_marks() {
            return true;
        }
        self.leave_field();
        let Some(reader) = &mut self.reader else { return false };
        reader.panel.take().is_some() || reader.note.take().is_some()
    }

    // ── Touch ────────────────────────────────────────────────────────────────

    pub(crate) fn tap_page(&mut self, x: f32, y: f32) {
        self.notice = None;
        if self.tap_mark(x, y) || self.close_what_covers_the_page() {
            return;
        }
        if !self.phone.has_buttons || y > self.phone.insets.top + BUTTONS {
            for (dx, dy) in NEAR {
                if self.link_at(x + dx, y + dy).is_some() {
                    return self.press_page(x + dx, y + dy);
                }
            }
        }
        let part = x / self.cv.width.max(1.0);
        if part < 0.28 {
            self.phone.has_buttons = false;
            self.turn(-1);
        } else if part > 0.72 {
            self.phone.has_buttons = false;
            self.turn(1);
        } else {
            self.phone.has_buttons = !self.phone.has_buttons;
        }
    }

    /// The page beside the one that is open, on the side that `shift` uncovers.
    fn beside(&mut self, shift: f32, sheet: &Sheet) -> Option<Leaf> {
        let at = self.reader.as_ref()?.at;
        if shift < 0.0 { self.after(at, sheet) } else { self.before(at, sheet) }
    }

    pub(crate) fn pull_page(&mut self, by: f32) {
        self.phone.has_buttons = false;
        self.phone.settling = None;
        self.close_marks();
        if let Some(reader) = &mut self.reader {
            reader.note = None;
        }
        let sheet = self.sheet();
        // At the first and the last page there is some give, but nowhere to go.
        let is_end = by != 0.0 && self.beside(by, &sheet).is_none();
        self.phone.shift = if is_end { by * 0.2 } else { by };
    }

    pub(crate) fn let_go_of_page(&mut self, speed: f32) {
        let sheet = self.sheet();
        let shift = self.phone.shift;
        let is_far = shift.abs() > self.cv.width * 0.3;
        // Thrown back to where it came from.
        let is_back = speed * shift < 0.0 && speed.abs() > 250.0;
        let is_thrown = speed * shift > 0.0 && speed.abs() > 250.0;
        let turns = shift != 0.0
            && (is_thrown || is_far && !is_back)
            && self.beside(shift, &sheet).is_some();
        if !self.is_phone() {
            self.phone.shift = 0.0;
            self.phone.settling = None;
            if turns {
                self.turn(if shift < 0.0 { 1 } else { -1 });
            }
            return;
        }
        self.phone.settling = Some(match turns {
            true if shift < 0.0 => 1,
            true => -1,
            false => 0,
        });
    }

    /// Finish the movement of a page at once.
    pub(crate) fn settle_page(&mut self) {
        let by = self.phone.settling.take();
        self.phone.shift = 0.0;
        if let Some(by @ (1 | -1)) = by {
            self.turn(by);
        }
    }

    /// The page at a part of the way through the book, once its pages have been counted.
    fn page_at(part: f32, pages: &[u32]) -> Option<(u32, u32)> {
        let last = pages.iter().sum::<u32>().checked_sub(1)?;
        let mut page = (part * last as f32).round() as u32;
        for (chapter, &count) in pages.iter().enumerate() {
            if page < count {
                return Some((chapter as u32, page));
            }
            page -= count;
        }
        None
    }

    /// A finger was lifted from the line at the foot. There is a way back from where it leads.
    pub(crate) fn go_to_part(&mut self, part: f32) {
        self.phone.seek = None;
        let sheet = self.sheet();
        let Some(pages) = self.book_pages(&sheet) else { return };
        let Some((chapter, page)) = Self::page_at(part, &pages) else { return };
        let leaf = Leaf::Page { chapter, page };
        let Some(reader) = &mut self.reader else { return };
        if reader.at != leaf {
            reader.remember_place();
            self.set_leaf(leaf, &sheet);
        }
    }

    /// The panel follows a finger down.
    pub(crate) fn pull_panel(&mut self, by: f32) {
        self.phone.lowered = by.max(0.0);
    }

    pub(crate) fn let_go_of_panel(&mut self, speed: f32) {
        if self.phone.lowered > PULLED || speed > 500.0 {
            self.close_what_covers_the_page();
        }
    }

    pub(crate) fn is_on_panel(&self, y: f32) -> bool {
        let is_open = self.reader.as_ref().is_some_and(|r| r.panel == Some(Panel::Type));
        let panel_h = if self.open_book_is_kannada() { PANEL + 60.0 } else { PANEL };
        is_open && y > self.cv.height - panel_h - self.phone.insets.bottom
    }

    /// The name of the chapter that has a page.
    fn chapter_name(&mut self, (chapter, page): (u32, u32)) -> Option<String> {
        let sheet = self.sheet();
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

    // ── Drawing ──────────────────────────────────────────────────────────────

    pub(crate) fn draw_phone_reading(&mut self) {
        if self.reader.is_none() {
            return self.go(Screen::Shelves);
        }
        self.move_page();
        let covered = self.raise_page();
        let sheet = self.sheet();
        self.engine.set_reader_style(sheet.style.clone());
        let Some(reader) = &mut self.reader else { return };
        if reader.key != sheet.key {
            // Another page size or type: stay with the same words and drop stale bitmaps.
            reader.key.clone_from(&sheet.key);
            reader.page_layers.clear();
            if reader.at != Leaf::Cover {
                let place = reader.place;
                self.show_place(place, &sheet);
            }
        }
        let Some(reader) = &self.reader else { return };
        let (at, panel) = (reader.at, reader.panel);
        let pages = self.book_pages(&sheet);
        if panel == Some(Panel::Contents) {
            return self.draw_phone_contents(pages.as_deref());
        }
        if panel == Some(Panel::Find) {
            return self.draw_find_screen();
        }
        let (w, h, shift) = (self.cv.width, self.cv.height, self.phone.shift.round());
        let covered = match panel {
            Some(Panel::Type) => Some(h - PANEL - self.phone.insets.bottom - SHADOW),
            _ => covered,
        };
        // Only whole lines are shown above what covers the page, and none behind the buttons.
        if let Some(covered) = covered {
            let top = self.page_top();
            let end = self.last_whole_line(at, &sheet, covered - 4.0);
            self.cv.push_clip(Rect::new(0.0, top, w, end - top));
        }
        self.draw_phone_leaf(at, shift, &sheet, pages.as_deref());
        if covered.is_some() {
            self.cv.pop_clip();
        } else {
            self.draw_way_through(&sheet, pages.as_deref());
            if self.aloud.is_some() {
                self.draw_aloud(&sheet);
            }
        }
        if shift != 0.0 {
            if let Some(leaf) = self.beside(shift, &sheet) {
                let from = if shift < 0.0 { shift + w } else { shift - w };
                self.draw_phone_leaf(leaf, from, &sheet, pages.as_deref());
                let edge = if shift < 0.0 { shift + w } else { shift };
                let ink = self.palette().ink.faded(0.16);
                self.cv.fill(Rect::new(edge, 0.0, 1.0, h), ink);
            }
        }
        if panel == Some(Panel::Type) {
            self.draw_phone_type();
        } else {
            self.draw_footnote(&sheet);
            if self.phone.has_buttons {
                self.draw_phone_buttons();
            }
            self.draw_phone_marks();
        }
    }

    /// Bring a page that was let go to its place.
    fn move_page(&mut self) {
        let Some(by) = self.phone.settling else { return };
        let target = -by as f32 * self.cv.width;
        let left = target - self.phone.shift;
        self.phone.shift += left * (1.0 - (-self.seconds * 16.0).exp());
        if (target - self.phone.shift).abs() < 1.0 {
            self.settle_page();
        } else {
            self.is_moving = true;
        }
    }

    /// Where the last line that ends above a height ends. Lines are not evenly spaced, as there
    /// is room between paragraphs.
    fn last_whole_line(&mut self, leaf: Leaf, sheet: &Sheet, above: f32) -> f32 {
        let (Leaf::Page { chapter, page }, Some(reader)) = (leaf, &self.reader) else {
            return above;
        };
        let content = self.engine.get_page(&reader.book_id, chapter, page, sheet.viewport);
        let items = content.map(|c| c.items).unwrap_or_default();
        let ends = items.iter().filter_map(|item| match item {
            DisplayItemDto::TextRun { y, height, baseline, font_size_px, .. } => {
                Some(sheet.top + (y + height).max(baseline + font_size_px * 0.65))
            }
            _ => None,
        });
        let last = ends.filter(|&end| end <= above).fold(0.0, f32::max);
        if last > 0.0 { last } else { above }
    }

    fn draw_phone_leaf(&mut self, leaf: Leaf, shift: f32, sheet: &Sheet, pages: Option<&[u32]>) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Leaf::Page { chapter, page } = leaf else {
            let Some(index) = self.current_index() else { return };
            let (cover, ratio) = (self.lib.books[index].cover, self.lib.books[index].cover_ratio());
            let width = (w - 2.0 * SIDE).min((h - 2.0 * sheet.top) * ratio);
            let tall = width / ratio;
            let r = Rect::new((w - width) * 0.5, (h - tall) * 0.5, width, tall);
            let moved = Rect::new(r.x + shift, r.y, r.w, r.h);
            self.draw_cover(index, cover, moved, r);
            if self.paper() == Paper::Night {
                self.cv.fill(moved, palette.page.faded(0.25));
            }
            return;
        };
        let moved = Sheet { x: sheet.x.map(|x| x + shift), ..sheet.clone() };
        self.draw_leaf(leaf, 0, &moved, None);
        self.draw_stars((chapter, page), &moved);
        self.draw_phone_ribbon(leaf, shift, sheet);
        // While a finger is on the line, the words follow it and not the page.
        if self.phone.seek.is_none() && self.aloud.is_none() {
            self.draw_foot((chapter, page), shift, pages);
        }
    }

    /// The chapter and the number of a page.
    fn draw_foot(&mut self, (chapter, page): (u32, u32), shift: f32, pages: Option<&[u32]>) {
        let quiet = self.palette().quiet;
        let Some(index) = self.current_index() else { return };
        let title = self.lib.books[index].title.clone();
        let words = pages.map_or(String::new(), |pages| {
            let before: u32 = pages.iter().take(chapter as usize).sum();
            place_words(before + page + 1, pages.iter().sum(), &title)
        });
        let left = self.cv.width - SIDE - self.text_width(&words, SMALL);
        let name = self.chapter_name((chapter, page)).unwrap_or_else(|| title.clone());
        let name = self.cv.setter.shorten(&name, SMALL, left - SIDE - 24.0);
        self.cv.text_in(shift + SIDE, self.number_top(), 26.0, &name, SMALL, quiet);
        self.cv.text_in(shift + left, self.number_top(), 26.0, &words, SMALL, quiet);
    }

    /// How far the book has been read. With the buttons it has a handle, which leads anywhere.
    fn draw_way_through(&mut self, sheet: &Sheet, pages: Option<&[u32]>) {
        let (left, right) = (SIDE, self.cv.width - SIDE);
        let y = self.number_top() - 6.0;
        let part = self.phone.seek.unwrap_or_else(|| self.part_read(sheet) as f32);
        self.draw_line_to(left, right, y, part);
        // While the book is read aloud, the words that stop it are in the same place.
        let has_handle = self.phone.has_buttons && self.aloud.is_none();
        let (true, Some(pages)) = (has_handle, pages) else { return };
        let x = left + (right - left) * part;
        let page = self.palette().page;
        if let Some(index) = self.current_index() {
            let ink = self.line_colour(index);
            let radius = if self.phone.seek.is_some() { 10.0 } else { 7.0 };
            self.cv.disc((x, y), radius + 2.0, page);
            self.cv.disc((x, y), radius, ink);
        }
        let area = Rect::new(left, y - 20.0, right - left, 52.0);
        self.tracks.push((area, Track::Book));
        if let Some(place) = self.phone.seek.and_then(|part| Self::page_at(part, pages)) {
            self.draw_foot(place, 0.0, Some(pages));
        }
    }

    /// The way out, the name of the book or the way back from a link, and the panels.
    fn draw_phone_buttons(&mut self) {
        let palette = self.palette();
        let w = self.cv.width;
        let top = self.phone.insets.top;
        let strip = Rect::new(0.0, 0.0, w, top + BUTTONS);
        self.cv.fill(strip, palette.page);
        self.cv.rule(0.0, top + BUTTONS - 1.0, w, palette.line);
        self.zone(strip, Action::Nothing);
        let y = top + BUTTONS * 0.5 - 1.0;
        let left = self.draw_way_out(y, Action::Close);

        let mut x = w - SIDE - 11.0;
        let aa = Type::size(19.0);
        let width = self.text_width("Aa", aa);
        self.cv.text(x + 11.0 - width, y + 6.5, "Aa", aa, palette.ink);
        self.zone(around(x, y), Action::Panel(Panel::Type));
        x -= STEP;
        self.draw_note_sign(x, y);
        self.zone(around(x, y), Action::ToggleNotes);
        x -= STEP;
        for dy in [-5.5, 0.0, 5.5] {
            self.cv.fill(Rect::new(x - 9.0, y + dy - 0.75, 2.0, 1.5), palette.ink);
            self.cv.fill(Rect::new(x - 4.0, y + dy - 0.75, 13.0, 1.5), palette.ink);
        }
        self.zone(around(x, y), Action::Panel(Panel::Contents));
        x -= STEP;
        self.cv.magnifier((x, y), palette.ink);
        self.zone(around(x, y), Action::Panel(Panel::Find));
        if self.reader.as_ref().is_some_and(|r| r.at != Leaf::Cover) {
            x -= STEP;
            self.draw_ribbon_sign((x, y));
            self.zone(around(x, y), Action::ToggleBookmark);
        }

        let room = x - 28.0 - left;
        if self.reader.as_ref().is_some_and(|r| !r.history.is_empty()) {
            let words = if room > 150.0 { "Back to your page" } else { "Back" };
            let place = (left, y - 22.0, 44.0);
            self.button(place, words, SMALL, palette.ink, Action::GoBack);
        } else if let Some(index) = self.current_index().filter(|_| room > 130.0) {
            let title = self.cv.setter.shorten(self.lib.books[index].short_title(), SMALL, room);
            self.cv.text_in(left, y - 22.0, 44.0, &title, SMALL, palette.quiet);
        }
    }

    /// An arrow at the left of the top. Returns where there is room beside it.
    fn draw_way_out(&mut self, y: f32, action: Action) -> f32 {
        let ink = self.palette().ink;
        self.cv.sign((SIDE + 4.0, y), &[(4.0, -7.5), (-3.5, 0.0), (4.0, 7.5)], ink);
        self.zone(around(SIDE + 4.0, y), action);
        SIDE + 28.0
    }

    /// A slip of paper with writing, struck through while notes are hidden.
    fn draw_note_sign(&mut self, x: f32, y: f32) {
        let palette = self.palette();
        let is_hidden = self.settings.hides_notes;
        let ink = if is_hidden { palette.quiet } else { palette.ink };
        let slip = [(8.0, 2.0), (8.0, -8.0), (-8.0, -8.0), (-8.0, 8.0), (2.0, 8.0), (8.0, 2.0), (2.0, 2.0), (2.0, 8.0)];
        self.cv.sign((x, y), &slip, ink);
        self.cv.fill(Rect::new(x - 4.5, y - 4.25, 9.0, 1.5), ink);
        self.cv.fill(Rect::new(x - 4.5, y - 0.75, 5.0, 1.5), ink);
        if is_hidden {
            self.cv.sign((x, y), &[(-11.0, 9.0), (11.0, -9.0)], ink);
        }
    }

    fn draw_phone_type(&mut self) {
        let palette = self.palette();
        let (w, h, below) = (self.cv.width, self.cv.height, self.phone.insets.bottom);
        // It rises from the foot, and comes back up when a finger lets go of it.
        if !self.phone.is_pulling() && self.phone.lowered > 0.0 {
            self.phone.lowered *= (-self.seconds * 18.0).exp();
            if self.phone.lowered < 0.5 {
                self.phone.lowered = 0.0;
            } else {
                self.is_moving = true;
            }
        }
        let panel_h = if self.open_book_is_kannada() { PANEL + 60.0 } else { PANEL };
        let top = h - panel_h - below + self.phone.lowered.round();
        // Its foot is out of sight, with the corners there.
        let area = Rect::new(-1.0, top, w + 2.0, panel_h + below + 40.0);
        self.draw_raised(area, 20.0);
        self.zone(area, Action::Nothing);
        let handle: Ink = palette.quiet.faded(0.4);
        self.cv.round_fill(Rect::new(w * 0.5 - 18.0, top + 9.0, 36.0, 4.0), 2.0, handle);
        let right = w - SIDE;
        let y = self.draw_type_controls(SIDE, right, top + 30.0) + 12.0;
        self.cv.rule(SIDE, y, right - SIDE, palette.line);
        let words = "All settings";
        self.cv.text_in(SIDE, y + 2.0, 48.0, words, BODY, palette.ink);
        self.zone(Rect::new(0.0, y + 1.0, w * 0.5, 48.0), Action::OpenSettings);
        self.draw_read_aloud(right, y + 2.0, 48.0);
    }

    fn draw_find_screen(&mut self) {
        let top = self.phone.insets.top;
        self.zone(self.cv.clip(), Action::Nothing);
        let left = self.draw_way_out(top + BUTTONS * 0.5 - 1.0, Action::Panel(Panel::Find));
        let field = Rect::new(left, top + 1.0, self.cv.width - SIDE - left, 44.0);
        self.draw_field(FieldId::FindInBook, field, Type::size(18.0), "Find in this book");
        self.cv.rule(0.0, top + BUTTONS - 1.0, self.cv.width, self.palette().line);
        self.draw_phone_find(SIDE, top + BUTTONS);
    }

    fn draw_phone_contents(&mut self, pages: Option<&[u32]>) {
        let palette = self.palette();
        let (w, h, insets) = (self.cv.width, self.cv.height, self.phone.insets);
        let at_place = self.active_toc_place();
        let entry_pages = self.toc_entry_pages(pages);
        let book_title = self
            .current_index()
            .map(|i| self.lib.books[i].title.clone())
            .unwrap_or_default();
        let Some(reader) = &self.reader else { return };
        let (contents, toc_places) = (reader.contents.clone(), reader.toc_places.clone());
        self.zone(self.cv.clip(), Action::Nothing);
        let list = Rect::new(0.0, insets.top + 60.0, w, h - insets.top - 60.0);
        let (t, small) = (Type::size(16.0), SMALL);
        let height = |title: &str| if is_kannada(title) { 52.0 } else { 46.0 };
        let total: f32 =
            contents.iter().map(|(_, e)| height(&e.title)).sum::<f32>() + insets.bottom + 24.0 + self.bookmarks_height(46.0);
        let at = self.scrolled(ScrollId::Contents, list, false, total - list.h);
        let current = entry_at(&contents, &toc_places, at_place);
        self.cv.push_clip(list);
        let mut y = self.draw_bookmarks(SIDE, w - SIDE, list.y - at, 46.0, SMALL);
        for (i, (depth, entry)) in contents.iter().enumerate() {
            let r = Rect::new(0.0, y, w, height(&entry.title));
            y += r.h;
            if !self.cv.shows(&r) {
                continue;
            }
            let ink = if Some(i) == current { palette.ink } else { palette.quiet };
            let page = entry_pages.get(i).copied().flatten();
            let number = page.map(|p| numerals(p, &book_title)).unwrap_or_default();
            let right = w - SIDE - self.text_width(&number, small);
            let left = SIDE + (*depth).min(4) as f32 * 18.0;
            let title = self.cv.setter.shorten(&entry.title, t, right - left - 16.0);
            let baseline = r.y + self.cv.setter.baseline(t, r.h);
            self.cv.text(left, baseline, &title, t, ink);
            self.cv.text(right, baseline, &number, small, ink);
            if entry.spine_index.is_some() {
                self.zone(r, Action::Contents(i));
            }
        }
        if contents.is_empty() {
            let words = "This book has no table of contents.";
            self.cv.text_in(SIDE, y, 36.0, words, BODY, palette.quiet);
        }
        self.cv.pop_clip();
        let y = insets.top + BUTTONS * 0.5 - 1.0;
        let left = self.draw_way_out(y, Action::Panel(Panel::Contents));
        self.cv.text_in(left, y - 22.0, 44.0, "Contents", BODY, palette.ink);
    }
}

/// Where a finger hits a sign.
fn around(x: f32, y: f32) -> Rect {
    Rect::new(x - 22.0, y - 23.0, 44.0, 46.0)
}
