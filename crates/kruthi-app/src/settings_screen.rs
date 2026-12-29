//! The page of settings, with a sample beside it that shows what they do.

mod phone;

use std::collections::VecDeque;

use crate::app::{Action, App, FieldId, Request, Screen, ScrollId, EDGE};
use crate::canvas::{is_kannada, Face, Ink, Kannada, Rect, Type};
use crate::settings::{clock, Align, Choice, Colour, Covers, Finished, Night, Pages, Palette, Paper, Settings, Start};
use crate::reader::{Leaf, Place, CONTROL_ROW, PICTURE};

const SMALL: Type = Type::size(14.0);
const BODY: Type = Type::size(15.0);
/// Height of a row of choices.
const ROW: f32 = 44.0;
/// From the names of the settings to their choices.
const NAMES: f32 = 136.0;
/// Below this width there is no room for the sample.
const WITH_SAMPLE: f32 = 1080.0;

/// The passage in the sample. What is between bars is marked.
const SAMPLE: [&str; 3] = [
    "She grew daring and reckless, overestimating her strength. |She wanted to swim far out, \
     where no woman had swum before.|",
    "Her unlooked-for achievement was the subject of wonder, applause, and admiration. Each one \
     congratulated himself that his special teachings had accomplished this desired end.",
    "“How easy it is!” she thought. “It is nothing,” she said aloud; “why did I not discover \
     before that it was nothing.”",
];
const SAMPLE_NOTE: &str = "The first thing she wants only for herself.";
const SAMPLE_KANNADA: [&str; 3] = [
    "ನುಡಿದಡೆ ಮುತ್ತಿನ ಹಾರದಂತಿರಬೇಕು.",
    "ನುಡಿದಡೆ ಮಾಣಿಕ್ಯದ ದೀಪ್ತಿಯಂತಿರಬೇಕು.",
    "ನುಡಿದಡೆ ಸ್ಫಟಿಕದ ಸಲಾಕೆಯಂತಿರಬೇಕು.",
];
const CREDITS: [&str; 2] = [
    "EB Garamond, Source Serif, Literata, Hanken Grotesk, Atkinson Hyperlegible Next, \
     OpenDyslexic, Tiro Kannada, Benne and Anek Kannada, all free under the SIL Open Font \
     License.",
    "Books without a cover get a plain one, drawn by Kruthi.",
];

/// Where to return in a book that was left for [`Screen::Settings`].
#[derive(Debug, Clone)]
pub(crate) struct ReaderReturn {
    pub book_id: String,
    pub place: Place,
    pub at_cover: bool,
    pub back_to: Option<Screen>,
    pub history: VecDeque<Place>,
    pub keep_unsaved: bool,
}

