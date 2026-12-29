//! Reading aloud, a sentence at a time, with the voices that the system has.
//!
//! The window speaks. It is asked for one sentence, and says when it has ended. Kruthi has no
//! voices of its own, and never uses one that needs the internet.

use std::ops::Range;

use super::{is_kannada, Action, App, Leaf, Rect, Sheet, BODY, SMALL};
use crate::app::Request;
use crate::settings::{Choice, Pace};

/// Longer sentences are divided, as some voices refuse them. In characters.
const LONGEST: usize = 600;

/// A sentence for the window to speak.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Speech {
    /// To know it by when it ends.
    pub id: u32,
    pub text: String,
    /// Such as `kn`.
    pub language: String,
    /// In percent of how fast people usually speak.
    pub pace: u16,
}

/// How the speaking of a sentence ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spoken {
    Done,
    /// The system has no voice for its language, or none at all.
    NoVoice,
    /// The voice could not say it.
    Failed,
    /// Something else is to be heard, such as a call.
    Stopped,
}

/// The book is being read aloud.
pub(crate) struct Aloud {
    id: u32,
    chapter: u32,
    text: Vec<char>,
    /// The sentence that is spoken now.
    now: Range<usize>,
    language: &'static str,
}

/// Words that end in a full stop, but not a sentence.
const SHORT: [&str; 14] =
    ["mr", "mrs", "ms", "dr", "st", "prof", "rev", "col", "capt", "gen", "no", "vs", "etc", "i.e"];

/// The first sentence at or after `from` that has something to say.
fn sentence(text: &[char], from: usize) -> Option<Range<usize>> {
    let start = (from..text.len()).find(|&i| text[i].is_alphanumeric())?;
    // With what opens it, such as a quotation mark.
    let opens = |c: char| !c.is_whitespace() && !c.is_alphanumeric();
    let start = (from..start).rev().take_while(|&i| opens(text[i])).last().unwrap_or(start);
    let mut end = start;
    while end < text.len() {
        let c = text[end];
        end += 1;
        if c == '\n' {
            break;
        }
        if matches!(c, '.' | '!' | '?' | '।' | '॥' | '…') {
            let closes = |c: &char| matches!(c, '.' | '!' | '?' | '”' | '’' | '"' | '\'' | ')' | ']' | '»' | '…');
            end += text[end..].iter().take_while(|c| closes(c)).count();
            let is_end = text.get(end).is_none_or(|c| c.is_whitespace());
            if is_end && !(c == '.' && is_short(&text[start..end])) {
                break;
            }
        }
        if end - start >= LONGEST {
            // Between words, and after a comma if there is one.
            let part = &text[start..end];
            let half = LONGEST / 2;
            let at = |f: fn(&char) -> bool| part.iter().rposition(f).filter(|&at| at > half);
            let cut = at(|c| matches!(c, ',' | ';' | ':' | '—')).or_else(|| at(|c| c.is_whitespace()));
            return Some(start..cut.map_or(end, |cut| start + cut + 1));
        }
    }
    Some(start..end)
}

/// Whether this ends in a name such as "J." or a title such as "Mr."
fn is_short(text: &[char]) -> bool {
    let word = text.iter().rev().skip(1).take_while(|c| !c.is_whitespace() && !matches!(c, '“' | '‘' | '('));
    let word: String = word.collect::<Vec<_>>().into_iter().rev().collect::<String>().to_lowercase();
    let is_initial = word.chars().count() == 1 && word.chars().all(|c| c.is_alphabetic() && c != 'i');
    is_initial && !is_kannada(&word) || SHORT.contains(&word.as_str())
}

impl App {
    pub fn is_reading_aloud(&self) -> bool {
        self.aloud.is_some()
    }

    /// Start with the page that is shown, or stop.
    pub(crate) fn toggle_aloud(&mut self) {
        if self.aloud.is_some() {
            return self.stop_aloud();
        }
        let Some(reader) = &mut self.reader else { return };
        reader.panel = None;
        reader.marks.close();
        self.notice = None;
        self.phone.has_buttons = false;
        let place = self.first_shown();
        self.read_aloud_from(place);
    }

