//! Shelves, one book, all books, and adding and correcting books.
//!
//! Measurements are those of the design, for a window of 1440 by 900, and give way in
//! smaller and larger ones.

use std::time::Duration;

use crate::app::{Action, App, FieldId, Request, Screen, ScrollId, Zone, COVER_EDGE, EDGE};
use crate::canvas::{is_kannada, Ink, Rect, Type};
use crate::covers::{Cover, PLAIN, PLAIN_RATIO};
use crate::library::{place_words, Row, ShelfKind};
use crate::looks::letters_on;
use crate::settings::{Finished, Paper};

mod phone;

const RED: Ink = Paper::White.palette().red;

const SMALL: Type = Type::size(14.0);
const BODY: Type = Type::size(15.0);
const LARGE: Type = Type::size(18.0);
/// Names of shelves, and of whole pages.
const NAME: Type = Type::size(20.0);
const TITLE: Type = Type::size(32.0);
/// From the top of a row to its books.
const HEAD: f32 = 44.0;
/// How thick the line under a book is, as far as it has been read.
const READ: f32 = 4.0;

/// How the spines of finished books are made.
#[derive(Debug, Clone, Copy)]
struct Spines {
    /// Width of a usual cover, which the heights come from.
    cover: f32,
    /// How many pages make a spine one wider.
    pages: f32,
    letters: Type,
    /// Above and below the words.
    space: f32,
}

const SPINES: Spines = Spines { cover: 128.0, pages: 16.0, letters: Type::size(12.0), space: 12.0 };

impl Spines {
    /// The tallest that a book can be.
    fn room(&self) -> f32 {
        self.cover * 1.6
    }

    fn height(&self, cover_ratio: f32) -> f32 {
        (self.cover / cover_ratio).clamp(self.cover * 1.17, self.room()).round()
    }

    fn width(&self, pages: f32) -> f32 {
        (14.0 + pages / self.pages).clamp(20.0, 84.0).round()
    }
}

