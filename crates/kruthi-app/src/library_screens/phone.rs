//! Shelves, one book, all books, and adding and correcting books, on a phone.
//!
//! Measurements are those of the design, for a screen of 390 by 844 whose top 46 belong to
//! the system.

use std::time::Duration;

use super::{capital, ease, in_words, RED};
use crate::app::{Action, App, FieldId, Request, Screen, ScrollId, Zone};
use crate::canvas::{is_kannada, Ink, Rect, Type, HEADING};
use crate::covers::{Cover, PLAIN, PLAIN_RATIO};
use crate::library::{Row, ShelfKind};

/// Space at both sides.
const SIDE: f32 = 26.0;
/// How much of the top of the design belongs to the system.
const STATUS: f32 = 46.0;
const T16: Type = Type::size(16.0);
const T17: Type = Type::size(17.0);
const T18: Type = Type::size(18.0);
const T19: Type = Type::size(19.0);
const T22: Type = Type::size(22.0);

/// Large type is set a little tighter, except in Kannada.
fn large(text: &str, size: f32, tracking: f32) -> Type {
    Type::size(size).tracked(if is_kannada(text) { 0.0 } else { tracking })
}

impl App {
    /// A height in the design, on this screen.
    fn down(&self, y: f32) -> f32 {
        y - STATUS + self.phone.insets.top
    }

    /// Words at the left and the right of the top.
    fn top_row(&mut self, left: Option<(&str, Ink, Action)>, right: &[(&str, Action)], y: f32) {
        let ink = self.palette().ink;
        if let Some((words, ink, action)) = left {
            let t = if words == "Kruthi" { Type::size(24.0) } else { T19 };
            self.button((SIDE, y, 44.0), words, t, ink, action);
        }
        let mut x = self.cv.width - SIDE;
        for (words, action) in right {
            x -= self.text_width(words, T19);
            self.button((x, y, 44.0), words, T19, ink, action.clone());
            x -= 24.0;
        }
    }

    /// Keeps what scrolls by out of the system's own signs.
    fn cover_status(&mut self) {
        let page = self.palette().page;
        self.cv.fill(Rect::new(0.0, 0.0, self.cv.width, self.phone.insets.top), page);
    }

    fn leave_for(&mut self, screen: Screen) {
        self.go(screen);
        self.is_moving = true; // Draws the other screen right after this one.
    }