    pub(crate) fn stop_aloud(&mut self) {
        if self.aloud.take().is_some() {
            self.requests.push(Request::Hush);
            if let Some(reader) = &mut self.reader {
                reader.hit = None;
            }
        }
    }

    /// The window has spoken a sentence, or could not.
    pub fn spoken(&mut self, id: u32, how: Spoken) {
        // An earlier one can end after it was stopped.
        let Some(aloud) = self.aloud.as_ref().filter(|a| a.id == id) else { return };
        let notice = match how {
            Spoken::Done => None,
            Spoken::NoVoice => {
                let language = if aloud.language == "kn" { "Kannada" } else { "this book" };
                Some(format!("There is no voice for {language} on this device. {HOW_TO_GET_ONE}"))
            }
            Spoken::Failed => Some("The voice of this device could not read this.".into()),
            Spoken::Stopped => Some("Reading aloud has stopped.".into()),
        };
        if notice.is_some() {
            self.stop_aloud();
            self.notice = notice;
            return;
        }
        let (at, next) = ((aloud.chapter, aloud.now.start as u32), (aloud.chapter, aloud.now.end as u32));
        // If the person went to another page meanwhile, it goes on from there.
        let place = if self.shows_place(at) { next } else { self.first_shown() };
        self.read_aloud_from(place);
    }

    /// Where the pages that are shown begin.
    fn first_shown(&mut self) -> (u32, u32) {
        let viewport = self.sheet().viewport;
        let Some(reader) = &self.reader else { return (0, 0) };
        let Leaf::Page { chapter, page } = reader.at else { return (0, 0) };
        let content = self.engine.get_page(&reader.book_id, chapter, page, viewport);
        content.map_or((reader.place.chapter, reader.place.offset), |c| (chapter, c.char_offset_start))
    }

    fn shows_place(&mut self, (chapter, offset): (u32, u32)) -> bool {
        let viewport = self.sheet().viewport;
        let Some(id) = self.reader.as_ref().map(|r| r.book_id.clone()) else { return false };
        self.shown_leaves().into_iter().any(|leaf| {
            let Leaf::Page { chapter: on, page } = leaf else { return false };
            let content = (on == chapter).then(|| self.engine.get_page(&id, on, page, viewport));
            content.and_then(Result::ok).is_some_and(|c| {
                (c.char_offset_start..c.char_offset_end.max(c.char_offset_start + 1)).contains(&offset)
            })
        })
    }

    fn read_aloud_from(&mut self, (mut chapter, offset): (u32, u32)) {
        let Some(reader) = &self.reader else { return self.stop_aloud() };
        let (book, chapters) = (reader.book_id.clone(), reader.chapters);
        let last = self.aloud.take();
        let id = last.as_ref().map_or(self.last_speech, |a| a.id).wrapping_add(1);
        self.last_speech = id;
        let mut from = offset as usize;
        let was_speaking = last.is_some();
        let mut text = last.filter(|a| a.chapter == chapter).map(|a| a.text);
        while chapter < chapters {
            let chars = text.take().unwrap_or_else(|| {
                self.engine.chapter_text(&book, chapter).unwrap_or_default().chars().collect()
            });
            let Some(now) = sentence(&chars, from) else {
                chapter += 1;
                from = 0;
                continue;
            };
            let words: String = chars[now.clone()].iter().filter(|c| **c != '\u{AD}').collect();
            let language = if is_kannada(&words) { "kn" } else { "en" };
            if !self.shows_place((chapter, now.start as u32)) {
                self.go_to((chapter, now.start as u32), false);
            }
            if let Some(reader) = &mut self.reader {
                reader.hit = Some((chapter, now.start as u32, now.end as u32));
            }
            let text = words.split_whitespace().collect::<Vec<_>>().join(" ");
            let pace = self.settings.pace.percent();
            self.requests.push(Request::Say(Speech { id, text, language: language.into(), pace }));
            self.aloud = Some(Aloud { id, chapter, text: chars, now, language });
            return;
        }
        // The book has ended.
        if was_speaking {
            self.requests.push(Request::Hush);
        }
        if let Some(reader) = &mut self.reader {
            reader.hit = None;
        }
    }