fn count_words(count: usize) -> String {
    if count == 1 { "1 book".into() } else { format!("{count} books") }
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

pub(super) fn elsewhere_words(reading: usize, finished: usize) -> Option<String> {
    let verb = |n| if n == 1 { "is" } else { "are" };
    match (reading, finished) {
        (0, 0) => None,
        (r, 0) => Some(format!("{} from this shelf {} in Reading.", capital(&count_words(r)), verb(r))),
        (0, f) => Some(format!("{} from this shelf {} in Finished.", capital(&count_words(f)), verb(f))),
        (r, f) => Some(format!(
            "{} from this shelf {} in Reading, and {} in Finished.",
            capital(&count_words(r)),
            verb(r),
            count_words(f),
        )),
    }
}

pub(super) fn removed_shelf_words(name: &str, had_books: bool) -> String {
    if had_books {
        format!("{name} was removed. Its books stay here.")
    } else {
        format!("{name} was removed.")
    }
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
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let rows = self.lib.rows();
        let tall = |app: &App, i: usize, row: &Row| match i {
            _ if app.shows_spines(row) => SPINES.room(),
            0 => 252.0,
            _ => 172.0,
        };
        // Below the books are two lines for the title, and one for the place in the book.
        let below = |row: &Row| if row.kind == ShelfKind::Now { 72.0 } else { 52.0 };
        let height = |app: &App, i: usize, row: &Row| HEAD + tall(app, i, row) + below(row) + 28.0;
        let is_naming = self.field == Some(FieldId::ShelfName);
        let banner = if self.removed_shelf.is_some() { 44.0 } else { 0.0 };
        let foot = if is_naming { 120.0 } else { 68.0 };
        let rows_h: f32 = rows.iter().enumerate().map(|(i, r)| height(self, i, r)).sum();
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let total: f32 = 16.0 + banner + rows_h + foot + below;
        let nav_top = self.nav_top();
        let page = Rect::new(0.0, nav_top, w, (h - nav_top).max(0.0));
        let mut at = self.scrolled(ScrollId::Shelves, page, false, total - page.h);
        if is_naming && self.phone.insets.keyboard > 0.0 {
            let needed = (16.0 + banner + rows_h + foot - (page.h - self.phone.insets.keyboard)).max(0.0);
            if at < needed {
                at = needed;
                self.scroll_from(ScrollId::Shelves, at);
            }
        }
        self.cv.push_clip(page);
        let mut y = nav_top + 16.0 - at;
        if let Some(removed) = self.removed_shelf.clone() {
            let words = removed_shelf_words(&removed.name, !removed.books.is_empty());
            let shown = self.cv.setter.shorten(&words, BODY, (w - 2.0 * EDGE - 80.0).max(80.0));
            let width = self.cv.text_in(EDGE, y - 4.0, 36.0, &shown, BODY, palette.quiet);
            self.link((EDGE + width + 20.0, y - 4.0, 36.0), "Undo", BODY, palette.ink, Action::UndoRemoveShelf);
            y += banner;
        }
        for (i, row) in rows.iter().enumerate() {
            let area = Rect::new(0.0, y, w, height(self, i, row));
            if self.cv.shows(&area) {
                self.draw_row(row, area, tall(self, i, row));
            }
            y += area.h;
        }
        if is_naming {
            let field_w = (w - 2.0 * EDGE).clamp(120.0, 420.0);
            self.draw_field(FieldId::ShelfName, Rect::new(EDGE, y, field_w, 40.0), NAME, "Name it");
            let keep = self.link((EDGE, y + 42.0, 40.0), "Keep this shelf", BODY, palette.ink, Action::KeepShelf);
            self.button((EDGE + keep + 28.0, y + 42.0, 40.0), "Cancel", BODY, palette.quiet, Action::CancelShelf);
            if let Some(notice) = self.notice.clone() {
                self.cv.text_in(EDGE, y + 82.0, 28.0, &notice, SMALL, RED);
            }
        } else {
            self.button((EDGE, y + 4.0, 44.0), "New shelf", BODY, palette.quiet, Action::NameShelf);
            if let Some(notice) = self.notice.clone() {
                self.cv.text_in(EDGE, y + 44.0, 28.0, &notice, SMALL, RED);
            }
        }
        self.cv.pop_clip();
        self.nav();
    }

    /// Whether a row is drawn with [`Self::draw_spines`].
    fn shows_spines(&self, row: &Row) -> bool {
        row.kind == ShelfKind::Finished && self.settings.finished == Finished::Spines
    }

    fn draw_row(&mut self, row: &Row, area: Rect, tall: f32) {
        let palette = self.palette();
        let name = self.cv.setter.shorten(&row.name, NAME, area.w - 2.0 * EDGE - 100.0);
        let width = self.cv.text_in(EDGE, area.y, 28.0, &name, NAME, palette.ink);
        let count = count_words(row.books.len());
        let x = EDGE + width + 12.0;
        let width = x + self.cv.text(x, area.y + self.cv.setter.baseline(NAME, 28.0), &count, SMALL, palette.quiet);
        let screen = match &row.kind {
            ShelfKind::New => Screen::Arrivals,
            kind => Screen::Shelf(kind.clone()),
        };
        self.zone(Rect::new(EDGE - 6.0, area.y - 8.0, width - EDGE + 12.0, 44.0), Action::Go(screen));

        let line = area.y + HEAD + tall;
        self.cv.rule(0.0, line, area.w, palette.line);
        let books = Rect::new(0.0, area.y + HEAD, area.w, area.h - HEAD);
        if self.shows_spines(row) {
            return self.draw_spines(row, books, line, EDGE, SPINES);
        }
        let gap = if row.kind == ShelfKind::Now { 56.0 } else { 44.0 };
        let widths = row.books.iter().map(|&i| self.lib.books[i].cover_ratio() * tall + gap);
        let total = 2.0 * EDGE - gap + widths.sum::<f32>();
        let at = self.scrolled(ScrollId::Row(row.kind.clone()), books, true, total - area.w);
        let mut x = EDGE - at;
        for &index in &row.books {
            let width = self.lib.books[index].cover_ratio() * tall;
            if self.cv.shows(&Rect::new(x, area.y, width, area.h)) {
                self.draw_standing(index, Rect::new(x, line - tall, width, tall), false);
            }
            x += width + gap;
        }
    }

    /// Finished books, seen from the side: as thick as they are long, in the colours of their
    /// covers. One of them can be turned round.
    fn draw_spines(&mut self, row: &Row, area: Rect, line: f32, edge: f32, spines: Spines) {
        let palette = self.palette();
        let is_turned = |app: &App, i: usize| app.turned.as_ref() == Some(&app.lib.books[i].id);
        let sizes: Vec<(f32, f32)> = row
            .books
            .iter()
            .map(|&i| {
                let book = &self.lib.books[i];
                let tall = spines.height(book.cover_ratio());
                // Beside a cover there is some room, so that it stands apart.
                let cover = tall * book.cover_ratio() + 28.0;
                (if is_turned(self, i) { cover } else { spines.width(self.looks.pages(book)) }, tall)
            })
            .collect();
        let total = 2.0 * edge + sizes.iter().map(|(width, _)| width + 2.0).sum::<f32>();
        let at = self.scrolled(ScrollId::Row(row.kind.clone()), area, true, total - area.w);
        let mut x = edge - at;
        for (&index, &(width, tall)) in row.books.iter().zip(&sizes) {
            let r = Rect::new(x, line - tall, width, tall);
            x += width + 2.0;
            if is_turned(self, index) {
                let cover = Rect::new(r.x + 14.0, r.y, r.w - 28.0, r.h);
                let book = self.lib.books[index].clone();
                self.draw_cover(index, book.cover, cover, cover);
                let room = (area.w - cover.x - edge).max(cover.w);
                for (i, (words, ink)) in
                    [(&book.title, palette.ink), (&book.author, palette.quiet)].into_iter().enumerate()
                {
                    let words = self.cv.setter.shorten(words, SMALL, room);
                    let top = line + 12.0 + i as f32 * 21.0;
                    self.cv.text_in(cover.x, top, 21.0, &words, SMALL, ink);
                }
                let area = self.cv.clip().meet(&cover);
                self.zones.push(Zone { said: self.cv.said_so_far(), area, action: Action::OpenBook(book.id), cover: Some(cover) });
            } else if self.cv.shows(&r) {
                self.look_into(index);
                self.draw_spine(index, r, spines);
            }
        }
    }

    fn draw_spine(&mut self, index: usize, r: Rect, spines: Spines) {
        let book = self.lib.books[index].clone();
        let ground = self.looks.colour(&book).unwrap_or(Ink::new(0xd5d7da));
        let ink = letters_on(ground);
        self.cv.fill(r, ground);
        self.cv.outline(r, COVER_EDGE);
        let (t, room) = (spines.letters, r.h - 2.0 * spines.space);
        let middle = r.x + r.w * 0.5;
        let title = self.cv.setter.shorten(book.short_title(), t, room);
        self.cv.text_down(middle, r.y + spines.space, &title, t, ink);
        // The author stands at the foot, if there is room for all of the name.
        let author = self.text_width(&book.author, t);
        if self.text_width(&title, t) + 16.0 + author <= room {
            self.cv.text_down(middle, r.y + r.h - spines.space - author, &book.author, t, ink);
        }
        self.zone(r, Action::TurnRound(book.id));
    }

    /// The line under a book that is being read, as thick as far as it has been read.
    fn draw_part_read(&mut self, index: usize, r: Rect) {
        let book = &self.lib.books[index];
        if book.is_being_read() {
            // The very beginning can be seen too.
            let width = (r.w * book.part_read()).max(2.0);
            let ink = self.line_colour(index);
            self.cv.fill(Rect::new(r.x, r.y + r.h, width, READ), ink);
        }
    }

    /// A book on a shelf, with its title below the line. Returns where the words end.
    fn draw_standing(&mut self, index: usize, r: Rect, has_author: bool) -> f32 {
        let palette = self.palette();
        let book = self.lib.books[index].clone();
        self.draw_cover(index, book.cover, r, r);
        self.draw_part_read(index, r);
        let leading = if is_kannada(&book.title) { 22.0 } else { 19.0 };
        let mut y = r.y + r.h + 14.0;
        let lines = self.cv.setter.wrap(book.short_title(), SMALL, r.w);
        for (i, line) in lines.iter().take(2).enumerate() {
            let is_cut = i == 1 && lines.len() > 2;
            let line = if is_cut { format!("{line}…") } else { line.clone() };
            let line = self.cv.setter.shorten(&line, SMALL, r.w);
            self.cv.text_in(r.x, y, leading, &line, SMALL, palette.ink);
            y += leading;
        }
        let place = if book.is_being_read() { self.place_of(index) } else { None };
        let words = match place {
            Some((page, pages)) => place_words(page, pages, &book.title),
            None if has_author => book.author.clone(),
            None => String::new(),
        };
        if !words.is_empty() {
            let words = self.cv.setter.shorten(&words, SMALL, r.w);
            self.cv.text_in(r.x, y, leading, &words, SMALL, palette.quiet);
            y += leading;
        }
        let area = self.cv.clip().meet(&Rect::new(r.x, r.y, r.w, (y - r.y).max(r.h)));
        self.zones.push(Zone { said: self.cv.said_so_far(), area, action: Action::OpenBook(book.id), cover: Some(r) });
        y
    }

    /// Every book of one shelf, with its cover, in as many rows as they need.
    pub(crate) fn draw_shelf(&mut self, kind: &ShelfKind) {
        const TALL: f32 = 232.0;
        const GAP: f32 = 48.0;
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let Some(row) = self.lib.rows().into_iter().find(|r| r.kind == *kind) else {
            // The last book on it was moved away.
            return self.go_and_draw(Screen::Shelves);
        };
        let named_id = match &row.kind {
            ShelfKind::Named(id) => Some(id.clone()),
            _ => None,
        };
        let is_naming = named_id.is_some() && self.field == Some(FieldId::ShelfName);
        let elsewhere = named_id.as_deref().and_then(|id| {
            let (reading, finished) = self.lib.elsewhere_on(id);
            elsewhere_words(reading, finished)
        });
        let note = self
            .notice
            .clone()
            .map(|words| (words, RED))
            .or_else(|| elsewhere.map(|words| (words, palette.quiet)));
        let start_y = match (named_id.is_some(), note.is_some()) {
            (false, false) => 92.0,
            (false, true) => 122.0,
            (true, false) => 124.0,
            (true, true) => 156.0,
        };
        let mut places = Vec::new();
        let (mut x, mut y) = (EDGE, start_y);
        for &index in &row.books {
            let width = self.lib.books[index].cover_ratio() * TALL;
            if x > EDGE && x + width > w - EDGE {
                (x, y) = (EDGE, y + TALL + 116.0);
            }
            places.push((index, Rect::new(x, y, width, TALL)));
            x += width + GAP;
        }
        let nav_top = self.nav_top();
        let area = Rect::new(0.0, nav_top, w, (h - nav_top).max(0.0));
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let total = (if places.is_empty() { start_y + 40.0 } else { y + TALL + 116.0 }) + below;
        let at = self.scrolled(ScrollId::Shelf(kind.clone()), area, false, total - area.h);
        self.cv.push_clip(area);
        let top = nav_top - at;
        if is_naming {
            let room = (w - 2.0 * EDGE).max(120.0);
            self.draw_field(FieldId::ShelfName, Rect::new(EDGE, top + 16.0, room, 48.0), TITLE, "Name it");
        } else {
            let name = self.cv.setter.shorten(&row.name, TITLE, w - 2.0 * EDGE - 100.0);
            let width = self.cv.text_in(EDGE, top + 16.0, 48.0, &name, TITLE, palette.ink);
            let baseline = top + 16.0 + self.cv.setter.baseline(TITLE, 48.0);
            let count = count_words(row.books.len());
            self.cv.text(EDGE + width + 16.0, baseline, &count, SMALL, palette.quiet);
        }
        if let Some(id) = named_id {
            if is_naming {
                let keep = self.link((EDGE, top + 68.0, 40.0), "Keep", BODY, palette.ink, Action::KeepShelf);
                self.button((EDGE + keep + 28.0, top + 68.0, 40.0), "Cancel", BODY, palette.quiet, Action::CancelShelf);
            } else {
                let rename = self.button((EDGE, top + 68.0, 40.0), "Rename", BODY, palette.quiet, Action::NameShelf);
                let x = EDGE + rename + 28.0;
                self.button((x, top + 68.0, 40.0), "Remove this shelf", BODY, palette.quiet, Action::RemoveShelf(id));
            }
            if let Some((words, ink)) = note {
                self.cv.text_in(EDGE, top + 108.0, 32.0, &words, BODY, ink);
            }
        } else if let Some((words, ink)) = note {
            self.cv.text_in(EDGE, top + 70.0, 32.0, &words, BODY, ink);
        }
        for (index, r) in places {
            let r = Rect::new(r.x, r.y + top, r.w, r.h);
            if self.cv.shows(&Rect::new(r.x, r.y, r.w, r.h + 100.0)) {
                self.draw_standing(index, r, true);
            }
        }
        self.cv.pop_clip();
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
        let nav_top = self.nav_top();
        let line = h - 120.0 - self.phone.insets.bottom;
        // Room for the words beside the cover comes first in a narrow window.
        let tall = (line - (nav_top + 20.0)).min((w - EDGE * 3.0 - 300.0).max(160.0) / book.cover_ratio());
        let settled = Rect::new(EDGE, line - tall, tall * book.cover_ratio(), tall);
        self.cv.rule(0.0, line, w, palette.line);
        self.draw_part_read(index, settled);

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
        if self.growth.is_none() {
            let from_start = !book.is_being_read();
            self.zone(settled, Action::Read { book_id: id.to_string(), from_start });
        }

        let x = EDGE * 2.0 + settled.w;
        let room = (w - x - EDGE).min(620.0);
        let kannada = is_kannada(&book.title);
        let leading = if kannada { 1.4 } else { 1.14 };
        let has_words = !book.title.trim().is_empty();
        let mut size: f32 = if book.title.chars().count() > 40 { 36.0 } else { 44.0 };
        // The author, the opening words and the links need about this much.
        let beside = (line - (nav_top + 20.0) - 330.0).max(80.0);
        let (t, title) = loop {
            let t = Type::size(size).tracked(-0.01);
            let lines = self.cv.setter.wrap_evenly(&book.title, t, room);
            let widest = lines.iter().map(|l| self.text_width(l, t)).fold(0.0, f32::max);
            let fits = widest <= room && lines.len() as f32 * size * leading <= beside;
            if fits || size < 20.0 || !has_words {
                break (t, lines);
            }
            size *= 0.93;
        };
        let mut y = nav_top + 12.0;
        for text in &title {
            let ink = palette.ink.faded(opacity);
            self.cv.text_in(x - 2.0, y, size * leading, text, t, ink);
            y += size * leading;
        }
        y += 16.0;
        let author_lines = self.cv.setter.wrap(&book.author, LARGE, room);
        for (i, text) in author_lines.iter().take(2).enumerate() {
            let is_cut = i == 1 && author_lines.len() > 2;
            let shown = if is_cut {
                self.cv.setter.shorten(&format!("{text}…"), LARGE, room)
            } else {
                text.clone()
            };
            let height = if is_kannada(&shown) { 30.0 } else { 26.0 };
            self.cv.text_in(x, y, height, &shown, LARGE, palette.quiet.faded(opacity));
            y += height;
        }
        let links = line - 20.0 - 88.0;
        if let Some(opening) = &book.card.opening {
            let t = Type::page(22.0);
            let height = if is_kannada(opening) { 40.0 } else { 32.0 };
            y += 44.0;
            let fit = ((links - 24.0 - y) / height).floor().max(0.0) as usize;
            let lines = self.cv.setter.wrap(opening, t, room.min(520.0));
            for (i, text) in lines.iter().take(fit).enumerate() {
                let is_cut = i + 1 == fit && lines.len() > fit;
                let text = if is_cut { format!("{text}…") } else { text.clone() };
                self.cv.text_in(x, y, height, &text, t, palette.ink.faded(opacity));
                y += height;
            }
        }

        let ink = palette.ink.faded(opacity);
        let read = |from_start| Action::Read { book_id: id.to_string(), from_start };
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(x, links - 40.0, 32.0, &notice, BODY, RED);
        }
        let place = book.is_being_read().then(|| self.place_of(index));
        // At the first page there is nothing to go back to.
        let place = place.filter(|p| !matches!(p, Some((1, _))));
        if let Some(place) = place {
            let words = place.map_or("Continue".into(), |(page, _)| format!("Continue on page {page}"));
            self.link((x, links, 44.0), &words, LARGE, ink, read(false));
            self.link((x, links + 44.0, 44.0), "Open at the beginning", LARGE, ink, read(true));
        } else {
            let words = if book.is_finished() { "Read again" } else { "Begin reading" };
            self.link((x, links + 44.0, 44.0), words, LARGE, ink, read(true));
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
            left += self.button((left, foot, 44.0), words, SMALL, palette.quiet, action) + 32.0;
        }
        let edit = Action::Go(Screen::Edit(id.to_string()));
        left += self.button((left, foot, 44.0), "Change details", SMALL, palette.quiet, edit) + 32.0;
        if book.is_being_read() {
            let finish = Action::MarkFinished(id.to_string());
            self.button((left, foot, 44.0), "Mark as finished", SMALL, palette.quiet, finish);
        }
        let mut right = w - EDGE;
        for (words, by) in [("Next", 1), ("Previous", -1)] {
            right -= self.text_width(words, SMALL);
            self.button((right, foot, 44.0), words, SMALL, palette.ink, Action::Step(by));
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
        let nav_top = self.nav_top();
        let list_top = nav_top + 62.0;
        let below = self.phone.insets.keyboard.max(self.phone.insets.bottom);
        let line = h - 120.0 - self.phone.insets.bottom;

        // The list first, as it decides which cover is shown.
        let area = Rect::new(x, list_top, w - x, (h - list_top).max(0.0));
        let heights: Vec<f32> = found.iter().map(|&i| self.row_height(i)).collect();
        let total: f32 = heights.iter().sum::<f32>() + 24.0 + below;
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
            let (t, small) = (Type::size(16.0), SMALL);
            let status = if !has_cover {
                if book.is_finished() {
                    Some(if book.is_kannada { "ಮುಗಿದಿದೆ".into() } else { "Finished".into() })
                } else if book.is_being_read() {
                    self.place_of(index).map(|(p, ps)| place_words(p, ps, &book.title))
                } else {
                    None
                }
            } else {
                None
            };
            let right_text = match (status, book.author.is_empty()) {
                (Some(s), true) => s,
                (Some(s), false) => format!("{} · {s}", book.author),
                (None, _) => book.author.clone(),
            };
            let author = self.cv.setter.shorten(&right_text, small, r.w * 0.48);
            let author_width = self.text_width(&author, small);
            let title = self.cv.setter.shorten(&book.title, t, r.w - author_width - 24.0);
            let baseline = r.y + self.cv.setter.baseline(t, height);
            self.cv.text(x, baseline, &title, t, ink);
            self.cv.text(x + r.w - author_width, baseline, &author, small, ink);
            let cover = has_cover.then(|| self.look_at(index));
            let area = self.cv.clip().meet(&r);
            self.zones.push(Zone { said: self.cv.said_so_far(), area, action: Action::OpenBook(book.id), cover });
        }
        if found.is_empty() {
            let words = "No book or author by that name.";
            self.cv.text_in(x, area.y, 34.0, words, BODY, palette.quiet);
        }
        self.cv.pop_clip();

        let search = Rect::new(x, nav_top + 4.0, w - x - EDGE, 52.0);
        self.draw_field(FieldId::Find, search, Type::size(22.0), "Find a book or author");
        if has_cover {
            self.cv.rule(0.0, line, x - 32.0, palette.line);
            if let Some(index) = self.current.as_deref().and_then(|id| self.lib.index(id)) {
                let r = self.look_at(index);
                self.draw_cover(index, self.lib.books[index].cover, r, r);
                self.draw_part_read(index, r);
                let id = self.lib.books[index].id.clone();
                self.zones.push(Zone { said: self.cv.said_so_far(), area: r, action: Action::OpenBook(id), cover: Some(r) });
                let status = if self.lib.books[index].is_finished() {
                    Some(if self.lib.books[index].is_kannada {
                        "ಮುಗಿದಿದೆ".into()
                    } else {
                        "Finished".into()
                    })
                } else {
                    self.place_of(index)
                        .map(|(page, pages)| place_words(page, pages, &self.lib.books[index].title))
                };
                if let Some(words) = status {
                    self.cv.text_in(EDGE, line + 14.0, 25.0, &words, SMALL, palette.quiet);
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
        let line = self.cv.height - 120.0 - self.phone.insets.bottom;
        let room = self.cv.width * 0.528 - EDGE * 2.0;
        let ratio = self.lib.books[index].cover_ratio();
        let tall = (line - (self.nav_top() + 20.0)).min(room / ratio).max(60.0);
        Rect::new(EDGE, line - tall, tall * ratio, tall)
    }

    /// Scroll the list of all books so that one of them can be seen.
    pub(crate) fn show_in_list(&mut self, found: &[usize], at: usize) {
        let above: f32 = found[..at].iter().map(|&i| self.row_height(i)).sum();
        let list_top = self.nav_top() + 62.0;
        self.scroll_to(ScrollId::All, above - (self.cv.height - list_top) * 0.5);
    }

    pub(crate) fn draw_add(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let line = h - 184.0 - self.phone.insets.bottom;
        let words = if self.import.running > 0 { "Reading books" } else { "Put books here" };
        self.cv.text_in(EDGE, line - 64.0, 48.0, words, TITLE, palette.ink);
        self.cv.rule(0.0, line, w, palette.line);
        let top = line + 20.0;
        if self.import.running > 0 {
            let read = self.import.new.len() + self.import.known.len();
            if read > 0 {
                let words = format!("{} so far.", capital(&in_words(read)));
                self.cv.text_in(EDGE, top, 44.0, &words, LARGE, palette.quiet);
            }
        } else {
            let files = Action::Request(Request::PickFiles);
            let mut x = EDGE + 40.0 + self.link((EDGE, top, 44.0), "Choose files", LARGE, palette.ink, files);
            if self.has_folders {
                let folder = Action::Request(Request::PickFolder);
                x += 40.0 + self.link((x, top, 44.0), "Choose a folder", LARGE, palette.ink, folder);
            }
            if self.can_drop {
                let words = "Or drop EPUB files anywhere in this window.";
                let width = self.text_width(words, BODY);
                if x + width < w - EDGE {
                    let left = w - EDGE - width;
                    self.cv.text_in(left, top, 44.0, words, BODY, palette.quiet);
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
        let is_naming = self.field == Some(FieldId::ShelfName);
        let typed = self.field_text(FieldId::ShelfName).to_string();
        let name = match &self.import.placed {
            _ if is_naming && typed.is_empty() => "Name it".to_string(),
            _ if is_naming => typed,
            Some((_, name)) => name.clone(),
            None => "New".into(),
        };
        let room = w - 2.0 * EDGE;
        let mut y = self.nav_top() + 16.0;
        if is_naming {
            let area = Rect::new(EDGE, y, room, 48.0);
            self.draw_field(FieldId::ShelfName, area, TITLE, "Name it");
        } else {
            let name = self.cv.setter.shorten(&name, TITLE, room);
            self.cv.text_in(EDGE, y, 48.0, &name, TITLE, palette.ink);
        }
        y += 60.0;
        if let Some(notice) = self.notice.clone() {
            for text in self.cv.setter.wrap(&notice, BODY, room.min(720.0)) {
                self.cv.text_in(EDGE, y, 23.0, &text, BODY, RED);
                y += 23.0;
            }
        }
        if !report.is_empty() {
            for text in self.cv.setter.wrap(&report.join("\n"), BODY, room.min(720.0)) {
                self.cv.text_in(EDGE, y, 23.0, &text, BODY, palette.quiet);
                y += 23.0;
            }
        }
        let below = if is_naming {
            self.phone.insets.keyboard.max(self.phone.insets.bottom)
        } else {
            self.phone.insets.bottom
        };
        if books.is_empty() {
            let line = (h - below - 184.0).max(y + 28.0);
            self.cv.rule(0.0, line, w, palette.line);
            let top = line + 20.0;
            let files = Action::Request(Request::PickFiles);
            let x = EDGE + 40.0 + self.link((EDGE, top, 44.0), "Choose files", LARGE, palette.ink, files);
            if self.has_folders {
                let folder = Action::Request(Request::PickFolder);
                self.link((x, top, 44.0), "Choose a folder", LARGE, palette.ink, folder);
            }
            self.nav();
            return;
        }
        let choices_top = (h - below - 92.0).max(y + 240.0);
        let line = (h - below - 300.0).min(choices_top - 124.0).max(y + 116.0);
        let tall = (line - y - 16.0).clamp(96.0, 300.0);
        let widths: f32 = books.iter().map(|&i| self.lib.books[i].cover_ratio() * tall + 48.0).sum();
        let area = Rect::new(0.0, y, w, (choices_top - y).max(120.0));
        let at = self.scrolled(ScrollId::Arrivals, area, true, 2.0 * EDGE - 48.0 + widths - w);
        self.cv.rule(0.0, line, w, palette.line);
        let mut x = EDGE - at;
        for &index in &books {
            let width = self.lib.books[index].cover_ratio() * tall;
            let r = Rect::new(x, line - tall, width, tall);
            if self.cv.shows(&Rect::new(x, self.nav_top(), width, h)) {
                let below = self.draw_standing(index, r, true);
                let id = self.lib.books[index].id.clone();
                if let Some(zone) = self.zones.last_mut() {
                    zone.action = Action::Read { book_id: id.clone(), from_start: false };
                }
                self.button((x, below, 32.0), "Edit", SMALL, palette.quiet, Action::Go(Screen::Edit(id)));
            }
            x += width + 48.0;
        }
        self.draw_choices(choices_top, books.len(), is_naming);
        self.nav();
    }

    /// The quiet row at the foot for putting the new books on a shelf. They can be read without.
    fn draw_choices(&mut self, top: f32, count: usize, is_naming: bool) {
        let palette = self.palette();
        let w = self.cv.width;
        if is_naming {
            let width = self.link((EDGE, top, 60.0), "Keep this shelf", LARGE, palette.ink, Action::KeepShelf);
            let x = EDGE + width + 34.0;
            self.button((x, top, 60.0), "Cancel", LARGE, palette.quiet, Action::CancelShelf);
            return;
        }
        if let Some((_, name)) = self.import.placed.clone() {
            let who = match count {
                1 => "It is".into(),
                2 => "Both are".into(),
                _ => format!("All {} are", in_words(count)),
            };
            let words = format!("{who} on {name}.");
            let x = EDGE + self.cv.text_in(EDGE, top, 60.0, &words, LARGE, palette.ink) + 34.0;
            let undo = self.link((x, top, 60.0), "Undo", LARGE, palette.ink, Action::UndoPut);
            let done = Action::Go(Screen::Shelves);
            self.button((x + undo + 34.0, top, 60.0), "Done", LARGE, palette.quiet, done);
            return;
        }
        let ask = match count {
            1 => "Put it on".into(),
            2 => "Put both on".into(),
            _ => format!("Put all {} on", in_words(count)),
        };
        let asked = self.cv.text_in(EDGE, top, 60.0, &ask, BODY, palette.quiet);
        let shelves: Vec<(String, Action)> = self
            .lib
            .shelves
            .iter()
            .map(|s| (s.name.clone(), Action::PutOn(s.id.clone())))
            .chain([("A new shelf".to_string(), Action::NameShelf)])
            .collect();
        let start = EDGE + asked + 22.0;
        let area = Rect::new(start - 6.0, top, w - start, 60.0);
        let total: f32 = shelves.iter().map(|(name, _)| self.text_width(name, BODY) + 26.0).sum();
        let at = self.scrolled(ScrollId::Choices, area, true, total + EDGE - area.w);
        self.cv.push_clip(area);
        let mut x = start - at;
        for (name, action) in shelves {
            let width = self.text_width(&name, BODY);
            if self.is_under_mouse(&Rect::new(x, top, width, 60.0)) {
                self.link((x, top, 60.0), &name, BODY, palette.ink, action);
            } else {
                self.button((x, top, 60.0), &name, BODY, palette.ink, action);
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
        let nav_top = self.nav_top();
        let foot_h = if h < 680.0 { 96.0 } else { 120.0 } + self.phone.insets.bottom;
        let line = h - foot_h;
        self.cv.rule(0.0, line, w, palette.line);
        let tall = (line - (nav_top + 20.0)).min((w - 640.0).max(160.0) / book.cover_ratio());
        let hero = Rect::new(EDGE, line - tall, tall * book.cover_ratio(), tall);
        self.draw_cover(index, book.cover, hero, hero);

        let x = EDGE * 2.0 + hero.w;
        let room = (w - x - EDGE).max(160.0);
        // In a low window everything below the names moves up, and scrolls if needed.
        let gap = ((line - 780.0).min(0.0) * 0.5).max(-56.0);
        let mut covers = Vec::new();
        covers.extend(book.own_cover.map(|r| (Cover::Own, r)));
        covers.extend(book.chosen_cover.map(|r| (Cover::Chosen, r)));
        covers.extend((0..PLAIN.len()).map(|i| (Cover::Plain(i), PLAIN_RATIO)));
        let across: f32 = covers.iter().map(|(_, r)| r * 96.0 + 16.0).sum::<f32>() - 16.0;
        let small = (96.0 * room / across).min(96.0);

        let t = LARGE;
        let is_naming = self.field == Some(FieldId::ShelfName);
        let mut shelf_rows = 1usize;
        if !is_naming {
            let mut left = x;
            for name in std::iter::once("New")
                .chain(self.lib.shelves.iter().map(|s| s.name.as_str()))
                .chain(std::iter::once("A new shelf"))
            {
                let width = self.text_width(name, t);
                if left > x && left + width > x + room {
                    left = x;
                    shelf_rows += 1;
                }
                left += width + 30.0;
            }
        }
        let col_top = nav_top + 8.0;
        let visible_bottom = if self.phone.insets.keyboard > 0.0 {
            (h - self.phone.insets.keyboard - 8.0).min(line - 4.0)
        } else {
            line - 4.0
        };
        let col_area = Rect::new(x - 10.0, col_top, room + 20.0, (visible_bottom - col_top).max(60.0));
        let shelf_h = if is_naming {
            if self.notice.is_some() { 92.0 } else { 56.0 }
        } else {
            56.0 + (shelf_rows.saturating_sub(1) as f32) * 46.0
        };
        let content_h = (180.0 + gap) + 40.0 + 118.0 + (90.0 + gap * 0.5) + 28.0 + shelf_h + 12.0;
        let mut at = self.scrolled(ScrollId::Edit, col_area, false, content_h - col_area.h);
        if self.phone.insets.keyboard > 0.0 && is_naming {
            let needed = (content_h - col_area.h).max(0.0);
            if at < needed {
                at = needed;
                self.scroll_from(ScrollId::Edit, at);
            }
        }

        self.cv.push_clip(col_area);
        let start_y = col_top + 8.0 - at;
        let natural = self.text_width(self.field_text(FieldId::Title), Type::size(40.0));
        let size = (40.0 * room / natural.max(1.0)).clamp(22.0, 40.0);
        let title = Type::size(size);
        self.draw_field(FieldId::Title, Rect::new(x, start_y, room, 64.0), title, "Title");
        let author = Type::size(20.0);
        self.draw_field(FieldId::Author, Rect::new(x, start_y + 72.0, room, 44.0), author, "Author");

        let mut y = start_y + 172.0 + gap;
        self.cv.text_in(x, y, 28.0, "Cover", BODY, palette.quiet);
        y += 40.0;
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
        self.link((x, y, 44.0), "Choose a picture", BODY, palette.ink, pick);

        y += 90.0 + gap * 0.5;
        self.cv.text_in(x, y, 28.0, "Shelf", BODY, palette.quiet);
        y += 28.0;
        let move_to = |shelf_id: Option<&String>| Action::MoveTo {
            book_id: id.to_string(),
            shelf_id: shelf_id.cloned(),
        };
        if is_naming {
            let field_w = (room - 140.0).max(100.0);
            let area = Rect::new(x, y, field_w, 56.0);
            self.draw_field(FieldId::ShelfName, area, t, "Name it");
            let keep_x = x + field_w + 20.0;
            let keep_w = self.link((keep_x, y, 56.0), "Keep", BODY, palette.ink, Action::KeepShelf);
            if keep_x + keep_w + 64.0 <= x + room {
                self.button((keep_x + keep_w + 18.0, y, 56.0), "Cancel", BODY, palette.quiet, Action::CancelShelf);
            }
            if let Some(notice) = self.notice.clone() {
                let shown = self.cv.setter.shorten(&notice, SMALL, room);
                self.cv.text_in(x, y + 54.0, 28.0, &shown, SMALL, RED);
            }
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
        self.cv.pop_clip();

        let foot = line + 14.0;
        let back = self.before_edit(id);
        let done_w = self.link((x, foot, 44.0), "Done", LARGE, palette.ink, Action::Go(back));
        let words = "Remove from Kruthi";
        let right = w - EDGE - self.text_width(words, BODY);
        if let Some(notice) = self.notice.clone().filter(|_| !is_naming) {
            let notice_x = x + done_w + 24.0;
            let notice_room = (right - notice_x - 20.0).max(0.0);
            if notice_room >= 80.0 {
                let shown = self.cv.setter.shorten(&notice, SMALL, notice_room);
                self.cv.text_in(notice_x, foot, 44.0, &shown, SMALL, RED);
            }
        }
        self.button((right, foot, 44.0), words, BODY, RED, Action::Remove(id.to_string()));
        self.nav();
    }

    pub(crate) fn draw_removed(&mut self, id: &str) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let nav_top = self.nav_top();
        let is_short = h - nav_top < 560.0;
        let line = h - (if is_short { 88.0 } else { 120.0 }) - self.phone.insets.bottom;
        self.cv.rule(0.0, line, w, palette.line);
        let tall = (line - (nav_top + 20.0)).min((w - 640.0).max(160.0) / PLAIN_RATIO);
        let empty = Rect::new(EDGE, line - tall, tall * PLAIN_RATIO, tall);
        self.cv.outline(empty, palette.line);
        let x = EDGE * 2.0 + empty.w;
        let room = (w - x - EDGE).min(640.0);
        let title = self.lib.get(id).map(|b| b.title.clone()).unwrap_or_default();
        let title_size = if is_short { 28.0 } else { 40.0 };
        let t = Type::size(title_size).tracked(-0.01);
        let leading = if is_kannada(&title) { title_size * 1.45 } else { title_size * 1.2 };
        let max_lines = if is_short { 3 } else { 4 };
        let title_lines = self.cv.setter.wrap_evenly(&title, t, room);
        let mut y = nav_top + 12.0;
        for (i, text) in title_lines.iter().take(max_lines).enumerate() {
            let is_cut = i + 1 == max_lines && title_lines.len() > max_lines;
            let shown = if is_cut {
                self.cv.setter.shorten(&format!("{text}…"), t, room)
            } else {
                text.clone()
            };
            self.cv.text_in(x, y, leading, &shown, t, palette.ink);
            y += leading;
        }
        y += if is_short { 16.0 } else { 36.0 };
        let words = self.notice.clone().unwrap_or_else(|| {
            "Removed. Your notes and your place are kept, and come back with the book if you add it again."
                .into()
        });
        let (body_t, body_lead) = if is_short { (BODY, 23.0) } else { (LARGE, 28.0) };
        let max_body = (((line - 56.0) - y) / body_lead).floor().max(1.0) as usize;
        let body_lines = self.cv.setter.wrap(&words, body_t, room);
        for (i, text) in body_lines.iter().take(max_body).enumerate() {
            let is_cut = i + 1 == max_body && body_lines.len() > max_body;
            let shown = if is_cut { format!("{text}…") } else { text.clone() };
            self.cv.text_in(x, y, body_lead, &shown, body_t, palette.ink);
            y += body_lead;
        }
        let undo = Action::Restore(id.to_string());
        let undo_y = (line - 54.0).max(y + 4.0).min(line - 44.0);
        self.link((x, undo_y, 44.0), "Undo", LARGE, palette.ink, undo);
        self.button((x, line + 14.0, 44.0), "Done", BODY, palette.ink, Action::Go(Screen::Shelves));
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