    pub(crate) fn draw_phone_shelves(&mut self) {
        let rows = self.lib.rows();
        if rows.is_empty() {
            return self.leave_for(Screen::Add);
        }
        let ink = self.palette().ink;
        let tall = |i: usize| if i == 0 { 300.0 } else { 222.0 };
        let height = |i: usize| 66.0 + tall(i) + if i == 0 { 122.0 } else { 104.0 };
        let start = self.down(112.0);
        let total: f32 =
            start + (0..rows.len()).map(height).sum::<f32>() + self.phone.insets.bottom + 12.0;
        let whole = self.cv.clip();
        let at = self.scrolled(ScrollId::Shelves, whole, false, total - whole.h);
        let mut y = start - at;
        for (i, row) in rows.iter().enumerate() {
            let area = Rect::new(0.0, y, whole.w, height(i));
            if self.cv.shows(&area) {
                self.draw_phone_row(row, area, tall(i));
            }
            y += area.h;
        }
        let places = [
            ("Settings", Action::OpenSettings),
            ("Add", Action::Request(Request::PickFiles)),
            ("Notes", Action::Go(Screen::Notes)),
        ];
        let top = self.down(50.0) - at;
        self.top_row(Some(("All books", ink, Action::Go(Screen::All))), &places, top);
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(SIDE, top + 40.0, 22.0, &notice, T17, RED);
        }
        self.cover_status();
    }

    fn draw_phone_row(&mut self, row: &Row, area: Rect, tall: f32) {
        let palette = self.palette();
        let t = large(&row.name, 48.0, -0.025);
        let name = self.cv.setter.shorten(&row.name, t, area.w - 2.0 * SIDE);
        let up = if is_kannada(&name) { -7.0 } else { 0.0 };
        self.cv.text_in(SIDE - 2.0, area.y + up, 48.0, &name, t, palette.ink);
        if row.kind == ShelfKind::New {
            let name = Rect::new(0.0, area.y, area.w, 60.0);
            self.zone(name, Action::Go(Screen::Arrivals));
        }
        let line = area.y + 66.0 + tall;
        self.cv.rule(0.0, line, area.w, palette.ink);
        let widths: Vec<f32> =
            row.books.iter().map(|&i| (self.lib.books[i].cover_ratio() * tall).round()).collect();
        let total = 2.0 * SIDE - 22.0 + widths.iter().map(|w| w + 22.0).sum::<f32>();
        let books = Rect::new(0.0, area.y + 66.0, area.w, area.h - 66.0);
        let at = self.scrolled(ScrollId::Row(row.kind.clone()), books, true, total - area.w);
        let mut x = SIDE - at;
        for (&index, &width) in row.books.iter().zip(&widths) {
            let r = Rect::new(x, line - tall, width, tall);
            if self.cv.shows(&Rect::new(x, books.y, width, books.h)) {
                self.draw_phone_standing(index, r, None);
            }
            x += width + 22.0;
        }
        if let (ShelfKind::Named(id), true) = (&row.kind, row.books.is_empty()) {
            let place = (SIDE, line + 6.0, 44.0);
            let words = "Remove this shelf";
            self.button(place, words, T18, palette.quiet, Action::RemoveShelf(id.clone()));
        }
    }

    /// A book on a shelf, with its title below the line.
    /// A book on a shelf, with its title below the line. Returns where the words end.
    fn draw_phone_standing(&mut self, index: usize, r: Rect, action: Option<Action>) -> f32 {
        let palette = self.palette();
        let book = self.lib.books[index].clone();
        self.draw_cover(index, book.cover, r, r);
        let leading = if is_kannada(&book.title) { 27.0 } else { 22.0 };
        let mut y = r.y + r.h + 12.0;
        let lines = self.cv.setter.wrap(&book.title, T18, r.w);
        for (i, line) in lines.iter().take(3).enumerate() {
            let is_cut = i == 2 && lines.len() > 3;
            let line = if is_cut { format!("{line}…") } else { line.clone() };
            let line = self.cv.setter.shorten(&line, T18, r.w);
            self.cv.text_in(r.x, y, leading, &line, T18, palette.ink);
            y += leading;
        }
        let place = if book.is_being_read() { self.place_of(index) } else { None };
        let words = match place {
            Some((page, pages)) => format!("Page {page} of {pages}"),
            None => book.author.clone(),
        };
        let words = self.cv.setter.shorten(&words, T16, r.w);
        self.cv.text_in(r.x, y, 22.0, &words, T16, palette.quiet);
        let area = self.cv.clip().meet(&Rect::new(r.x, r.y, r.w, r.h + 100.0));
        let action = action.unwrap_or(Action::OpenBook(book.id));
        self.zones.push(Zone { area, action, cover: Some(r) });
        y + 22.0
    }

    pub(crate) fn draw_phone_book(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(index) = self.lib.index(id) else { return self.leave_for(Screen::Shelves) };
        let book = self.lib.books[index].clone();
        let foot = h - (self.phone.insets.bottom + 10.0).max(28.0);
        let top = self.down(110.0);
        // The words below need about this much. Beside the cover there is room for a few more.
        let ratio = book.cover_ratio();
        let tall = (foot - top - 346.0).clamp(120.0, 440.0).min((w - 2.0 * SIDE - 96.0) / ratio);
        let line = top + tall;
        let settled = Rect::new(SIDE, top, (tall * ratio).round(), tall);
        self.cv.rule(0.0, line, w, palette.ink);

        let (mut opacity, mut r) = (1.0, settled);
        if let Some((started, from)) = self.growth {
            let elapsed = started.elapsed();
            let t = ease((elapsed.as_secs_f32() / 0.48).min(1.0));
            let between = |a: f32, b: f32| a + (b - a) * t;
            r = Rect::new(
                between(from.x, settled.x),
                between(from.y, settled.y),
                between(from.w, settled.w),
                between(from.h, settled.h),
            );
            opacity = ((elapsed.as_secs_f32() - 0.3) / 0.3).clamp(0.0, 1.0);
            if elapsed > Duration::from_millis(600) {
                self.growth = None;
            } else {
                self.is_moving = true;
            }
        }
        let (ink, quiet) = (palette.ink.faded(opacity), palette.quiet.faded(opacity));

        // Beside the cover, just above the line.
        let x = settled.x + settled.w + 20.0;
        let room = w - x - 8.0;
        let mut y = line - 10.0;
        let mut beside = vec![("Change details", Action::Go(Screen::Edit(id.to_string())))];
        if book.own_cover.is_some() || book.chosen_cover.is_some() {
            let (words, name) = match (matches!(book.cover, Cover::Plain(_)), book.own_cover) {
                (false, _) => ("Use a plain cover", "plain"),
                (true, Some(_)) => ("Use its own cover", "own"),
                (true, None) => ("Use your picture", "chosen"),
            };
            beside.push((words, Action::SetCover(id.to_string(), name.to_string())));
        }
        for (words, action) in beside.into_iter().rev() {
            let lines = self.cv.setter.wrap(words, T17, room);
            let height = lines.len() as f32 * 22.0;
            y -= height;
            for (i, text) in lines.iter().enumerate() {
                self.cv.text_in(x, y + i as f32 * 22.0, 22.0, text, T17, quiet);
            }
            self.zone(Rect::new(x - 8.0, y - 8.0, w - x + 8.0, height + 16.0), action);
            y -= 18.0;
        }
        self.draw_cover(index, book.cover, r, settled);

        let read = |from_start| Action::Read { book_id: id.to_string(), from_start };
        let place = book.is_being_read().then(|| self.place_of(index));
        // At the first page there is nothing to go back to.
        let place = place.filter(|p| !matches!(p, Some((1, _))));
        let links = if place.is_some() { foot - 88.0 } else { foot - 44.0 };
        if let Some(place) = place {
            let words = place.map_or("Continue".into(), |(page, _)| format!("Continue on page {page}"));
            self.link((SIDE, links, 44.0), &words, T22, ink, read(false));
            self.link((SIDE, links + 44.0, 44.0), "Open at the beginning", T22, ink, read(true));
        } else {
            let is_read = book.progress.is_some() && !book.is_being_read();
            let words = if is_read { "Read again" } else { "Begin reading" };
            self.link((SIDE, links, 44.0), words, T22, ink, read(true));
        }

        let room = w - 2.0 * SIDE;
        let kannada = is_kannada(&book.title);
        let leading = if kannada { 1.36 } else { HEADING };
        let mut size: f32 = if book.title.chars().count() > 18 { 38.0 } else { 46.0 };
        let (t, title) = loop {
            let t = large(&book.title, size, -0.025);
            let lines = self.cv.setter.wrap_evenly(&book.title, t, room);
            let widest = lines.iter().map(|l| self.text_width(l, t)).fold(0.0, f32::max);
            if widest <= room && lines.len() <= 3 || size < 22.0 {
                break (t, lines);
            }
            size *= 0.93;
        };
        let mut y = line + 16.0;
        for text in title.iter().take(4) {
            self.cv.text_in(SIDE - 1.0, y, size * leading, text, t, ink);
            y += size * leading;
        }
        y += 6.0;
        let author = self.cv.setter.shorten(&book.author, Type::size(20.0), room);
        self.cv.text_in(SIDE, y, 28.0, &author, Type::size(20.0), ink);
        y += 40.0;
        let words = self.notice.clone().or_else(|| book.card.opening.clone());
        if let Some(words) = words {
            let ink = if self.notice.is_some() { RED } else { quiet };
            let height = if is_kannada(&words) { 31.0 } else { 25.0 };
            let fit = ((links - 8.0 - y) / height).floor().clamp(0.0, 4.0) as usize;
            let lines = self.cv.setter.wrap(&words, T18, room);
            for (i, text) in lines.iter().take(fit).enumerate() {
                let is_cut = i + 1 == fit && lines.len() > fit;
                let text = if is_cut { format!("{text}…") } else { text.clone() };
                self.cv.text_in(SIDE, y, height, &text, T18, ink);
                y += height;
            }
        }
        let home = Some(("Shelves", palette.ink, Action::Go(Screen::Shelves)));
        self.top_row(home, &[("Next", Action::Step(1))], self.down(50.0));
    }

    pub(crate) fn draw_phone_all(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let found = self.lib.find(self.field_text(FieldId::Find));
        let below = self.phone.insets.bottom.max(self.phone.insets.keyboard);
        let area = Rect::new(0.0, self.down(166.0), w, h - self.down(166.0));
        let total = found.len() as f32 * 80.0 + 34.0 + below;
        let at = self.scrolled(ScrollId::All, area, false, total - area.h);
        self.cv.push_clip(area);
        for (i, &index) in found.iter().enumerate() {
            let r = Rect::new(0.0, area.y - at + i as f32 * 80.0, w, 80.0);
            if !self.cv.shows(&r) {
                continue;
            }
            let book = self.lib.books[index].clone();
            let width = (66.0 * book.cover_ratio()).min(66.0).round();
            let cover = Rect::new(SIDE, r.y + 7.0, width, 66.0);
            self.draw_cover(index, book.cover, cover, cover);
            let x = SIDE + 60.0_f32.max(width + 16.0);
            let (t, room) = (Type::size(20.0), w - x - SIDE);
            let title = self.cv.setter.shorten(&book.title, t, room);
            let author = self.cv.setter.shorten(&book.author, T17, room);
            let top = if author.is_empty() { r.y + 28.0 } else { r.y + 16.0 };
            self.cv.text_in(x, top, 24.0, &title, t, palette.ink);
            self.cv.text_in(x, top + 25.0, 23.0, &author, T17, palette.quiet);
            let zone = self.cv.clip().meet(&r);
            let action = Action::OpenBook(book.id);
            self.zones.push(Zone { area: zone, action, cover: Some(cover) });
        }
        if found.is_empty() {
            let words = "No book or author by that name.";
            self.cv.text_in(SIDE, area.y + 8.0, 28.0, words, T19, palette.quiet);
        }
        self.cv.pop_clip();
        let search = Rect::new(SIDE, self.down(106.0), w - 2.0 * SIDE, 52.0);
        self.draw_field(FieldId::Find, search, Type::size(26.0), "Find a book or author");
        let home = Some(("Shelves", palette.ink, Action::Go(Screen::Shelves)));
        self.top_row(home, &[], self.down(50.0));
    }

    pub(crate) fn draw_phone_add(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let line = self.down(583.0).min(h - self.phone.insets.bottom - 140.0);
        let is_running = self.import.running > 0;
        let words: &[&str] = if is_running {
            &["Reading", "your", "books"]
        } else if self.lib.books.is_empty() {
            &["Add", "your first", "book"]
        } else {
            &["Add", "more", "books"]
        };
        let widest = |app: &App, size: f32| {
            let t = Type::size(size).tracked(-0.04);
            words.iter().map(|line| app.text_width(line, t)).fold(1.0, f32::max)
        };
        let size = 100.0_f32.min(100.0 * (w - 44.0) / widest(self, 100.0)).min(line * 0.2).max(8.0);
        let t = Type::size(size).tracked(-0.04);
        let leading = size * HEADING;
        // The last line stands just above the rule.
        let mut y = line + 3.0 + size * 0.08 - 3.0 * leading;
        for text in words {
            self.cv.text_in(SIDE - 4.0, y, leading, text, t, palette.ink);
            y += leading;
        }
        self.cv.rule(0.0, line, w, palette.ink);
        let place = (SIDE, line + 19.0, 44.0);
        if is_running {
            let read = self.import.new.len() + self.import.known.len();
            if read > 0 {
                let words = format!("{} so far.", capital(&in_words(read)));
                self.cv.text_in(SIDE, place.1, 44.0, &words, T22, palette.quiet);
            }
        } else {
            let pick = Action::Request(Request::PickFiles);
            self.link(place, "Choose files", Type::size(26.0), palette.ink, pick);
            let words = "Kruthi opens EPUB files.";
            self.cv.text_in(SIDE, line + 71.0, 26.0, words, T19, palette.quiet);
        }
        let has_books = !self.lib.books.is_empty();
        let words = if has_books { "Shelves" } else { "Kruthi" };
        let action = if has_books { Action::Go(Screen::Shelves) } else { Action::Nothing };
        let settings: &[_] = if has_books { &[] } else { &[("Settings", Action::OpenSettings)] };
        self.top_row(Some((words, palette.ink, action)), settings, self.down(50.0));
    }

    /// Words one after another, on as many lines as they need. Returns the height.
    fn flow(&mut self, top: f32, t: Type, gap: f32, row: f32, words: &[(String, Ink, bool, Action)]) -> f32 {
        let (mut x, mut y) = (SIDE, top);
        let room = self.cv.width - 2.0 * SIDE;
        for (text, ink, is_on, action) in words {
            let text = self.cv.setter.shorten(text, t, room);
            let width = self.text_width(&text, t);
            if x > SIDE && x + width > SIDE + room {
                (x, y) = (SIDE, y + row);
            }
            if *is_on {
                self.link((x, y, row), &text, t, *ink, action.clone());
            } else {
                self.button((x, y, row), &text, t, *ink, action.clone());
            }
            x += width + gap;
        }
        y + row - top
    }

    pub(crate) fn draw_phone_arrivals(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let books = self.arrivals();
        if self.import.placed.is_none() {
            // Everything on the shelf is put away together, however long ago it came.
            self.import.new = books.iter().map(|&i| self.lib.books[i].id.clone()).collect();
        }
        let report = self.import_report();
        if books.is_empty() && report.is_empty() {
            return self.leave_for(Screen::Shelves);
        }
        let is_naming = self.field == Some(FieldId::ShelfName);
        let room = w - 2.0 * SIDE;
        let name = match &self.import.placed {
            _ if is_naming => self.field_text(FieldId::ShelfName).to_string(),
            Some((_, name)) => name.clone(),
            None => "New".to_string(),
        };
        let shown = if name.is_empty() { "Name it" } else { &name };
        let natural = self.text_width(shown, large(shown, 76.0, -0.035)).max(1.0);
        let t = large(shown, (76.0 * (room - 6.0) / natural).clamp(24.0, 76.0), -0.035);
        let top = self.down(112.0);

        let line = self.down(440.0);
        self.cv.rule(0.0, line, w, palette.ink);
        let strip = Rect::new(0.0, line - 226.0, w, 350.0);
        let total = 2.0 * SIDE - 20.0 + books.len() as f32 * 170.0;
        let at = self.scrolled(ScrollId::Arrivals, strip, true, total - w);
        let mut x = SIDE - at;
        for &index in &books {
            // All of one width here, so tall ones reach higher and wide ones less high.
            let ratio = self.lib.books[index].cover_ratio();
            let tall = (150.0 / ratio).min(225.0);
            let r = Rect::new(x, line - tall, tall * ratio, tall);
            if self.cv.shows(&Rect::new(x, strip.y, 150.0, strip.h)) {
                let id = self.lib.books[index].id.clone();
                let read = Action::Read { book_id: id.clone(), from_start: false };
                let below = self.draw_phone_standing(index, r, Some(read));
                let edit = Action::Go(Screen::Edit(id));
                self.button((x, below, 40.0), "Edit", T17, palette.quiet, edit);
            }
            x += 170.0;
        }
        if is_naming {
            let area = Rect::new(SIDE - 3.0, top, room + 6.0, 84.0);
            self.draw_field(FieldId::ShelfName, area, t, "Name it");
        } else {
            self.cv.text_in(SIDE - 3.0, top, 84.0, &name, t, palette.ink);
        }

        // Below the books: where they can go, though they can be read without, and what was left out.
        let area = Rect::new(0.0, line + 136.0, w, (h - line - 136.0).max(0.0));
        let limit = self.phone.below - area.h;
        let at = self.scrolled(ScrollId::Choices, area, false, limit);
        self.cv.push_clip(area);
        let mut y = area.y + 6.0 - at;
        if !is_naming && !books.is_empty() {
            y += self.draw_phone_choices(y, books.len());
        }
        y += 18.0;
        for sentence in report.iter().filter(|_| !is_naming) {
            for text in self.cv.setter.wrap(sentence, T17, room - 14.0) {
                self.cv.text_in(SIDE, y, 23.0, &text, T17, palette.quiet);
                y += 23.0;
            }
            y += 6.0;
        }
        self.phone.below = y + at - area.y + self.phone.insets.bottom + 16.0;
        self.cv.pop_clip();

        let y = self.down(50.0);
        if is_naming {
            let cancel = Some(("Cancel", palette.ink, Action::CancelShelf));
            self.top_row(cancel, &[("Keep", Action::KeepShelf)], y);
        } else {
            let home = Some(("Shelves", palette.ink, Action::Go(Screen::Shelves)));
            self.top_row(home, &[("Add", Action::Request(Request::PickFiles))], y);
        }
    }

    fn draw_phone_choices(&mut self, top: f32, count: usize) -> f32 {
        let palette = self.palette();
        if let Some((_, name)) = self.import.placed.clone() {
            let who = match count {
                1 => "It is".into(),
                2 => "Both are".into(),
                _ => format!("All {} are", in_words(count)),
            };
            let t = Type::size(24.0);
            let mut y = top;
            for text in self.cv.setter.wrap(&format!("{who} on {name}."), t, self.cv.width - 52.0) {
                self.cv.text_in(SIDE, y, 32.0, &text, t, palette.ink);
                y += 32.0;
            }
            self.link((SIDE, y, 46.0), "Undo", t, palette.ink, Action::UndoPut);
            return y + 46.0 - top;
        }
        let ask = match count {
            1 => "Put it on".into(),
            2 => "Put both on".into(),
            _ => format!("Put all {} on", in_words(count)),
        };
        let mut words = vec![(ask, palette.quiet, false, Action::Nothing)];
        let shelves = self.lib.shelves.iter();
        words.extend(
            shelves.map(|s| (s.name.clone(), palette.ink, false, Action::PutOn(s.id.clone()))),
        );
        words.push(("A new shelf".into(), palette.ink, false, Action::NameShelf));
        self.flow(top, T19, 24.0, 44.0, &words)
    }

    pub(crate) fn draw_phone_edit(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(index) = self.lib.index(id) else { return self.leave_for(Screen::Shelves) };
        let book = self.lib.books[index].clone();
        let insets = self.phone.insets;
        let whole = self.cv.clip();
        let limit = self.phone.below + insets.bottom.max(insets.keyboard) + 16.0 - h;
        let mut at = self.scrolled(ScrollId::Edit, whole, false, limit);
        // The keyboard must not cover what is being typed.
        let field = match self.field {
            Some(FieldId::Title | FieldId::Author) => Some(self.down(466.0)),
            Some(FieldId::ShelfName) => Some(self.down(720.0)),
            _ => None,
        };
        if let Some(bottom) = field.filter(|_| insets.keyboard > 0.0) {
            at = at.max(bottom + 14.0 - (h - insets.keyboard));
        }
        let y = |app: &App, design: f32| app.down(design) - at;
        let room = w - 2.0 * SIDE;

        let line = y(self, 350.0);
        self.cv.rule(0.0, line, w, palette.ink);
        let tall = (160.0 / book.cover_ratio()).min(240.0);
        let hero = Rect::new(SIDE, line - tall, tall * book.cover_ratio(), tall);
        self.draw_cover(index, book.cover, hero, hero);

        let title = self.field_text(FieldId::Title).to_string();
        let natural = self.text_width(&title, large(&title, 42.0, -0.02)).max(1.0);
        let t = large(&title, (42.0 * (room - 4.0) / natural).clamp(20.0, 42.0), -0.02);
        self.draw_field(FieldId::Title, Rect::new(SIDE, y(self, 366.0), room, 54.0), t, "Title");
        let author = Rect::new(SIDE, y(self, 422.0), room, 44.0);
        self.draw_field(FieldId::Author, author, Type::size(23.0), "Author");

        let top = y(self, 492.0);
        let mut covers = Vec::new();
        covers.extend(book.own_cover.map(|r| (Cover::Own, r)));
        covers.extend(book.chosen_cover.map(|r| (Cover::Chosen, r)));
        covers.extend((0..PLAIN.len()).map(|i| (Cover::Plain(i), PLAIN_RATIO)));
        let total = 2.0 * SIDE - 14.0 + covers.iter().map(|(_, r)| r * 90.0 + 14.0).sum::<f32>();
        let strip = Rect::new(0.0, top, w, 100.0);
        let along = self.scrolled(ScrollId::Covers, strip, true, total - w);
        let mut x = SIDE - along;
        for (cover, ratio) in covers {
            let r = Rect::new(x, top, ratio * 90.0, 90.0);
            self.draw_cover(index, cover, r, r);
            if cover == book.cover {
                self.cv.fill(Rect::new(r.x, r.y + 96.0, r.w, 2.0), palette.ink);
            }
            let action = Action::SetCover(id.to_string(), cover.name().to_string());
            self.zone(Rect::new(r.x, r.y, r.w, 100.0), action);
            x += r.w + 14.0;
        }
        let pick = Action::Request(Request::PickPicture(id.to_string()));
        self.link((SIDE, y(self, 604.0), 44.0), "Choose a picture", T19, palette.ink, pick);

        let top = y(self, 668.0);
        let t = Type::size(26.0);
        let height = if self.field == Some(FieldId::ShelfName) {
            self.draw_field(FieldId::ShelfName, Rect::new(SIDE, top, room - 70.0, 48.0), t, "Name it");
            let right = w - SIDE - self.text_width("Keep", T19);
            self.link((right, top, 48.0), "Keep", T19, palette.ink, Action::KeepShelf);
            48.0
        } else {
            let mut words = vec![("New".to_string(), None)];
            words.extend(self.lib.shelves.iter().map(|s| (s.name.clone(), Some(s.id.clone()))));
            let mut words: Vec<_> = words
                .into_iter()
                .map(|(name, shelf_id)| {
                    let is_on = book.card.shelf_id == shelf_id;
                    let ink = if is_on { palette.ink } else { palette.quiet };
                    let book_id = id.to_string();
                    (name, ink, is_on, Action::MoveTo { book_id, shelf_id })
                })
                .collect();
            words.push(("A new shelf".into(), palette.quiet, false, Action::NameShelf));
            self.flow(top, t, 24.0, 48.0, &words)
        };
        self.phone.below = top + at + height;

        let bar = Rect::new(0.0, 0.0, w, self.down(98.0));
        self.cv.fill(bar, palette.page);
        self.zone(bar, Action::Nothing);
        let remove = Some(("Remove", RED, Action::Remove(id.to_string())));
        let done = Action::Go(self.before_edit(id));
        self.top_row(remove, &[("Done", done)], self.down(50.0));
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(SIDE, self.down(92.0), 20.0, &notice, T16, RED);
        }
    }

    pub(crate) fn draw_phone_removed(&mut self, id: &str) {
        let palette = self.palette();
        let w = self.cv.width;
        let line = self.down(350.0);
        let empty = Rect::new(SIDE, line - 240.0, 160.0, 240.0);
        self.cv.outline(empty, Ink::new(0xc3c7cc));
        self.cv.rule(0.0, line, w, palette.ink);
        let title = self.lib.get(id).map(|b| b.title.clone()).unwrap_or_default();
        let t = large(&title, 42.0, -0.02);
        let leading = if is_kannada(&title) { 58.0 } else { 46.0 };
        let room = w - 2.0 * SIDE;
        let mut y = line + 20.0;
        for text in self.cv.setter.wrap(&title, t, room).iter().take(3) {
            let text = self.cv.setter.shorten(text, t, room);
            self.cv.text_in(SIDE, y, leading, &text, t, palette.ink);
            y += leading;
        }
        y += 12.0;
        let words = self.notice.clone().unwrap_or_else(|| {
            "Removed. Your place is kept, and comes back with the book if you add it again."
                .into()
        });
        for text in self.cv.setter.wrap(&words, T22, room) {
            self.cv.text_in(SIDE, y, 30.0, &text, T22, palette.ink);
            y += 30.0;
        }
        self.link((SIDE, y + 14.0, 44.0), "Undo", T22, palette.ink, Action::Restore(id.to_string()));
        self.top_row(None, &[("Done", Action::Go(Screen::Shelves))], self.down(50.0));
    }
}