    /// In the place of the page numbers, while the book is read aloud.
    pub(super) fn draw_aloud(&mut self, sheet: &Sheet) {
        let palette = self.palette();
        let (left, right, top) = if self.is_phone() {
            (sheet.x[0], sheet.x[0] + sheet.width, self.number_top() - 5.0)
        } else {
            let last = sheet.x[usize::from(sheet.is_double)] + sheet.width;
            (sheet.x[0], last, self.cv.height - 56.0)
        };
        self.button((left, top, 40.0), "Stop reading", BODY, palette.ink, Action::ReadAloud);
        // The pace that it has, between slower and faster.
        let pace = self.settings.pace;
        let mut x = right;
        for (words, other) in [("Faster", pace.other(1)), ("Slower", pace.other(-1))] {
            x -= self.text_width(words, SMALL);
            match other {
                Some(other) => {
                    let choice = Action::Choose(Choice::Pace(other));
                    self.button((x, top, 40.0), words, SMALL, palette.quiet, choice);
                }
                None => {
                    self.cv.text_in(x, top, 40.0, words, SMALL, palette.quiet.faded(0.4));
                }
            }
            x -= 24.0;
        }
    }

    /// The words that start it, at the right of the ones for all settings.
    pub(super) fn draw_read_aloud(&mut self, right: f32, top: f32, height: f32) {
        let ink = self.palette().ink;
        let words = if self.aloud.is_some() { "Stop reading" } else { "Read aloud" };
        let x = right - self.text_width(words, BODY);
        let area = Rect::new(x - 6.0, top, right - x + 12.0, height);
        self.cv.text_in(x, top, height, words, BODY, ink);
        self.zone(area, Action::ReadAloud);
    }
}

#[cfg(target_os = "android")]
const HOW_TO_GET_ONE: &str = "Voices are added in the settings of the phone, under text to speech.";
#[cfg(target_os = "linux")]
const HOW_TO_GET_ONE: &str = "On Linux, install Speech Dispatcher and eSpeak NG.";
#[cfg(not(any(target_os = "android", target_os = "linux")))]
const HOW_TO_GET_ONE: &str = "Voices are added in the system's settings for speech.";

impl Pace {
    /// One step slower or faster, unless there is none.
    fn other(self, by: i32) -> Option<Pace> {
        let at = Pace::ALL.iter().position(|p| *p == self)? as i32 + by;
        Pace::ALL.get(usize::try_from(at).ok()?).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sentences(text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let (mut from, mut all) = (0, Vec::new());
        while let Some(range) = sentence(&chars, from) {
            assert!(range.end > from, "it does not move on");
            from = range.end;
            all.push(chars[range].iter().collect::<String>().trim().to_string());
        }
        all
    }

    #[test]
    fn sentences_end_where_a_person_would_stop() {
        assert_eq!(
            sentences("“Well, Mr. J. Watson?” I asked. “No!”\n\nCHAPTER II\n* * *\nIt cost 3.50 then. Was it I. Yes"),
            [
                "“Well, Mr. J. Watson?”",
                "I asked.",
                "“No!”",
                "CHAPTER II",
                "It cost 3.50 then.",
                "Was it I.",
                "Yes"
            ]
        );
        assert_eq!(sentences("ಊರಿನಲ್ಲಿ ಒಂದು ಮನೆ. ಅಜ್ಜಿ ಬಂದಳು।"), ["ಊರಿನಲ್ಲಿ ಒಂದು ಮನೆ.", "ಅಜ್ಜಿ ಬಂದಳು।"]);
        assert!(sentences(" \n— … \n").is_empty());
    }

    #[test]
    fn very_long_sentences_are_divided_between_words() {
        let text = "word, and ".repeat(200);
        let all = sentences(&text);
        assert!(all.len() > 2 && all.iter().all(|s| s.chars().count() <= LONGEST));
        assert_eq!(all.join(" "), text.trim());
        // Without a place to divide, it still ends.
        assert_eq!(sentences(&"a".repeat(1500)).len(), 3);
    }
}
