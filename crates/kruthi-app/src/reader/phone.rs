//! Reading on a phone: one page at a time, turned by a touch at its side or by pulling it.

use kruthi_core::{DisplayItemDto, ReaderStyle, TextAlign, Viewport};

use super::{Leaf, Panel, Sheet};
use crate::app::{Action, App, Screen, ScrollId};
use crate::canvas::{families, is_kannada, Face, Rect, Type};
use crate::library::place_words;
use crate::settings::{Choice, Paper, Settings, Size};

/// Space at both sides of a page.
const SIDE: f32 = 26.0;
const BODY: Type = Type::size(15.0);
const SMALL: Type = Type::size(13.0);
/// Height of the row of buttons above the page.
const BUTTONS: f32 = 46.0;
/// Height of the panel for type and paper.
const PANEL: f32 = 330.0;
/// Fingers are less exact than a mouse, and links and marks in books can be small.
pub(super) const NEAR: [(f32, f32); 9] = [
    (0.0, 0.0),
    (0.0, -10.0),
    (0.0, 10.0),
    (-10.0, 0.0),
    (10.0, 0.0),
    (-12.0, -12.0),
    (12.0, -12.0),
    (-12.0, 12.0),
    (12.0, 12.0),
];

/// Type size in Garamond, and the distance from one line to the next.
pub(crate) fn measures(size: Size) -> (f32, f32) {
    match size {
        Size::Small => (19.0, 27.0),
        Size::Medium => (21.0, 30.0),
        Size::Large => (24.0, 34.0),
    }
}

impl App {
    pub(super) fn phone_sheet(&self) -> Sheet {
        let w = self.cv.width;
        let (size, leading) = measures(self.settings.size);
        let width = (w - 2.0 * SIDE).clamp(120.0, size * 25.5).floor();
        let top = self.page_top();
        let foot = self.number_top() - 16.0;
        let lines = ((foot - top) / leading).floor().max(4.0);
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
        let key = format!("phone/{width}/{lines}/{size:?}/{face:?}/{kannada:?}");
        let x = [((w - width) * 0.5).round(); 2];
        Sheet { is_double: false, top: top - self.phone.raised, x, width, leading, viewport, style, key }
    }

    /// Top of the text, clear of the buttons, which come and go.
    pub(super) fn page_top(&self) -> f32 {
        self.phone.insets.top + BUTTONS + 2.0
    }

