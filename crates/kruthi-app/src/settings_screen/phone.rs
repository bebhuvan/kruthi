//! Settings on a phone: a sample stays at the top, and the choices scroll below it.

use super::{NightEnd, CREDITS, SAMPLE_KANNADA};
use crate::app::{Action, App, Screen, ScrollId};
use crate::canvas::{is_kannada, Face, Ink, Kannada, Rect, Type};
use crate::reader::{CONTROL_ROW, PICTURE};
use crate::settings::{clock, Choice, Colour, Covers, Finished, Night, Paper, Start};

const SIDE: f32 = 26.0;
const SMALL: Type = Type::size(14.0);
const BODY: Type = Type::size(16.0);
/// Height of a line of choices.
const ROW: f32 = 46.0;
/// Least height of the sample, below what belongs to the system. Large type makes it taller.
const SAMPLE: f32 = 234.0;
/// What is between bars is marked.
const WORDS: &str = "She wanted to swim far out, |where no woman had swum before.|";

/// A choice: its words, how they are set, whether it is the chosen one, and what it does.
type Offer = (&'static str, Type, bool, Choice);

impl App {
    pub(crate) fn draw_phone_settings(&mut self) {
        let (w, h, insets) = (self.cv.width, self.cv.height, self.phone.insets);
        let top = insets.top + self.settings_page.sample.max(SAMPLE);
        let area = Rect::new(0.0, top, w, h - top);
        let limit = self.settings_page.length - area.h;
        let at = self.scrolled(ScrollId::Settings, area, false, limit);
        self.cv.push_clip(area);
        let end = self.draw_phone_choices_of(top + 8.0 - at) + insets.bottom + 20.0;
        self.cv.pop_clip();
        // How long the page is depends on what is open in it, so it is known afterwards.
        let length = end + at - top;
        let is_settled = (self.settings_page.length - length).abs() <= 0.5;
        self.is_moving |= !is_settled;
        self.settings_page.length = length;
        if is_settled {
            self.show_hours(at, h - insets.bottom);
        }
        let sample = self.draw_phone_sample(top) - insets.top;
        self.is_moving |= (self.settings_page.sample - sample).abs() > 0.5;
        self.settings_page.sample = sample;
    }

    /// A few words as they will look in a book. Returns where they end.
    fn draw_phone_sample(&mut self, bottom: f32) -> f32 {
        let w = self.cv.width;
        let paper = self.paper();
        let palette = paper.palette();
        let area = Rect::new(0.0, 0.0, w, bottom);
        self.cv.fill(area, palette.page);
        self.zone(area, Action::Nothing);
        let row = self.phone.insets.top + 4.0;
        let has_book = self.settings_page.book.is_some();
        let words = if has_book { "Back to the book" } else { "Shelves" };
        self.button((SIDE, row, 44.0), words, BODY, palette.ink, Action::LeaveSettings);

        let said = self.cv.said.take();
        let (points, leading) = self.settings.measures(true);
        let t = self.sample_type(points);
        let space = self.text_width("a b", t) - self.text_width("ab", t);
        let mark = Colour::Yellow.ink(paper == Paper::Night);
        let (mut x, mut y) = (SIDE, row + 56.0);
        let mut is_marked = false;
        for word in WORDS.split(' ') {
            let starts = word.starts_with('|');
            let plain = word.trim_matches('|');
            let width = self.text_width(plain, t);
            if x + width > w - SIDE {
                (x, y) = (SIDE, y + leading);
            }
            is_marked |= starts;
            if is_marked {
                // Back to the word before, if that is marked and on this line.
                let from = if starts || x == SIDE { x } else { x - space };
                self.cv.fill(Rect::new(from, y + 1.0, x + width - from, leading - 2.0), mark);
            }
            self.cv.text_in(x, y, leading, plain, t, palette.ink);
            x += width + space;
            is_marked &= !word.ends_with('|');
        }
        let kannada = Type { size: points, ..t }.kannada(self.settings.kannada);
        // As many words as there is room for, on one line.
        let mut line = SAMPLE_KANNADA[0];
        while self.text_width(line, kannada) > w - 2.0 * SIDE {
            let Some((shorter, _)) = line.rsplit_once(' ') else { break };
            line = shorter;
        }
        y += leading + 8.0;
        self.cv.text_in(SIDE, y, points * 1.9, line, kannada, palette.ink);
        y += points * 1.9 + 16.0;
        self.cv.said = said;
        // The page below is always white.
        self.cv.rule(0.0, bottom - 1.0, w, Paper::White.palette().line);
        y
    }

    /// Everything below the sample, from `y` down. Returns where it ends.
    fn draw_phone_choices_of(&mut self, mut y: f32) -> f32 {
        let palette = self.palette();
        let settings = self.settings;
        let room = self.cv.width - 2.0 * SIDE;
        if let Some(notice) = self.notice.clone() {
            y = self.phone_paragraph(&notice, y + 8.0, palette.red);
        }
        let faces = Face::ALL.map(|f| {
            let t = Type::size(if f == Face::Garamond { 17.0 } else { 14.5 }).face(f);
            (f.name(), t, f == settings.face, Choice::Face(f))
        });
        y = self.phone_offer("Type", &faces, y, 15.0);
        let kannada = Kannada::ALL
            .map(|k| (k.label(), Type::size(16.0).kannada(k), k == settings.kannada, Choice::Kannada(k)));
        y = self.phone_offer("Kannada", &kannada, y, 20.0);
        let (quiet, right) = (palette.quiet, self.cv.width - SIDE);
        self.cv.text_in(SIDE, y + 12.0, 22.0, "Size", SMALL, quiet);
        self.draw_sizes(SIDE, right, y + 34.0);
        y += 34.0 + CONTROL_ROW + 4.0;
        for name in ["Line spacing", "Margins", "Line ends", "Weight", "Letter spacing", "Word spacing"] {
            self.cv.text_in(SIDE, y + 8.0, CONTROL_ROW, name, SMALL, quiet);
            let x = right - 3.0 * PICTURE;
            match name {
                "Line spacing" => self.draw_lines(x, y + 8.0, PICTURE),
                "Margins" => self.draw_margins(x, y + 8.0, PICTURE),
                "Weight" => self.draw_weights(x, y + 8.0, PICTURE),
                "Letter spacing" => self.draw_letter_spaces(x, y + 8.0, PICTURE),
                "Word spacing" => self.draw_word_spaces(x, y + 8.0, PICTURE),
                _ => self.draw_aligns(right - 2.0 * PICTURE, y + 8.0, PICTURE),
            }
            y += CONTROL_ROW + 12.0;
        }
        y += 4.0;
        y = self.draw_phone_papers(y, room);
        let nights = Night::ALL.map(|n| (n.name(), BODY, n == settings.night, Choice::Night(n)));
        y = self.phone_offer("Night", &nights, y, 26.0);
        if settings.night == Night::Evenings {
            y = self.draw_phone_hours(y - 4.0, room);
        }

        y = self.phone_divide(y);
        let starts = Start::ALL.map(|s| (s.name(), BODY, s == settings.start, Choice::Start(s)));
        y = self.phone_offer("Start with", &starts, y, 26.0);
        let covers = Covers::ALL.map(|c| (c.name(), BODY, c == settings.covers, Choice::Covers(c)));
        y = self.phone_offer("Covers", &covers, y, 26.0);
        let finished = Finished::ALL
            .map(|f| (f.name(), BODY, f == settings.finished, Choice::Finished(f)));
        y = self.phone_offer("Finished books", &finished, y, 24.0);

        y = self.phone_divide(y);
        self.cv.text_in(SIDE, y + 12.0, 22.0, "Your notes", SMALL, palette.quiet);
        let place = (SIDE, y + 34.0, 44.0);
        if self.notebook.is_empty() {
            self.cv.text_in(SIDE, place.1, 44.0, "None yet", BODY, palette.quiet);
        } else {
            self.button(place, "Save them all as a file", BODY, palette.ink, Action::SaveNotes);
        }
        let words = "Kruthi keeps its own copy of every book you add.";
        y = self.phone_paragraph(words, y + 82.0, palette.quiet);

        y = self.phone_divide(y);
        let version = concat!("Kruthi, version ", env!("CARGO_PKG_VERSION"), ", beta");
        self.cv.text_in(SIDE, y + 12.0, 22.0, version, SMALL, palette.quiet);
        let shows_credits = self.settings_page.shows_credits;
        let words = if shows_credits { "Hide credits" } else { "Credits" };
        self.button((SIDE, y + 34.0, 44.0), words, BODY, palette.ink, Action::ToggleCredits);
        y += 78.0;
        if shows_credits {
            for words in CREDITS {
                y = self.phone_paragraph(words, y + 2.0, palette.quiet) + 8.0;
            }
        }
        if self.settings_page.before.is_some() {
            let words = "Everything is back as it was.";
            let x = SIDE + self.cv.text_in(SIDE, y, 44.0, words, BODY, palette.ink) + 24.0;
            self.link((x, y, 44.0), "Undo", BODY, palette.ink, Action::UndoReset);
        } else {
            let words = "Put every setting back";
            self.button((SIDE, y, 44.0), words, BODY, palette.ink, Action::ResetSettings);
        }
        y + 44.0
    }

    fn phone_paragraph(&mut self, words: &str, mut y: f32, ink: Ink) -> f32 {
        for line in self.cv.setter.wrap(words, SMALL, self.cv.width - 2.0 * SIDE) {
            self.cv.text_in(SIDE, y, 24.0, &line, SMALL, ink);
            y += 24.0;
        }
        y
    }

    /// A line between two groups of settings.
    fn phone_divide(&mut self, y: f32) -> f32 {
        self.cv.rule(SIDE, y + 16.0, self.cv.width - 2.0 * SIDE, self.palette().line);
        y + 25.0
    }

    /// A setting above its choices, with a line under the chosen one. Returns where it ends.
    fn phone_offer(&mut self, name: &str, offers: &[Offer], top: f32, gap: f32) -> f32 {
        let palette = self.palette();
        self.cv.text_in(SIDE, top + 12.0, 22.0, name, SMALL, palette.quiet);
        let (mut x, mut y) = (SIDE, top + 34.0);
        for &(words, t, is_chosen, choice) in offers {
            let width = self.text_width(words, t);
            if x > SIDE && x + width > self.cv.width - SIDE + 1.0 {
                (x, y) = (SIDE, y + ROW);
            }
            // On one baseline, whatever the size.
            let shift = self.cv.setter.baseline(BODY, ROW) - self.cv.setter.baseline(t, ROW);
            let ink = if is_chosen { palette.ink } else { palette.quiet };
            self.button((x, y + shift, ROW), words, t, ink, Action::Choose(choice));
            if is_chosen {
                // Below the letters of Kannada that hang from the line.
                let drop = if is_kannada(words) { 7.0 } else { 0.0 };
                self.underline(x, y + shift + drop, ROW, width, t, ink);
            }
            x += width + gap;
        }
        y + ROW + 4.0
    }

    fn draw_phone_papers(&mut self, top: f32, room: f32) -> f32 {
        let palette = self.palette();
        self.cv.text_in(SIDE, top + 12.0, 22.0, "Background", SMALL, palette.quiet);
        let y = top + 44.0;
        let size = ((room + 10.0) / Paper::ALL.len() as f32 - 10.0).min(56.0);
        let t = Type::size(12.0);
        let current = self.paper();
        let mut x = SIDE;
        for paper in Paper::ALL {
            let r = Rect::new(x, y, size, size);
            self.cv.fill(r, paper.palette().page);
            if matches!(paper, Paper::White | Paper::Soft) {
                self.cv.outline(r, palette.line);
            }
            let is_chosen = paper == current;
            let ink = if is_chosen { palette.ink } else { palette.quiet };
            let width = self.cv.text_in(x, y + size + 5.0, 26.0, paper.name(), t, ink);
            if is_chosen {
                self.underline(x, y + size + 5.0, 26.0, width, t, ink);
            }
            let area = Rect::new(x - 5.0, y, size + 10.0, size + 33.0);
            self.zone(area, Action::Choose(Choice::Paper(paper)));
            x += size + 10.0;
        }
        y + size + 35.0
    }

    /// From when until when it is night, and the hours of the day while one is chosen.
    fn draw_phone_hours(&mut self, mut y: f32, room: f32) -> f32 {
        let ink = self.palette().ink;
        let quiet = self.palette().quiet;
        let (from, until) = (self.settings.night_from, self.settings.night_until);
        let mut x = SIDE;
        for (words, hour, end) in
            [("From", from, NightEnd::From), ("until", until, NightEnd::Until)]
        {
            x += self.cv.text_in(x, y, 44.0, words, BODY, ink) + 7.0;
            x += self.link((x, y, 44.0), &clock(hour), BODY, ink, Action::OpenHours(end)) + 7.0;
        }
        y += 44.0;
        let Some(end) = self.settings_page.hour else { return y };
        let current = if end == NightEnd::From { from } else { until };
        for hour in 0..24_u8 {
            let column = room / 4.0;
            let place =
                (SIDE + f32::from(hour % 4) * column, y + f32::from(hour / 4) * 44.0, 44.0);
            let choice = Action::Choose(match end {
                NightEnd::From => Choice::NightFrom(hour),
                NightEnd::Until => Choice::NightUntil(hour),
            });
            if hour == current {
                self.link(place, &clock(hour), BODY, ink, choice);
            } else {
                self.button(place, &clock(hour), BODY, quiet, choice);
            }
        }
        self.settings_page.hours_end = y + 6.0 * 44.0;
        self.settings_page.hours_end
    }

    /// Whether the top of the screen has the paper of the pages.
    pub(crate) fn shows_paper(&self) -> bool {
        matches!(self.screen, Screen::Reading | Screen::Settings)
    }
}
