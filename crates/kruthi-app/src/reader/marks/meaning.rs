//! What a chosen word means, from the dictionaries that the person has added.
//!
//! Kruthi never uses the internet. A dictionary is fetched by the browser, and its file is then
//! chosen here.

use kruthi_core::{Dictionaries, KruthiError, WordEntry};

use super::{is_kannada, Action, App, Ink, Rect, Sheet, Type};
use crate::app::{Request, ScrollId};

const BODY: Type = Type::size(16.0);
const SMALL: Type = Type::size(13.0);
/// A dictionary has phrases too, but no sentences.
const MOST_WORDS: usize = 4;
/// Meanings of one word that are shown. Some have a hundred.
const MOST_MEANINGS: usize = 24;
/// Width of the card on a computer, the room inside its edges, and the most it is tall.
const CARD: f32 = 400.0;
const INSIDE: f32 = 22.0;
const TALLEST: f32 = 330.0;
/// Height of the words that can be pressed at the foot of the card.
const FOOT: f32 = 44.0;

/// A dictionary that can be had.
struct Offer {
    language: &'static str,
    name: &'static str,
    about: &'static str,
    address: &'static str,
}

const OFFERS: [Offer; 2] = [
    Offer {
        language: "kn",
        name: "Kannada",
        about: "Alar, by V. Krishna (6 MB)",
        address: "https://github.com/bebhuvan/kruthi/releases/download/dictionaries/kruthi-kannada.dictionary",
    },
    Offer {
        language: "en",
        name: "English",
        about: "Open English WordNet (4 MB)",
        address: "https://github.com/bebhuvan/kruthi/releases/download/dictionaries/kruthi-english.dictionary",
    },
];

/// What is shown about the chosen words.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Lookup {
    words: String,
    language: &'static str,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Answer {
    Found { entries: Vec<WordEntry>, credit: String },
    /// The dictionary does not have it.
    Unknown { name: String },
    /// There is no dictionary for its language yet.
    NoDictionary,
}

/// A line of the card.
struct Line {
    text: String,
    t: Type,
    ink: Ink,
    height: f32,
}

/// The language of some words by their letters, if there can be a dictionary for them.
fn language_of(words: &str) -> Option<&'static str> {
    if words.split_whitespace().count() > MOST_WORDS {
        None
    } else if is_kannada(words) {
        Some("kn")
    } else if words.chars().any(|c| c.is_ascii_alphabetic()) {
        Some("en")
    } else {
        None
    }
}

impl App {
    /// Whether the open passage is short enough to look up.
    pub(super) fn can_look_up(&mut self) -> bool {
        let passage = self.reader.as_ref().and_then(|r| r.marks.passage.clone());
        passage.is_some_and(|p| {
            // A word is seldom longer, and the whole chapter is read to get at the words.
            p.end - p.start <= 100 && language_of(&self.words_of((p.chapter, p.start, p.end))).is_some()
        })
    }

    pub(crate) fn look_up(&mut self) {
        let Some(p) = self.reader.as_ref().and_then(|r| r.marks.passage.clone()) else { return };
        let words = self.words_of((p.chapter, p.start, p.end));
        let Some(language) = language_of(&words) else { return };
        match self.answer(language, &words) {
            Ok(answer) => {
                self.scroll_from(ScrollId::Meaning, 0.0);
                if let Some(marks) = self.marks() {
                    marks.lookup = Some(Lookup { words, language, answer });
                }
            }
            Err(err) => self.notice = Some(format!("The dictionary could not be read ({err}).")),
        }
    }

    fn answer(&mut self, language: &str, words: &str) -> Result<Answer, KruthiError> {
        if self.dictionaries.is_none() {
            self.dictionaries = Some(Dictionaries::open(self.folders.dictionaries())?);
        }
        let Some(all) = &self.dictionaries else { return Ok(Answer::NoDictionary) };
        let Some(info) = all.list()?.into_iter().find(|d| d.language == language) else {
            return Ok(Answer::NoDictionary);
        };
        let entries = all.look_up(language, words)?;
        Ok(if entries.is_empty() {
            Answer::Unknown { name: info.name }
        } else {
            Answer::Found { entries, credit: info.credit }
        })
    }

    pub(crate) fn get_dictionary(&mut self) {
        let lookup = self.reader.as_ref().and_then(|r| r.marks.lookup.as_ref());
        let offer = lookup.and_then(|l| OFFERS.iter().find(|o| o.language == l.language));
        if let Some(offer) = offer {
            self.requests.push(Request::OpenAddress(offer.address.into()));
        }
    }

    /// A dictionary was added, or its file could not be read.
    pub(crate) fn take_dictionary(&mut self, name: Option<String>) {
        match name {
            Some(name) => {
                // What was asked before is answered now.
                if self.reader.as_ref().is_some_and(|r| r.marks.lookup.is_some()) {
                    self.look_up();
                } else {
                    self.notice = Some(format!("{name} is ready. Choose a word in a book, then Meaning."));
                }
            }
            None => self.notice = Some("That is not a dictionary that Kruthi can read.".into()),
        }
    }

    // ── Drawing ──────────────────────────────────────────────────────────────