    /// Top of the page number.
    fn number_top(&self) -> f32 {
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
            // Another page size or type: stay with the same words.
            reader.key.clone_from(&sheet.key);
            if reader.at != Leaf::Cover {
                let (chapter, offset) = reader.place;
                self.show_place(chapter, offset, &sheet);
            }
        }
        let Some(reader) = &self.reader else { return };
        let (at, panel) = (reader.at, reader.panel);
        let pages = self.book_pages(&sheet);
        if panel == Some(Panel::Contents) {
            return self.draw_phone_contents(pages.as_deref());
        }
        let (w, h, shift) = (self.cv.width, self.cv.height, self.phone.shift.round());
        let covered = match panel {
            Some(Panel::Type) => Some(h - PANEL - self.phone.insets.bottom),
            _ => covered,
        };
        // Only whole lines are shown above what covers the page, and none behind the buttons.
        if let Some(covered) = covered {
            let top = self.page_top();
            let end = self.last_whole_line(at, &sheet, covered - 4.0);
            self.cv.push_clip(Rect::new(0.0, top, w, end - top));
        }
        self.draw_phone_leaf(at, shift, &sheet, pages.as_deref());
        let line = self.number_top() - 6.0;
        if covered.is_none() {
            self.draw_read_line(line, &sheet);
        }
        if covered.is_some() {
            self.cv.pop_clip();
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
            DisplayItemDto::TextRun { baseline, .. } => {
                Some(sheet.top + baseline + sheet.leading * 0.3)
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
        let Some(pages) = pages else { return };
        let before: u32 = pages.iter().take(chapter as usize).sum();
        let Some(index) = self.current_index() else { return };
        let title = self.lib.books[index].title.clone();
        let words = place_words(before + page + 1, pages.iter().sum(), &title);
        let left = w - SIDE - self.text_width(&words, SMALL);
        let title = self.cv.setter.shorten(&title, SMALL, left - SIDE - 24.0);
        self.cv.text_in(shift + SIDE, self.number_top(), 26.0, &title, SMALL, palette.quiet);
        self.cv.text_in(shift + left, self.number_top(), 26.0, &words, SMALL, palette.quiet);
    }

    fn draw_phone_buttons(&mut self) {
        let palette = self.palette();
        let w = self.cv.width;
        let top = self.phone.insets.top;
        let strip = Rect::new(0.0, 0.0, w, top + BUTTONS);
        self.cv.fill(strip, palette.page);
        self.zone(strip, Action::Nothing);
        let can_go_back = self.reader.as_ref().is_some_and(|r| !r.history.is_empty());
        let place = |x| (x, top + 1.0, 44.0);
        let x = SIDE + self.button(place(SIDE), "Shelves", BODY, palette.ink, Action::Close) + 24.0;
        if can_go_back {
            self.button(place(x), "Back", BODY, palette.ink, Action::GoBack);
        }
        let mut x = w - SIDE;
        for (words, panel) in [("Aa", Panel::Type), ("Contents", Panel::Contents)] {
            x -= self.text_width(words, BODY);
            self.button(place(x), words, BODY, palette.ink, Action::Panel(panel));
            x -= 24.0;
        }
        let place = place(x - self.text_width("Notes", BODY));
        // On a small phone it gives way to the way back.
        if can_go_back && place.0 < SIDE + 130.0 {
            return;
        }
        if self.settings.hides_notes {
            self.button(place, "Notes", BODY, palette.ink, Action::ToggleNotes);
        } else {
            self.link(place, "Notes", BODY, palette.ink, Action::ToggleNotes);
        }
    }

    fn draw_phone_type(&mut self) {
        let palette = self.palette();
        let (w, h, below) = (self.cv.width, self.cv.height, self.phone.insets.bottom);
        let top = h - PANEL - below;
        let area = Rect::new(0.0, top, w, h - top);
        self.cv.fill(area, palette.page);
        self.cv.rule(0.0, top, w, palette.line);
        self.zone(area, Action::Nothing);
        let (settings, current) = (self.settings, self.paper());
        let ink = |is_on: bool| if is_on { palette.ink } else { palette.quiet };
        for (i, face) in Face::ALL.into_iter().enumerate() {
            let is_on = face == settings.face;
            let t = Type::size(if face == Face::Garamond { 21.0 } else { 18.0 }).face(face);
            let (y, choice) = (top + 12.0 + i as f32 * 46.0, Action::Choose(Choice::Face(face)));
            let width = self.button((SIDE, y, 46.0), face.name(), t, ink(is_on), choice);
            if is_on {
                self.underline(SIDE, y, 46.0, width, t, palette.ink);
            }
        }
        let right = w - SIDE;
        self.cv.rule(SIDE, top + 160.0, right - SIDE, palette.line);
        self.cv.text_in(SIDE, top + 170.0, 44.0, "Size", BODY, palette.quiet);
        self.draw_sizes(right, top + 170.0);
        self.cv.rule(SIDE, top + 224.0, right - SIDE, palette.line);
        self.cv.text_in(SIDE, top + 238.0, 24.0, "Background", BODY, palette.quiet);
        let name = right - self.text_width(current.name(), BODY);
        self.cv.text_in(name, top + 238.0, 24.0, current.name(), BODY, palette.ink);
        self.draw_papers_in(SIDE - 8.0, right + 8.0, top + 270.0);
        // Last, as its place reaches over the first name.
        let x = right - self.text_width("Done", BODY);
        self.button((x, top + 12.0, 44.0), "Done", BODY, palette.ink, Action::Panel(Panel::Type));
        let x = right - self.text_width("Settings", BODY);
        self.button((x, top + 58.0, 44.0), "Settings", BODY, palette.ink, Action::OpenSettings);
    }

    fn draw_phone_contents(&mut self, pages: Option<&[u32]>) {
        let palette = self.palette();
        let (w, h, insets) = (self.cv.width, self.cv.height, self.phone.insets);
        let Some(reader) = &self.reader else { return };
        let (contents, here) = (reader.contents.clone(), reader.place.0);
        self.zone(self.cv.clip(), Action::Nothing);
        let list = Rect::new(0.0, insets.top + 60.0, w, h - insets.top - 60.0);
        let (t, small) = (Type::size(16.0), SMALL);
        let height = |title: &str| if is_kannada(title) { 52.0 } else { 46.0 };
        let total: f32 =
            contents.iter().map(|(_, e)| height(&e.title)).sum::<f32>() + insets.bottom + 24.0;
        let at = self.scrolled(ScrollId::Contents, list, false, total - list.h);
        // The last entry that starts in or before the chapter on screen.
        let current = contents.iter().rposition(|(_, e)| e.spine_index.is_some_and(|c| c <= here));
        self.cv.push_clip(list);
        let mut y = list.y - at;
        for (i, (depth, entry)) in contents.iter().enumerate() {
            let r = Rect::new(0.0, y, w, height(&entry.title));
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
            self.cv.text_in(SIDE, list.y, 36.0, words, BODY, palette.quiet);
        }
        self.cv.pop_clip();
        let right = w - SIDE - self.text_width("Done", BODY);
        let done = Action::Panel(Panel::Contents);
        self.button((right, insets.top + 4.0, 44.0), "Done", BODY, palette.ink, done);
    }
}