/// What the page of settings shows besides the settings.
#[derive(Debug, Clone, Default)]
pub(crate) struct SettingsPage {
    /// The book that was left to come here.
    pub book: Option<String>,
    pub reader_return: Option<ReaderReturn>,
    pub shows_credits: bool,
    /// The hour being chosen: when the night begins, or when it ends.
    pub hour: Option<NightEnd>,
    /// Whether the hours were just opened, and have to be brought into sight.
    pub is_hour_new: bool,
    /// The settings before all of them were put back.
    pub before: Option<Settings>,
    /// How far down the window the open hours reach.
    hours_end: f32,
    /// How tall everything was when it was last drawn.
    length: f32,
    /// How tall the sample on a phone has to be.
    sample: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NightEnd {
    From,
    Until,
}

/// A choice in a row: its words, how they are set, whether it is the chosen one, and what it does.
type Offer = (&'static str, Type, bool, Choice);

impl App {
    /// Leave the open book for the settings, which lead back to it.
    pub(crate) fn open_settings(&mut self) {
        let reader_return = self.reader.as_ref().map(|r| ReaderReturn {
            book_id: r.book_id.clone(),
            place: r.place,
            at_cover: r.at == Leaf::Cover,
            back_to: r.back_to.clone(),
            history: r.history.clone(),
            keep_unsaved: r.moved_at.is_none(),
        });
        let book = reader_return.as_ref().map(|r| r.book_id.clone());
        if book.is_some() {
            self.close_reader();
        }
        self.load_notebook();
        self.notebook.show_all();
        self.fields.remove(&FieldId::FindNotes);
        self.settings_page = SettingsPage { book, reader_return, ..SettingsPage::default() };
        self.scroll_from(ScrollId::Settings, 0.0);
        self.go(Screen::Settings);
    }

    /// Back to the book, or to the shelves.
    pub(crate) fn leave_settings(&mut self) {
        let ret = self.settings_page.reader_return.take();
        match self.settings_page.book.take() {
            Some(id) => {
                self.go(Screen::Book(id.clone()));
                self.open_reader(&id, false);
                if let Some(ret) = ret.filter(|_| self.screen == Screen::Reading) {
                    if ret.at_cover {
                        let has_cover = self.reader.as_ref().is_some_and(|r| r.starts_with_cover)
                            || self.current_index().is_some_and(|i| self.lib.books[i].cover_is_picture());
                        if has_cover {
                            if let Some(r) = &mut self.reader {
                                r.at = Leaf::Cover;
                                r.place = Place::default();
                            }
                        }
                    } else {
                        let sheet = self.sheet();
                        self.show_place(ret.place, &sheet);
                    }
                    if let Some(r) = &mut self.reader {
                        r.back_to = ret.back_to;
                        r.history = ret.history;
                        if ret.keep_unsaved {
                            r.moved_at = None;
                        }
                    }
                }
            }
            None => self.go(Screen::Shelves),
        }
    }

    pub(crate) fn choose(&mut self, choice: Choice) {
        self.settings_page.before = None;
        self.settings_page.hour = None;
        let is_evening = self.is_evening();
        if let Choice::Paper(paper) = choice {
            // Another paper in the evening is for this evening, and Night is there already.
            self.is_night_put_off = is_evening && paper != Paper::Night;
            if is_evening && paper == Paper::Night {
                return;
            }
        }
        self.change_settings(|s| s.choose(choice));
        if matches!(choice, Choice::Covers(_)) {
            self.reload();
        }
    }

    /// Put every setting on this page back to how it came.
    pub(crate) fn reset_settings(&mut self) {
        let before = self.settings;
        // These two belong to the notes, and are chosen there.
        let usual = Settings {
            hides_notes: before.hides_notes,
            colour: before.colour,
            ..Settings::default()
        };
        self.is_night_put_off = false;
        self.settings_page.hour = None;
        self.change_settings(|s| *s = usual);
        self.settings_page.before = Some(before);
        self.reload();
    }

    pub(crate) fn undo_reset(&mut self) {
        if let Some(before) = self.settings_page.before.take() {
            self.change_settings(|s| *s = before);
            self.reload();
        }
    }

    pub(crate) fn draw_settings(&mut self) {
        let palette = self.palette();
        let (w, h) = (self.cv.width, self.cv.height);
        let has_sample = w >= WITH_SAMPLE;
        let column = if has_sample { (w * 0.525).clamp(700.0, 756.0).round() } else { w };
        if has_sample {
            self.draw_sample(Rect::new(column, 0.0, w - column, h));
        }
        // Wherever the mouse is, there is nothing else that its wheel could move.
        let nav_top = self.nav_top();
        let around = Rect::new(0.0, nav_top, w, h - nav_top);
        let area = Rect::new(0.0, nav_top, column, h - nav_top);
        let limit = (self.settings_page.length + 48.0 - h).max(0.0);
        let at = self.scrolled(ScrollId::Settings, around, false, limit);
        self.cv.push_clip(area);
        let end = self.draw_choices_of(nav_top + 32.0 - at, column, &palette) + at;
        self.cv.pop_clip();
        // How long the page is depends on what is open in it, so it is known afterwards.
        let is_settled = (self.settings_page.length - end).abs() <= 0.5;
        self.is_moving |= !is_settled;
        self.settings_page.length = end;
        if is_settled {
            self.show_hours(at, h);
        }
        self.nav_within(column);
    }

    /// Everything in the column, from `y` down. Returns where it ends.
    fn draw_choices_of(&mut self, mut y: f32, column: f32, palette: &Palette) -> f32 {
        let settings = self.settings;
        let left = EDGE + NAMES;
        let room = column - left - 40.0;
        if self.settings_page.book.is_some() {
            self.link((EDGE, y - 34.0, ROW), "Back to the book", BODY, palette.ink, Action::LeaveSettings);
        }
        self.cv.text_in(EDGE, y, 48.0, "Settings", Type::size(32.0), palette.ink);
        y += 78.0;
        if let Some(notice) = self.notice.clone() {
            self.cv.text_in(left, y - 26.0, 26.0, &notice, SMALL, palette.red);
        }

        let faces = Face::ALL.map(|f| {
            let size = if f == Face::Garamond { 18.0 } else { 15.0 };
            (f.name(), Type::size(size).face(f), f == settings.face, Choice::Face(f))
        });
        y = self.offer("Type", &faces, y, room);
        let kannada = Kannada::ALL
            .map(|k| (k.label(), Type::size(17.0).kannada(k), k == settings.kannada, Choice::Kannada(k)));
        y = self.offer("Kannada", &kannada, y, room);
        y = self.draw_page_settings(y, left);
        y = self.draw_papers(y + 12.0, room, palette) + 12.0;
        let nights = Night::ALL.map(|n| (n.name(), BODY, n == settings.night, Choice::Night(n)));
        y = self.offer("Night", &nights, y, room);
        if settings.night == Night::Evenings {
            y = self.draw_hours(y - 8.0, left, palette) + 8.0;
        }
        let pages = Pages::ALL.map(|p| (p.name(), BODY, p == settings.pages, Choice::Pages(p)));
        y = self.offer("Pages", &pages, y, room);

        y = self.divide(y, column, palette);
        let starts = Start::ALL.map(|s| (s.name(), BODY, s == settings.start, Choice::Start(s)));
        y = self.offer("Start with", &starts, y, room);
        let covers = Covers::ALL.map(|c| (c.name(), BODY, c == settings.covers, Choice::Covers(c)));
        y = self.offer("Covers", &covers, y, room);
        let finished = Finished::ALL
            .map(|f| (f.name(), BODY, f == settings.finished, Choice::Finished(f)));
        y = self.offer("Finished books", &finished, y, room);

        y = self.divide(y, column, palette);
        if self.has_folders {
            self.name_setting("Your books", y + 8.0);
            let open = "Open the folder";
            let folder = self.folders.books();
            let most = room - self.text_width(open, BODY) - 30.0;
            let place = self.cv.setter.shorten(&from_home(&folder), BODY, most);
            let x = left + self.cv.text_in(left, y + 8.0, ROW, &place, BODY, palette.ink) + 30.0;
            let action = Action::Request(Request::OpenFolder(folder));
            self.hover_button((x, y + 8.0, ROW), open, BODY, palette.ink, action);
            let words = "Kruthi keeps its own copy of every book you add.";
            y = self.paragraph(words, left, y + 8.0 + ROW, room, palette.quiet) + 8.0;
        }
        self.name_setting("Your notes", y + 8.0);
        if self.notebook.is_empty() {
            self.cv.text_in(left, y + 8.0, ROW, "None yet", BODY, palette.quiet);
        } else {
            let words = "Save them all as a file";
            self.hover_button((left, y + 8.0, ROW), words, BODY, palette.ink, Action::SaveNotes);
        }
        y += ROW + 16.0;
        if !self.has_folders {
            let words = "Kruthi keeps its own copy of every book you add.";
            y = self.paragraph(words, left, y - 8.0, room, palette.quiet) + 8.0;
        }

        y = self.divide(y, column, palette);
        self.name_setting("Kruthi", y + 8.0);
        let version = concat!("Version ", env!("CARGO_PKG_VERSION"), ", beta");
        let x = left + self.cv.text_in(left, y + 8.0, ROW, version, BODY, palette.ink) + 30.0;
        let shows_credits = self.settings_page.shows_credits;
        let words = if shows_credits { "Hide credits" } else { "Credits" };
        self.hover_button((x, y + 8.0, ROW), words, BODY, palette.ink, Action::ToggleCredits);
        y += 8.0 + ROW;
        if shows_credits {
            for words in CREDITS {
                y = self.paragraph(words, left, y + 2.0, room.min(470.0), palette.quiet) + 8.0;
            }
        }
        y += 8.0;
        self.name_setting("Start again", y + 8.0);
        if self.settings_page.before.is_some() {
            let words = "Everything is back as it was.";
            let x = left + self.cv.text_in(left, y + 8.0, ROW, words, BODY, palette.ink) + 24.0;
            self.link((x, y + 8.0, ROW), "Undo", BODY, palette.ink, Action::UndoReset);
        } else {
            let words = "Put every setting back";
            self.hover_button((left, y + 8.0, ROW), words, BODY, palette.ink, Action::ResetSettings);
        }
        y + 16.0 + ROW
    }

    /// Size, spacing and margins. Returns where they end.
    fn draw_page_settings(&mut self, mut y: f32, left: f32) -> f32 {
        let tall = CONTROL_ROW + 14.0;
        let row = |y: f32| y + (CONTROL_ROW - ROW) * 0.5;
        y += 10.0;
        self.name_setting("Size", row(y));
        self.draw_sizes(left, left + 380.0, y);
        y += tall;
        self.name_setting("Line spacing", row(y));
        self.draw_lines(left, y, PICTURE);
        y += tall;
        self.name_setting("Margins", row(y));
        self.draw_margins(left, y, PICTURE);
        y += tall;
        self.name_setting("Line ends", row(y));
        self.draw_aligns(left, y, PICTURE);
        y += tall;
        self.name_setting("Weight", row(y));
        self.draw_weights(left, y, PICTURE);
        y += tall;
        self.name_setting("Letter spacing", row(y));
        self.draw_letter_spaces(left, y, PICTURE);
        y += tall;
        self.name_setting("Word spacing", row(y));
        self.draw_word_spaces(left, y, PICTURE);
        y + tall
    }

    fn name_setting(&mut self, name: &str, y: f32) {
        let quiet = self.palette().quiet;
        self.cv.text_in(EDGE, y, ROW, name, BODY, quiet);
    }

    /// A line between two groups of settings.
    fn divide(&mut self, y: f32, column: f32, palette: &Palette) -> f32 {
        self.cv.rule(EDGE, y + 26.0, column - EDGE - 40.0, palette.line);
        y + 49.0
    }

    fn paragraph(&mut self, words: &str, x: f32, mut y: f32, width: f32, ink: Ink) -> f32 {
        for line in self.cv.setter.wrap(words, SMALL, width) {
            self.cv.text_in(x, y, 25.0, &line, SMALL, ink);
            y += 25.0;
        }
        y
    }

    /// A setting and its choices, with a line under the chosen one. Returns where it ends.
    fn offer(&mut self, name: &str, offers: &[Offer], top: f32, room: f32) -> f32 {
        let palette = self.palette();
        let mut y = top + 8.0;
        self.name_setting(name, y);
        let left = EDGE + NAMES;
        let mut x = left;
        for &(words, t, is_chosen, choice) in offers {
            let width = self.text_width(words, t);
            if x > left && x + width > left + room {
                x = left;
                y += ROW;
            }
            // On the baseline of the name, whatever the size.
            let shift = self.cv.setter.baseline(BODY, ROW) - self.cv.setter.baseline(t, ROW);
            let place = (x, y + shift, ROW);
            let ink = if is_chosen { palette.ink } else { palette.quiet };
            self.button(place, words, t, ink, Action::Choose(choice));
            if is_chosen {
                // Below the letters of Kannada that hang from the line.
                let drop = if is_kannada(words) { 7.0 } else { 0.0 };
                self.underline(x, place.1 + drop, ROW, width, t, ink);
            }
            x += width + 32.0;
        }
        y + ROW + 8.0
    }

    fn draw_papers(&mut self, y: f32, room: f32, palette: &Palette) -> f32 {
        self.name_setting("Background", y);
        let count = Paper::ALL.len() as f32;
        let size = ((room + 13.0) / count - 13.0).min(66.0);
        let mut x = EDGE + NAMES;
        let t = Type::size(13.0);
        let current = self.paper();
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
            self.zone(Rect::new(x, y, size, size + 31.0), Action::Choose(Choice::Paper(paper)));
            x += size + 13.0;
        }
        y + size + 31.0
    }

    /// Move the page as far as it takes to see the hours that were just opened, once it is known
    /// how long the page is. `bottom` is where the window ends.
    fn show_hours(&mut self, at: f32, bottom: f32) {
        if !std::mem::take(&mut self.settings_page.is_hour_new) {
            return;
        }
        let below = self.settings_page.hours_end + 24.0 - bottom;
        if below > 0.0 {
            self.scroll_to(ScrollId::Settings, at + below);
            self.is_moving = true;
        }
    }

    /// From when until when it is night, and the hours of the day while one is chosen.
    fn draw_hours(&mut self, mut y: f32, left: f32, palette: &Palette) -> f32 {
        let (from, until) = (self.settings.night_from, self.settings.night_until);
        let open = self.settings_page.hour;
        let mut x = left;
        for (words, hour, end) in [("From", from, NightEnd::From), ("until", until, NightEnd::Until)] {
            x += self.cv.text_in(x, y, ROW, words, BODY, palette.ink) + 7.0;
            x += self.link((x, y, ROW), &clock(hour), BODY, palette.ink, Action::OpenHours(end)) + 7.0;
        }
        y += ROW;
        let Some(end) = open else { return y };
        let current = if end == NightEnd::From { from } else { until };
        for hour in 0..24_u8 {
            let place = (left + f32::from(hour % 6) * 78.0, y + f32::from(hour / 6) * 36.0, 36.0);
            let choice = Action::Choose(match end {
                NightEnd::From => Choice::NightFrom(hour),
                NightEnd::Until => Choice::NightUntil(hour),
            });
            if hour == current {
                self.link(place, &clock(hour), SMALL, palette.ink, choice);
            } else {
                self.hover_button(place, &clock(hour), SMALL, palette.quiet, choice);
            }
        }
        self.settings_page.hours_end = y + 4.0 * 36.0;
        self.settings_page.hours_end
    }

    /// How the text of a book is set, at `points`.
    fn sample_type(&self, points: f32) -> Type {
        let Settings { face, weight, .. } = self.settings;
        let t = Type::size(points * face.scale()).face(face);
        Type { spacing: self.settings.spacing(), bolder: weight.added(), ..t }
    }

    /// A page as it will look, with a marked passage and a note.
    fn draw_sample(&mut self, area: Rect) {
        let said = self.cv.said.take();
        let paper = self.paper();
        let palette = paper.palette();
        self.cv.push_clip(area);
        self.cv.fill(area, palette.page);
        let (points, leading) = self.settings.measures(false);
        let t = self.sample_type(points);
        let x = area.x + 58.0;
        let width = (area.w - 116.0).min(440.0);
        let mark = Colour::Yellow.ink(paper == Paper::Night);
        let space = self.text_width("a b", t) - self.text_width("ab", t);
        let mut y = 125.0;
        let mut note_at = None;
        let mut is_marked = false;
        for (nth, paragraph) in SAMPLE.iter().enumerate() {
            let indent = if nth == 0 { 0.0 } else { points * 1.2 };
            // The words of each line, with whether they are marked.
            let mut lines: Vec<Vec<(&str, f32, bool)>> = vec![Vec::new()];
            let mut used = indent;
            for word in paragraph.split(' ') {
                is_marked |= word.starts_with('|');
                let plain = word.trim_matches('|');
                let word_width = self.text_width(plain, t);
                if used + word_width > width {
                    lines.push(Vec::new());
                    used = 0.0;
                }
                used += word_width + space;
                if let Some(line) = lines.last_mut() {
                    line.push((plain, word_width, is_marked));
                }
                is_marked &= !word.ends_with('|');
            }
            let count = lines.len();
            for (i, line) in lines.into_iter().enumerate() {
                let start = if i == 0 { indent } else { 0.0 };
                let words: f32 = line.iter().map(|w| w.1).sum();
                let gaps = line.len().saturating_sub(1).max(1) as f32;
                let is_ragged = i + 1 == count || self.settings.align() == Align::Ragged;
                let gap = if is_ragged { space } else { (width - start - words) / gaps };
                let mut places = Vec::new();
                let mut left = x + start;
                for &(word, word_width, marked) in &line {
                    places.push((word, left, word_width, marked));
                    left += word_width + gap;
                }
                let mut marked = places.iter().filter(|p| p.3);
                if let Some(first) = marked.next() {
                    let last = marked.next_back().unwrap_or(first);
                    self.cv.fill(Rect::new(first.1, y, last.1 + last.2 - first.1, leading - 1.0), mark);
                    note_at.get_or_insert(y);
                }
                for (word, left, ..) in places {
                    self.cv.text_in(left, y, leading, word, t, palette.ink);
                }
                y += leading;
            }
        }
        let beside = x + width + 20.0;
        let room = area.x + area.w - beside - 20.0;
        if let Some(mut y) = note_at.filter(|_| room >= 90.0) {
            for line in self.cv.setter.wrap(SAMPLE_NOTE, Type::page(18.0), room.min(150.0)) {
                self.cv.text_in(beside, y + 4.0, 22.0, &line, Type::page(18.0), palette.red);
                y += 22.0;
            }
        }
        y += 44.0;
        let t = t.kannada(self.settings.kannada);
        for line in SAMPLE_KANNADA {
            self.cv.text_in(x, y, leading * 1.2, line, t, palette.ink);
            y += leading * 1.2;
        }
        self.cv.pop_clip();
        self.cv.said = said;
    }
}

/// A folder as people write it, from their own one on.
fn from_home(folder: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty() && !cfg!(windows));
    match home.and_then(|h| folder.strip_prefix(h).ok().map(|f| f.display().to_string())) {
        Some(rest) => format!("~/{rest}"),
        None => folder.display().to_string(),
    }
}
