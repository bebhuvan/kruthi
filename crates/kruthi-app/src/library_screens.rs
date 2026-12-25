//! Shelves, one book, all books, and adding and correcting books.
//!
//! Measurements are those of the design, for a window of 1440 by 900, and give way in
//! smaller and larger ones.

use std::time::Duration;

use crate::app::{Action, App, FieldId, Request, Screen, ScrollId, Zone, EDGE, NAV};
use crate::canvas::{is_kannada, Ink, Rect, Type, HEADING};
use crate::covers::{Cover, PLAIN, PLAIN_RATIO};
use crate::library::{Row, ShelfKind};
use crate::settings::Paper;

mod phone;

const RED: Ink = Paper::White.palette().red;

const T18: Type = Type::size(18.0);
const T20: Type = Type::size(20.0);
const T26: Type = Type::size(26.0);

/// How far above a shelf the baseline of a name stands, so that no letter crosses the line.
fn lift(name: &str, size: f32) -> f32 {
    if is_kannada(name) {
        size * 0.45
    } else if name.contains(['g', 'j', 'p', 'q', 'y', 'Q', 'J', ',', ';']) {
        size * 0.28
    } else {
        size * 0.035
    }
}

/// `n` in words, as in running text.
fn in_words(n: usize) -> String {
    const WORDS: [&str; 13] = [
        "none", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
        "eleven", "twelve",
    ];
    WORDS.get(n).map_or_else(|| n.to_string(), |w| (*w).to_string())
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Along `cubic-bezier(.2, .75, .15, 1)`: a quick start and a long, soft landing.
fn ease(t: f32) -> f32 {
    let curve = |a: f32, b: f32, s: f32| {
        3.0 * (1.0 - s).powi(2) * s * a + 3.0 * (1.0 - s) * s * s * b + s.powi(3)
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..16 {
        let middle = (low + high) * 0.5;
        if curve(0.2, 0.15, middle) < t { low = middle } else { high = middle }
    }
    curve(0.75, 1.0, low)
}

impl App {
    pub(crate) fn draw_shelves(&mut self) {
        let (w, h) = (self.cv.width, self.cv.height);
        let rows = self.lib.rows();
        let height = |i: usize| if i == 0 { 400.0 } else { 312.0 };
        let total: f32 = (0..rows.len()).map(|i| height(i) + 176.0).sum();
        let below = Rect::new(0.0, NAV, w, h - NAV);
        let at = self.scrolled(ScrollId::Shelves, below, false, total - below.h);
        self.cv.push_clip(below);
        let mut y = NAV - at;
        for (i, row) in rows.iter().enumerate() {
            let tall = height(i);
            let area = Rect::new(0.0, y, w, tall + 176.0);
            if self.cv.shows(&area) {
                self.draw_row(row, area, tall);
            }
            y += area.h;
        }
        self.cv.pop_clip();
        self.nav();
    }

    fn draw_row(&mut self, row: &Row, area: Rect, tall: f32) {
        let palette = self.palette();
        let line = area.y + tall;
        let name = Type::size(84.0).tracked(-0.025);
        let name_width = self.text_width(&row.name, name);
        let widths: f32 =
            row.books.iter().map(|&i| self.lib.books[i].cover_ratio() * tall + 40.0).sum();
        let total = EDGE * 2.0 + name_width + widths;
        let at = self.scrolled(ScrollId::Row(row.kind.clone()), area, true, total - area.w);

        self.cv.rule(0.0, line, area.w, palette.ink);
        let mut x = EDGE - at;
        self.cv.text(x, line - lift(&row.name, 84.0), &row.name, name, palette.ink);
        let screen = match &row.kind {
            ShelfKind::New => Screen::Arrivals,
            kind => Screen::Shelf(kind.clone()),
        };
        self.zone(Rect::new(x, line - 80.0, name_width, 80.0), Action::Go(screen));
        x += name_width + 40.0;
        for &index in &row.books {
            let width = self.lib.books[index].cover_ratio() * tall;
            if self.cv.shows(&Rect::new(x, area.y, width, area.h)) {
                self.draw_standing(index, Rect::new(x, line - tall, width, tall), T20, T18);
            }
            x += width + 40.0;
        }
    }

    /// A book on a shelf, with its title below the line. Returns where the words end.
    fn draw_standing(&mut self, index: usize, r: Rect, title_type: Type, author_type: Type) -> f32 {
        let palette = self.palette();
        let book = self.lib.books[index].clone();
        self.draw_cover(index, book.cover, r, r);
        let leading = title_type.size * if is_kannada(&book.title) { 1.45 } else { 1.25 };
        let mut y = r.y + r.h + title_type.size * 0.7;
        let lines = self.cv.setter.wrap(&book.title, title_type, r.w);
        for (i, line) in lines.iter().take(3).enumerate() {
            let is_cut = i == 2 && lines.len() > 3;
            let line = if is_cut { format!("{line}…") } else { line.clone() };
            let line = self.cv.setter.shorten(&line, title_type, r.w);
            self.cv.text_in(r.x, y, leading, &line, title_type, palette.ink);
            y += leading;
        }
        let small = author_type.size * if is_kannada(&book.author) { 1.5 } else { 1.39 };
        let author = self.cv.setter.shorten(&book.author, author_type, r.w);
        self.cv.text_in(r.x, y, small, &author, author_type, palette.quiet);
        y += small;
        if book.is_being_read() {
            if let Some((page, pages)) = self.place_of(index) {
                let place = format!("Page {page} of {pages}");
                self.cv.text_in(r.x, y, small, &place, author_type, palette.quiet);
                y += small;
            }
        }
        let area = self.cv.clip().meet(&Rect::new(r.x, r.y, r.w, r.h + 120.0));
        self.zones.push(Zone { area, action: Action::OpenBook(book.id), cover: Some(r) });
        y
    }

    pub(crate) fn draw_shelf(&mut self, kind: &ShelfKind) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(row) = self.lib.rows().into_iter().find(|r| r.kind == *kind) else {
            // The last book on it was moved away.
            return self.go_and_draw(Screen::Shelves);
        };
        let name = row.name.as_str();
        let line = h - 184.0;
        let tall = (h - 420.0).clamp(160.0, (line - NAV).max(160.0));
        let size = (tall * 208.0 / 480.0).min(w * 0.3);
        let t = Type::size(size).tracked(-0.04);
        let name_width = self.text_width(name, t);
        let widths: f32 =
            row.books.iter().map(|&i| self.lib.books[i].cover_ratio() * tall + 72.0).sum();
        let area = Rect::new(0.0, NAV, w, h - NAV);
        let total = EDGE * 2.0 + name_width + widths;
        // Up and down move along the shelf too, as there is nothing else to move.
        let id = ScrollId::Shelf(kind.clone());
        let at = self.scrolled(id, area, false, total - w);
        self.cv.rule(0.0, line, w, palette.ink);
        let mut x = EDGE - at;
        self.cv.text(x, line - lift(name, size), name, t, palette.ink);
        x += name_width + 72.0;
        for &index in &row.books {
            let width = self.lib.books[index].cover_ratio() * tall;
            if self.cv.shows(&Rect::new(x, NAV, width, h)) {
                self.draw_standing(index, Rect::new(x, line - tall, width, tall), T26, T20);
            }
            x += width + 72.0;
        }
        if let ShelfKind::Named(id) = row.kind {
            if row.books.is_empty() {
                let words = "Remove this shelf";
                let place = (EDGE, line + 14.0, 44.0);
                self.button(place, words, T20, palette.quiet, Action::RemoveShelf(id));
            }
        }
        self.nav();
    }

    fn go_and_draw(&mut self, screen: Screen) {
        self.go(screen);
        self.is_moving = true; // Draws the other screen right after this one.
        self.nav();
    }

    pub(crate) fn draw_book(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(index) = self.lib.index(id) else { return self.go_and_draw(Screen::Shelves) };
        let book = self.lib.books[index].clone();
        let line = h - 120.0;
        // Room for the words beside the cover comes first in a narrow window.
        let tall = (line - 104.0).min((w - EDGE * 3.0 - 300.0).max(160.0) / book.cover_ratio());
        let settled = Rect::new(EDGE, line - tall, tall * book.cover_ratio(), tall);
        self.cv.rule(0.0, line, w, palette.ink);

        let mut opacity = 1.0;
        let mut r = settled;
        if let Some((started, from)) = self.growth {
            let elapsed = started.elapsed();
            let t = ease((elapsed.as_secs_f32() / 0.62).min(1.0));
            let between = |a: f32, b: f32| a + (b - a) * t;
            r = Rect::new(
                between(from.x, settled.x),
                between(from.y, settled.y),
                between(from.w, settled.w),
                between(from.h, settled.h),
            );
            opacity = ((elapsed.as_secs_f32() - 0.495) / 0.405).clamp(0.0, 1.0);
            if elapsed > Duration::from_millis(900) {
                self.growth = None;
            } else {
                self.is_moving = true;
            }
        }
        self.draw_cover(index, book.cover, r, settled);

        let x = EDGE * 2.0 + settled.w;
        let room = (w - x - EDGE).min(620.0);
        let kannada = is_kannada(&book.title);
        let leading = if kannada { 1.36 } else { HEADING };
        let longest = book.title.split_whitespace().map(|word| word.chars().count()).max();
        let mut size: f32 = match book.title.chars().count() {
            _ if kannada => 116.0,
            0..=12 if room > 500.0 => 124.0,
            0..=18 => 84.0,
            _ => 68.0,
        };
        // The author, the opening words and the links need about this much.
        let beside = (line - 104.0 - 330.0).max(80.0);
        let (t, title) = loop {
            let t = Type::size(size).tracked(-0.025);
            let lines = self.cv.setter.wrap_evenly(&book.title, t, room);
            let widest = lines.iter().map(|l| self.text_width(l, t)).fold(0.0, f32::max);
            let fits = widest <= room && lines.len() as f32 * size * leading <= beside;
            if fits || size < 28.0 || longest.is_none() {
                break (t, lines);
            }
            size *= 0.93;
        };
        let mut y = 96.0;
        for text in &title {
            let ink = palette.ink.faded(opacity);
            self.cv.text_in(x - 2.0, y, size * leading, text, t, ink);
            y += size * leading;
        }
        y += 16.0;
        for text in self.cv.setter.wrap(&book.author, T26, room).iter().take(2) {
            let height = if is_kannada(text) { 40.0 } else { 32.0 };
            self.cv.text_in(x, y, height, text, T26, palette.ink.faded(opacity));
            y += height;
        }
        let links = line - 20.0 - 88.0;
        if let Some(opening) = &book.card.opening {
            let t = Type::size(24.0);
            let height = if is_kannada(opening) { 42.0 } else { 34.0 };
            y += 44.0;
            let fit = ((links - 24.0 - y) / height).floor().max(0.0) as usize;
            let lines = self.cv.setter.wrap(opening, t, room.min(520.0));
            for (i, text) in lines.iter().take(fit).enumerate() {
                let is_cut = i + 1 == fit && lines.len() > fit;
                let text = if is_cut { format!("{text}…") } else { text.clone() };
                self.cv.text_in(x, y, height, &text, t, palette.quiet.faded(opacity));
                y += height;
            }
        }

        let ink = palette.ink.faded(opacity);
        let read = |from_start| Action::Read { book_id: id.to_string(), from_start };
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(x, links - 40.0, 32.0, &notice, T20, RED);
        }
        let place = book.is_being_read().then(|| self.place_of(index));
        // At the first page there is nothing to go back to.
        let place = place.filter(|p| !matches!(p, Some((1, _))));
        if let Some(place) = place {
            let words = place.map_or("Continue".into(), |(page, _)| format!("Continue on page {page}"));
            self.link((x, links, 44.0), &words, T26, ink, read(false));
            self.link((x, links + 44.0, 44.0), "Open at the beginning", T26, ink, read(true));
        } else {
            let is_read = book.progress.is_some() && !book.is_being_read();
            let words = if is_read { "Read again" } else { "Begin reading" };
            self.link((x, links + 44.0, 44.0), words, T26, ink, read(true));
        }

        let foot = line + 14.0;
        let mut left = EDGE;
        if book.own_cover.is_some() || book.chosen_cover.is_some() {
            let is_plain = matches!(book.cover, Cover::Plain(_));
            let (words, name) = match (is_plain, book.own_cover.is_some()) {
                (false, _) => ("Use a plain cover", "plain"),
                (true, true) => ("Use the cover it came with", "own"),
                (true, false) => ("Use your picture", "chosen"),
            };
            let action = Action::SetCover(id.to_string(), name.to_string());
            left += self.button((left, foot, 44.0), words, T20, palette.quiet, action) + 36.0;
        }
        let edit = Action::Go(Screen::Edit(id.to_string()));
        self.button((left, foot, 44.0), "Change details", T20, palette.quiet, edit);
        let mut right = w - EDGE;
        for (words, by) in [("Next", 1), ("Previous", -1)] {
            right -= self.text_width(words, T20);
            self.button((right, foot, 44.0), words, T20, palette.ink, Action::Step(by));
            right -= 36.0;
        }
        self.nav();
    }

    pub(crate) fn draw_all(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let found = self.lib.find(self.field_text(FieldId::Find));
        let has_cover = w >= 900.0;
        let x = if has_cover { (w * 0.528).round() } else { EDGE };
        let line = h - 120.0;

        // The list first, as it decides which cover is shown.
        let area = Rect::new(x, 146.0, w - x, h - 146.0);
        let heights: Vec<f32> = found.iter().map(|&i| self.row_height(i)).collect();
        let total: f32 = heights.iter().sum::<f32>() + 24.0;
        let at = self.scrolled(ScrollId::All, area, false, total - area.h);
        self.cv.push_clip(area);
        let mut y = area.y - at;
        for (&index, &height) in found.iter().zip(&heights) {
            let r = Rect::new(x, y, w - x - EDGE, height);
            y += height;
            if !self.cv.shows(&r) {
                continue;
            }
            let book = self.lib.books[index].clone();
            if self.is_under_mouse(&r) && !self.is_moving {
                self.current = Some(book.id.clone());
            }
            let is_current = self.current.as_ref() == Some(&book.id);
            let ink = if is_current { palette.ink } else { palette.quiet };
            let (t, small) = (Type::size(23.0), Type::size(19.0));
            let author = self.cv.setter.shorten(&book.author, small, r.w * 0.45);
            let author_width = self.text_width(&author, small);
            let title = self.cv.setter.shorten(&book.title, t, r.w - author_width - 24.0);
            let baseline = r.y + self.cv.setter.baseline(t, height);
            self.cv.text(x, baseline, &title, t, ink);
            self.cv.text(x + r.w - author_width, baseline, &author, small, ink);
            let cover = has_cover.then(|| self.look_at(index));
            let area = self.cv.clip().meet(&r);
            self.zones.push(Zone { area, action: Action::OpenBook(book.id), cover });
        }
        if found.is_empty() {
            let words = "No book or author by that name.";
            self.cv.text_in(x, area.y, 34.0, words, Type::size(23.0), palette.quiet);
        }
        self.cv.pop_clip();

        let search = Rect::new(x, 88.0, w - x - EDGE, 52.0);
        self.draw_field(FieldId::Find, search, T26, "Find a book or author");
        if has_cover {
            self.cv.rule(0.0, line, x, palette.ink);
            if let Some(index) = self.current.as_deref().and_then(|id| self.lib.index(id)) {
                let r = self.look_at(index);
                self.draw_cover(index, self.lib.books[index].cover, r, r);
                let id = self.lib.books[index].id.clone();
                self.zones.push(Zone { area: r, action: Action::OpenBook(id), cover: Some(r) });
                if let Some((page, pages)) = self.place_of(index) {
                    let words = format!("Page {page} of {pages}");
                    self.cv.text_in(EDGE, line + 14.0, 25.0, &words, T18, palette.quiet);
                }
            }
        }
        self.nav();
    }

    fn row_height(&self, index: usize) -> f32 {
        let book = &self.lib.books[index];
        if is_kannada(&book.title) || is_kannada(&book.author) { 42.0 } else { 34.0 }
    }

    /// Where the cover of a book is shown beside the list.
    fn look_at(&self, index: usize) -> Rect {
        let (line, room) = (self.cv.height - 120.0, self.cv.width * 0.528 - EDGE * 2.0);
        let ratio = self.lib.books[index].cover_ratio();
        let tall = (line - 104.0).min(room / ratio).max(60.0);
        Rect::new(EDGE, line - tall, tall * ratio, tall)
    }

    /// Scroll the list of all books so that one of them can be seen.
    pub(crate) fn show_in_list(&mut self, found: &[usize], at: usize) {
        let above: f32 = found[..at].iter().map(|&i| self.row_height(i)).sum();
        self.scroll_to(ScrollId::All, above - (self.cv.height - 146.0) * 0.5);
    }

    pub(crate) fn draw_add(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let line = h - 184.0;
        let words = if self.import.running > 0 { "Reading books" } else { "Put books here" };
        let mut size: f32 = 236.0;
        let whole = self.text_width(words, Type::size(size).tracked(-0.045));
        size = size.min(size * (w - EDGE * 2.0) / whole.max(1.0));
        let t = Type::size(size).tracked(-0.045);
        self.cv.text(EDGE - 6.0, line - size * 0.17, words, t, palette.ink);
        self.cv.rule(0.0, line, w, palette.ink);
        let top = line + 20.0;
        if self.import.running > 0 {
            let read = self.import.new.len() + self.import.known.len();
            if read > 0 {
                let words = format!("{} so far.", capital(&in_words(read)));
                self.cv.text_in(EDGE, top, 44.0, &words, T26, palette.quiet);
            }
        } else {
            let files = Action::Request(Request::PickFiles);
            let x = EDGE + 40.0 + self.link((EDGE, top, 44.0), "Choose files", T26, palette.ink, files);
            let folder = Action::Request(Request::PickFolder);
            let x = x + 40.0 + self.link((x, top, 44.0), "Choose a folder", T26, palette.ink, folder);
            if self.can_drop {
                let words = "Or drop EPUB files anywhere in this window.";
                let width = self.text_width(words, T20);
                if x + width < w - EDGE {
                    let left = w - EDGE - width;
                    self.cv.text_in(left, top, 44.0, words, T20, palette.quiet);
                }
            }
        }
        self.nav();
    }

    /// What the last import left out, in sentences.
    fn import_report(&self) -> Vec<String> {
        let import = &self.import;
        let mut report = Vec::new();
        let title = |id: &String| self.lib.get(id).map(|b| b.title.clone()).unwrap_or_default();
        match import.known.as_slice() {
            [] => {}
            [one] => {
                let has_notes = self.engine.list_highlights(one).is_ok_and(|h| !h.is_empty());
                let notes = if has_notes { ", with your notes" } else { "" };
                report.push(format!("{} was already here{notes}.", title(one)));
            }
            many => report.push(format!("{} were already here.", capital(&in_words(many.len())))),
        }
        match import.protected {
            0 => {}
            1 => report.push(
                "One book is copy protected. It can only be read in the app it was bought for.".into(),
            ),
            n => report.push(format!(
                "{} books are copy protected. They can only be read in the app they were bought for.",
                capital(&in_words(n))
            )),
        }
        match import.unreadable.as_slice() {
            [] => {}
            [one] => report.push(format!("{one} could not be read.")),
            many => report.push(format!("{} files could not be read.", capital(&in_words(many.len())))),
        }
        report
    }

    /// Books on no shelf yet, or those that were just put on one.
    fn arrivals(&self) -> Vec<usize> {
        if self.import.placed.is_some() {
            return self.import.new.iter().filter_map(|id| self.lib.index(id)).collect();
        }
        let is_new = |r: &Row| r.kind == ShelfKind::New;
        self.lib.rows().into_iter().find(is_new).map(|r| r.books).unwrap_or_default()
    }

    pub(crate) fn draw_arrivals(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let books = self.arrivals();
        if self.import.placed.is_none() && self.import.running == 0 {
            // Everything on the shelf is put away together, however long ago it came.
            self.import.new = books.iter().map(|&i| self.lib.books[i].id.clone()).collect();
        }
        let report = self.import_report();
        if books.is_empty() && report.is_empty() {
            return self.go_and_draw(Screen::Shelves);
        }
        let line = h - 300.0;
        let tall = (h * 330.0 / 900.0).clamp(140.0, (line - NAV).max(140.0));
        let is_naming = self.field == Some(FieldId::ShelfName);
        let typed = self.field_text(FieldId::ShelfName).to_string();
        let name = match &self.import.placed {
            _ if is_naming && typed.is_empty() => "Name it".to_string(),
            _ if is_naming => typed,
            Some((_, name)) => name.clone(),
            None => "New".into(),
        };
        let t = Type::size(150.0).tracked(-0.04);
        let name_width = (self.text_width(&name, t) + 12.0).max(270.0);
        let ratio = |app: &App, i: usize| app.lib.books[i].cover_ratio();
        let widths: f32 = books.iter().map(|&i| ratio(self, i) * tall + 36.0).sum();
        let area = Rect::new(0.0, NAV, w, line - NAV + 160.0);
        let total = EDGE * 2.0 + name_width + widths;
        let at = self.scrolled(ScrollId::Arrivals, area, false, total - w);
        self.cv.rule(0.0, line, w, palette.ink);
        let x = EDGE - at;
        let baseline = line - lift(&name, 150.0).max(150.0 * 0.05);
        if is_naming {
            let top = baseline - self.cv.setter.baseline(t, 178.0);
            let area = Rect::new(x - 4.0, top, name_width, 178.0);
            self.draw_field(FieldId::ShelfName, area, t, "Name it");
        } else {
            self.cv.text(x - 4.0, baseline, &name, t, palette.ink);
        }
        let mut y = line + 14.0;
        for sentence in report {
            for text in self.cv.setter.wrap(&sentence, T18, 258.0) {
                self.cv.text_in(x, y, 24.0, &text, T18, palette.quiet);
                y += 24.0;
            }
            y += 10.0;
        }
        let mut x = x + name_width + 36.0;
        for &index in &books {
            let width = ratio(self, index) * tall;
            let r = Rect::new(x, line - tall, width, tall);
            if self.cv.shows(&Rect::new(x, NAV, width, h)) {
                let below = self.draw_standing(index, r, T20, T18);
                let id = self.lib.books[index].id.clone();
                if let Some(zone) = self.zones.last_mut() {
                    zone.action = Action::Read { book_id: id.clone(), from_start: false };
                }
                self.button((x, below, 32.0), "Edit", T18, palette.quiet, Action::Go(Screen::Edit(id)));
            }
            x += width + 36.0;
        }
        if !books.is_empty() {
            self.draw_choices(h - 100.0, books.len(), is_naming);
        }
        self.nav();
    }

    /// The quiet row at the foot for putting the new books on a shelf. They can be read without.
    fn draw_choices(&mut self, top: f32, count: usize, is_naming: bool) {
        let palette = self.palette();
        let w = self.cv.width;
        if is_naming {
            let width = self.link((EDGE, top, 60.0), "Keep this shelf", T26, palette.ink, Action::KeepShelf);
            let x = EDGE + width + 34.0;
            self.button((x, top, 60.0), "Cancel", T26, palette.quiet, Action::CancelShelf);
            return;
        }
        if let Some((_, name)) = self.import.placed.clone() {
            let who = match count {
                1 => "It is".into(),
                2 => "Both are".into(),
                _ => format!("All {} are", in_words(count)),
            };
            let words = format!("{who} on {name}.");
            let x = EDGE + self.cv.text_in(EDGE, top, 60.0, &words, T26, palette.ink) + 34.0;
            self.link((x, top, 60.0), "Undo", T26, palette.ink, Action::UndoPut);
            return;
        }
        let ask = match count {
            1 => "Put it on".into(),
            2 => "Put both on".into(),
            _ => format!("Put all {} on", in_words(count)),
        };
        let asked = self.cv.text_in(EDGE, top, 60.0, &ask, T20, palette.quiet);
        let shelves: Vec<(String, Action)> = self
            .lib
            .shelves
            .iter()
            .map(|s| (s.name.clone(), Action::PutOn(s.id.clone())))
            .chain([("A new shelf".to_string(), Action::NameShelf)])
            .collect();
        let start = EDGE + asked + 22.0;
        let area = Rect::new(start - 6.0, top, w - start, 60.0);
        let total: f32 = shelves.iter().map(|(name, _)| self.text_width(name, T20) + 26.0).sum();
        let at = self.scrolled(ScrollId::Choices, area, false, total + EDGE - area.w);
        self.cv.push_clip(area);
        let mut x = start - at;
        for (name, action) in shelves {
            let width = self.text_width(&name, T20);
            if self.is_under_mouse(&Rect::new(x, top, width, 60.0)) {
                self.link((x, top, 60.0), &name, T20, palette.ink, action);
            } else {
                self.button((x, top, 60.0), &name, T20, palette.ink, action);
            }
            x += width + 26.0;
        }
        self.cv.pop_clip();
    }

    pub(crate) fn draw_edit(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(index) = self.lib.index(id) else { return self.go_and_draw(Screen::Shelves) };
        let book = self.lib.books[index].clone();
        let line = h - 120.0;
        self.cv.rule(0.0, line, w, palette.ink);
        let tall = (line - 104.0).min((w - 640.0).max(160.0) / book.cover_ratio());
        let hero = Rect::new(EDGE, line - tall, tall * book.cover_ratio(), tall);
        self.draw_cover(index, book.cover, hero, hero);

        let x = EDGE * 2.0 + hero.w;
        let room = w - x - EDGE;
        let natural = self.text_width(self.field_text(FieldId::Title), Type::size(90.0).tracked(-0.025));
        let size = (90.0 * room / natural.max(1.0)).clamp(36.0, 90.0);
        let title = Type::size(size).tracked(-0.025);
        self.draw_field(FieldId::Title, Rect::new(x, 92.0, room, 112.0), title, "Title");
        let author = Type::size(32.0);
        self.draw_field(FieldId::Author, Rect::new(x, 216.0, room, 52.0), author, "Author");

        // In a low window everything below the names moves up.
        let gap = ((line - 780.0).min(0.0) * 0.5).max(-60.0);
        let mut y = 336.0 + gap;
        self.cv.text_in(x, y, 28.0, "Cover", T20, palette.quiet);
        y += 40.0;
        let mut covers = Vec::new();
        covers.extend(book.own_cover.map(|r| (Cover::Own, r)));
        covers.extend(book.chosen_cover.map(|r| (Cover::Chosen, r)));
        covers.extend((0..PLAIN.len()).map(|i| (Cover::Plain(i), PLAIN_RATIO)));
        let across: f32 = covers.iter().map(|(_, r)| r * 96.0 + 16.0).sum::<f32>() - 16.0;
        let small = (96.0 * room / across).min(96.0);
        let mut left = x;
        for (cover, ratio) in covers {
            let r = Rect::new(left, y + 96.0 - small, small * ratio, small);
            self.draw_cover(index, cover, r, r);
            if cover == book.cover {
                self.cv.fill(Rect::new(r.x, y + 103.0, r.w, 2.0), palette.ink);
            }
            let around = Rect::new(r.x, r.y, r.w, r.h + 9.0);
            self.zone(around, Action::SetCover(id.to_string(), cover.name().to_string()));
            left += r.w + 16.0 * small / 96.0;
        }
        y += 118.0;
        let pick = Action::Request(Request::PickPicture(id.to_string()));
        self.link((x, y, 44.0), "Choose a picture", T20, palette.ink, pick);

        y += 90.0 + gap * 0.5;
        self.cv.text_in(x, y, 28.0, "Shelf", T20, palette.quiet);
        y += 28.0;
        let t = Type::size(30.0);
        let move_to = |shelf_id: Option<&String>| Action::MoveTo {
            book_id: id.to_string(),
            shelf_id: shelf_id.cloned(),
        };
        if self.field == Some(FieldId::ShelfName) {
            let area = Rect::new(x, y, room * 0.6, 56.0);
            self.draw_field(FieldId::ShelfName, area, t, "Name it");
            let after = x + room * 0.6 + 24.0;
            self.link((after, y, 56.0), "Keep", T20, palette.ink, Action::KeepShelf);
        } else {
            let mut shelves = vec![("New".to_string(), None)];
            shelves.extend(self.lib.shelves.iter().map(|s| (s.name.clone(), Some(s.id.clone()))));
            let mut left = x;
            for (name, shelf_id) in shelves {
                let width = self.text_width(&name, t);
                if left > x && left + width > x + room {
                    left = x;
                    y += 46.0;
                }
                let action = move_to(shelf_id.as_ref());
                if book.card.shelf_id == shelf_id {
                    self.link((left, y, 56.0), &name, t, palette.ink, action);
                } else {
                    self.button((left, y, 56.0), &name, t, palette.quiet, action);
                }
                left += width + 30.0;
            }
            let width = self.text_width("A new shelf", t);
            if left + width > x + room {
                left = x;
                y += 46.0;
            }
            self.button((left, y, 56.0), "A new shelf", t, palette.quiet, Action::NameShelf);
        }

        let foot = line + 14.0;
        let back = if self.import.new.iter().any(|n| n == id) && self.import.new.len() > 1 {
            Screen::Arrivals
        } else {
            Screen::Book(id.to_string())
        };
        self.link((x, foot, 44.0), "Done", T26, palette.ink, Action::Go(back));
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(x + 90.0, foot, 44.0, &notice, T20, RED);
        }
        let words = "Remove from Kruthi";
        let right = w - EDGE - self.text_width(words, T20);
        self.button((right, foot, 44.0), words, T20, RED, Action::Remove(id.to_string()));
        self.nav();
    }

    pub(crate) fn draw_removed(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let line = h - 120.0;
        self.cv.rule(0.0, line, w, palette.ink);
        let tall = (line - 104.0).min((w - 640.0).max(160.0) / PLAIN_RATIO);
        let empty = Rect::new(EDGE, line - tall, tall * PLAIN_RATIO, tall);
        self.cv.outline(empty, Ink::new(0xc3c7cc));
        self.cv.rule(0.0, line, w, palette.ink);
        let x = EDGE * 2.0 + empty.w;
        let room = (w - x - EDGE).min(640.0);
        let title = self.lib.get(id).map(|b| b.title.clone()).unwrap_or_default();
        let t = Type::size(68.0).tracked(-0.025);
        let leading = if is_kannada(&title) { 94.0 } else { 68.0 * HEADING };
        let mut y = 96.0;
        for text in self.cv.setter.wrap_evenly(&title, t, room).iter().take(4) {
            self.cv.text_in(x, y, leading, text, t, palette.ink);
            y += leading;
        }
        y += 36.0;
        let words = self.notice.clone().unwrap_or_else(|| {
            "Removed. Your notes and your place are kept, and come back with the book if you add it again."
                .into()
        });
        for text in self.cv.setter.wrap(&words, T26, room) {
            self.cv.text_in(x, y, 36.0, &text, T26, palette.ink);
            y += 36.0;
        }
        let undo = Action::Restore(id.to_string());
        self.link((x, line - 54.0, 44.0), "Undo", T26, palette.ink, undo);
        self.button((x, line + 14.0, 44.0), "Done", T20, palette.ink, Action::Go(Screen::Shelves));
        self.nav();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cover_lands_where_it_should() {
        assert!(ease(0.0) < 0.001);
        assert!(ease(1.0) > 0.999);
        assert!(ease(0.3) > 0.6);
    }

    #[test]
    fn small_numbers_are_written_out() {
        assert_eq!(capital(&in_words(5)), "Five");
        assert_eq!(in_words(31), "31");
    }
}