    fn lookup_lines(&self, width: f32) -> Vec<Line> {
        let Some(lookup) = self.reader.as_ref().and_then(|r| r.marks.lookup.as_ref()) else {
            return Vec::new();
        };
        let palette = self.palette();
        let mut lines: Vec<Line> = Vec::new();
        let mut add = |text: &str, t: Type, ink: Ink, height: f32| {
            if text.is_empty() {
                // Only room.
                return lines.push(Line { text: String::new(), t, ink, height });
            }
            let height = if is_kannada(text) { height * 1.2 } else { height };
            for text in self.cv.setter.wrap(text, t, width) {
                lines.push(Line { text, t, ink, height });
            }
        };
        let (word, text) = (Type::page(24.0), Type::page(18.0));
        match &lookup.answer {
            Answer::Found { entries, credit } => {
                for (i, entry) in entries.iter().enumerate() {
                    if i > 0 {
                        add("", SMALL, palette.quiet, 14.0);
                    }
                    add(&entry.word, word, palette.ink, 34.0);
                    let mut kind = "";
                    for (nth, meaning) in entry.meanings.iter().take(MOST_MEANINGS).enumerate() {
                        if meaning.kind != kind || nth == 0 {
                            let sound = if nth == 0 { entry.sound.as_str() } else { "" };
                            let both = [sound, &meaning.kind].map(str::trim);
                            let both: Vec<_> = both.into_iter().filter(|w| !w.is_empty()).collect();
                            add(&both.join(", "), SMALL, palette.quiet, 24.0);
                            kind = &meaning.kind;
                        }
                        add(&meaning.text, text, palette.ink, 24.0);
                        add("", SMALL, palette.quiet, 8.0);
                    }
                }
                add(credit, SMALL, palette.quiet, 20.0);
            }
            Answer::Unknown { name } => {
                add(&lookup.words, word, palette.ink, 34.0);
                add(&format!("{name} does not have this word."), BODY, palette.quiet, 26.0);
            }
            Answer::NoDictionary if self.import.running > 0 => {
                add("The dictionary is being added.", BODY, palette.ink, 26.0);
            }
            Answer::NoDictionary => {
                let offer = OFFERS.iter().find(|o| o.language == lookup.language);
                if let Some(Offer { name, about, .. }) = offer {
                    add(&format!("You have no {name} dictionary yet"), BODY, palette.ink, 26.0);
                    let words = format!(
                        "There is a free one: {about}. Your browser fetches it, as Kruthi never uses \
                         the internet. When you have the file, choose it here."
                    );
                    add(&words, SMALL, palette.quiet, 22.0);
                }
            }
        }
        lines
    }

    /// Whether one is offered.
    fn has_no_dictionary(&self) -> bool {
        let lookup = self.reader.as_ref().and_then(|r| r.marks.lookup.as_ref());
        self.import.running == 0 && lookup.is_some_and(|l| l.answer == Answer::NoDictionary)
    }

    /// How tall everything is, if it is `width` wide, with room above and below.
    fn lookup_height(&self, width: f32, room: f32) -> f32 {
        let lines: f32 = self.lookup_lines(width).iter().map(|l| l.height).sum();
        2.0 * room + lines + if self.has_no_dictionary() { FOOT + 4.0 } else { 0.0 }
    }

    /// The answer inside `area`, which can be moved if there is more of it.
    fn draw_lookup_in(&mut self, area: Rect, width: f32, room: f32) {
        let left = area.x + (area.w - width) * 0.5;
        let limit = self.lookup_height(width, room) - area.h;
        let at = self.scrolled(ScrollId::Meaning, area, false, limit);
        self.cv.push_clip(area);
        let mut y = area.y + room - at;
        for line in self.lookup_lines(width) {
            if self.cv.shows(&Rect::new(left, y, width, line.height)) {
                self.cv.text_in(left, y, line.height, &line.text, line.t, line.ink);
            }
            y += line.height;
        }
        if self.has_no_dictionary() {
            let ink = self.palette().ink;
            y += 4.0;
            let x = left + self.link((left, y, FOOT), "Get it", BODY, ink, Action::GetDictionary) + 28.0;
            let choose = Action::Request(Request::PickDictionary);
            self.button((x, y, FOOT), "Choose the file", BODY, ink, choose);
        }
        self.cv.pop_clip();
    }

    /// The answer on a card below the line that was chosen, or above it.
    pub(super) fn draw_lookup(&mut self, (side, middle): (usize, f32), sheet: &Sheet) {
        let width = CARD.min(self.cv.width - 32.0);
        let tall = self.lookup_height(width - 2.0 * INSIDE, INSIDE).min(TALLEST);
        let left = (sheet.x[side] + (sheet.width - width) * 0.5).clamp(16.0, self.cv.width - width - 16.0);
        let line = sheet.leading * 0.5 + 6.0;
        let below = middle + line;
        let is_below = below + tall <= self.cv.height - 16.0;
        let top = if is_below { below } else { (middle - line - tall).max(16.0) };
        let area = Rect::new(left, top, width, tall);
        self.draw_raised(area, 14.0);
        self.zone(area, Action::Nothing);
        self.draw_lookup_in(area, width - 2.0 * INSIDE, INSIDE);
    }

    /// How tall the answer is along the foot of a phone, without what the system has there.
    pub(super) fn phone_lookup_height(&self, side: f32) -> f32 {
        let all = self.lookup_height(self.cv.width - 2.0 * side, 16.0);
        all.min((self.cv.height * 0.45).round())
    }

    pub(super) fn draw_phone_lookup(&mut self, top: f32, side: f32) {
        // Below the line at the top of the sheet.
        let area = Rect::new(0.0, top + 1.0, self.cv.width, self.phone_lookup_height(side) - 1.0);
        self.draw_lookup_in(area, self.cv.width - 2.0 * side, 16.0);
    }
}

#[cfg(test)]
mod tests {
    use super::language_of;

    #[test]
    fn only_words_are_looked_up() {
        assert_eq!(language_of("ಮನೆಯಲ್ಲಿ"), Some("kn"));
        assert_eq!(language_of("give up,"), Some("en"));
        assert_eq!(language_of("1913"), None);
        assert_eq!(language_of("a whole line of the book"), None);
    }
}
