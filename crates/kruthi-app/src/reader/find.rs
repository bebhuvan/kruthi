//! Finding words in the open book.
//!
//! The whole text of the book is read once, away from the window. After that every letter that
//! is typed looks through all of it, so nothing has to be kept in the library for it.

use std::ops::Range;

use super::{entry_at, Leaf, Panel, EDGE, SMALL, TOP};
use crate::app::{Action, App, FieldId, ScrollId};
use crate::canvas::{is_kannada, Rect, Type};
use crate::library::plain_letter;

/// Places that are listed. Nobody reads through more.
const MOST: usize = 500;
/// Letters shown around the words that were found.
const BEFORE: usize = 48;
const AFTER: usize = 90;
/// The most lines of one place in the list.
const LINES: usize = 2;
const WORDS: Type = Type::page(19.0);

/// The text of one chapter, as it is and as it is looked through.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterText {
    text: String,
    plain: String,
}

impl ChapterText {
    pub fn new(text: String) -> Self {
        let plain = plain(&text).map(|p| p.letter).collect();
        Self { text, plain }
    }
}

/// A place where the words stand, with those around them.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Found {
    pub chapter: u32,
    pub start: u32,
    pub end: u32,
    around: String,
    /// The words that were looked for, in bytes of `around`.
    words: Range<usize>,
}

/// One letter as it is looked for, and the characters of the text it stands for.
struct Plain {
    letter: char,
    start: usize,
    end: usize,
}

/// Kannada vowel signs that can also be typed in parts, as the index of the library knows them.
const IN_PARTS: [(char, char, char); 6] = [
    ('\u{0CC6}', '\u{0CC2}', '\u{0CCA}'),
    ('\u{0CCA}', '\u{0CD5}', '\u{0CCB}'),
    ('\u{0CC6}', '\u{0CD5}', '\u{0CC7}'),
    ('\u{0CC6}', '\u{0CD6}', '\u{0CC8}'),
    ('\u{0CBF}', '\u{0CD5}', '\u{0CC0}'),
    ('\u{0CCB}', '\u{0CD5}', '\u{0CCB}'),
];

/// Whether a character only changes how others are drawn or divided.
fn is_unseen(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{200B}'..='\u{200D}' | '\u{2060}' | '\u{FEFF}' | '\u{300}'..='\u{36F}')
}

/// Text without what makes the same words different: capitals, accents, the kind of quotation
/// marks, line breaks, and characters that cannot be seen.
fn plain(text: &str) -> impl Iterator<Item = Plain> + '_ {
    let mut chars = text.chars().enumerate().filter(|&(_, c)| !is_unseen(c)).peekable();
    let mut rest: Vec<Plain> = Vec::new();
    std::iter::from_fn(move || {
        if let Some(next) = rest.pop() {
            return Some(next);
        }
        let (start, mut c) = chars.next()?;
        let mut end = start + 1;
        if c.is_whitespace() || c == '\u{FFFC}' {
            while let Some((at, _)) = chars.next_if(|&(_, c)| c.is_whitespace() || c == '\u{FFFC}') {
                end = at + 1;
            }
            return Some(Plain { letter: ' ', start, end });
        }
        while let Some(&(at, next)) = chars.peek() {
            let Some(&(.., whole)) = IN_PARTS.iter().find(|(a, b, _)| (*a, *b) == (c, next)) else { break };
            (c, end) = (whole, at + 1);
            chars.next();
        }
        // Some capitals have two small letters.
        let small: Vec<char> = c.to_lowercase().map(plain_letter).collect();
        rest.extend(small.into_iter().rev().map(|letter| Plain { letter, start, end }));
        rest.pop()
    })
}

/// Every place where words stand, in reading order, and whether there are more than are listed.
fn find_all(chapters: &[ChapterText], query: &str) -> (Vec<Found>, bool) {
    let query: String = plain(query.trim()).map(|p| p.letter).collect();
    let mut found = Vec::new();
    if query.is_empty() {
        return (found, false);
    }
    for (chapter, text) in chapters.iter().enumerate() {
        let room = MOST + 1 - found.len();
        let hits: Vec<usize> = text.plain.match_indices(&query).map(|(i, _)| i).take(room).collect();
        if hits.is_empty() {
            continue;
        }
        let chars: Vec<char> = text.text.chars().collect();
        for (start, end) in places(&text.text, &hits, query.len()) {
            found.push(around(&chars, chapter as u32, start, end));
        }
        if found.len() > MOST {
            found.truncate(MOST);
            return (found, true);
        }
    }
    (found, false)
}

/// The characters of the text at `hits`, which are bytes of its plain letters.
fn places(text: &str, hits: &[usize], length: usize) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = Vec::with_capacity(hits.len());
    let mut hits = hits.iter().peekable();
    let mut byte = 0;
    let mut open: Option<usize> = None;
    for p in plain(text) {
        if let Some(&hit) = hits.next_if(|&&hit| hit <= byte) {
            open = Some(hit + length);
            out.push((p.start, p.end));
        }
        byte += p.letter.len_utf8();
        if let (Some(until), Some(last)) = (open, out.last_mut()) {
            last.1 = last.1.max(p.end);
            if byte >= until {
                open = None;
                if hits.peek().is_none() {
                    break;
                }
            }
        }
    }
    out
}

fn around(chars: &[char], chapter: u32, start: usize, end: usize) -> Found {
    let end = end.min(chars.len());
    let mut from = start.saturating_sub(BEFORE);
    // From the beginning of a word.
    while from > 0 && from < start && !chars[from - 1].is_whitespace() {
        from += 1;
    }
    let mut to = (end + AFTER).min(chars.len());
    // Up to the end of one.
    while to < chars.len() && to > end && !chars[to].is_whitespace() {
        to -= 1;
    }
    let piece = |range: Range<usize>| -> String {
        let mut out = String::new();
        for &c in &chars[range] {
            match c {
                '\u{AD}' | '\u{FFFC}' => {}
                c if c.is_whitespace() => {
                    if !out.ends_with(' ') {
                        out.push(' ');
                    }
                }
                c => out.push(c),
            }
        }
        out
    };
    let before = piece(from..start);
    let words = piece(start..end);
    let mut text = if from > 0 { "… ".to_string() } else { String::new() };
    text.push_str(before.trim_start());
    let begin = text.len();
    text.push_str(&words);
    let words = begin..text.len();
    text.push_str(piece(end..to).trim_end());
    if to < chars.len() {
        text.push_str(" …");
    }
    Found { chapter, start: start as u32, end: end as u32, around: text, words }
}

/// Everything about finding words in the open book.
#[derive(Default)]
pub(crate) struct Find {
    /// The whole book, once it has been read.
    chapters: Option<Vec<ChapterText>>,
    is_asked: bool,
    found: Vec<Found>,
    has_more: bool,
    /// The one that was gone to last.
    current: Option<usize>,
    /// Lines of each place, for the width they were divided at.
    lines: Vec<Vec<Range<usize>>>,
    lines_for: f32,
}

impl Find {
    /// Whether the book has been read, for tests.
    #[cfg(test)]
    pub fn is_ready(&self) -> bool {
        self.chapters.is_some()
    }
}

impl App {
    pub(super) fn open_find(&mut self) {
        self.field = Some(FieldId::FindInBook);
        let Some(index) = self.current_index() else { return };
        let file = self.lib.books[index].file.clone();
        let Some(reader) = &mut self.reader else { return };
        if !std::mem::replace(&mut reader.find.is_asked, true) {
            self.workers.read(reader.book_id.clone(), file);
        }
    }

    /// The text of a book has been read.
    pub(crate) fn take_text(&mut self, book_id: &str, chapters: Vec<ChapterText>) {
        if let Some(reader) = self.reader.as_mut().filter(|r| r.book_id == book_id) {
            reader.find.chapters = Some(chapters);
            self.find_in_book();
        }
    }

    /// Look again, as other words were typed.
    pub(crate) fn find_in_book(&mut self) {
        let query = self.field_text(FieldId::FindInBook).to_string();
        self.scroll_from(ScrollId::Found, 0.0);
        let Some(reader) = &mut self.reader else { return };
        let Some(chapters) = &reader.find.chapters else { return };
        (reader.find.found, reader.find.has_more) = find_all(chapters, &query);
        reader.find.lines_for = 0.0;
        reader.find.current = None;
        reader.hit = None;
    }

    pub(crate) fn go_to_found(&mut self, nth: usize) {
        let is_double = self.sheet().is_double;
        let Some(reader) = &mut self.reader else { return };
        let Some(place) = reader.find.found.get(nth) else { return };
        let (chapter, start, end) = (place.chapter, place.start, place.end);
        // The list stays beside the page where there is room for both, and the way back leads
        // to where the search began.
        let is_first = reader.find.current.replace(nth).is_none();
        if !is_double {
            reader.panel = None;
            self.field = None;
        }
        self.go_to((chapter, start), is_first || !is_double);
        if let Some(reader) = &mut self.reader {
            reader.hit = Some((chapter, start, end));
        }
    }

    /// The first place, or the one after the last that was gone to.
    pub(crate) fn go_to_next_found(&mut self) {
        let Some(find) = self.reader.as_ref().map(|r| &r.find) else { return };
        if !find.found.is_empty() {
            self.go_to_found(find.current.map_or(0, |at| (at + 1) % find.found.len()));
        }
    }

    /// What there is to say about the search, above its list.
    fn find_words(&self) -> String {
        let Some(find) = self.reader.as_ref().map(|r| &r.find) else { return String::new() };
        if self.field_text(FieldId::FindInBook).trim().is_empty() {
            return String::new();
        }
        if find.chapters.is_none() {
            return "Reading the book …".into();
        }
        match find.found.len() {
            0 => "Not in this book.".into(),
            1 => "In one place".into(),
            n if find.has_more => format!("The first {n} places"),
            n => format!("In {n} places"),
        }
    }

    pub(super) fn draw_find(&mut self, area: Rect) {
        let palette = self.palette();
        let x = area.x + if area.x > 0.0 { 48.0 } else { EDGE };
        let right = area.x + area.w - EDGE;
        self.draw_field(FieldId::FindInBook, Rect::new(x, TOP - 12.0, right - x, 44.0), Type::size(22.0), "Find in this book");
        self.cv.rule(x, TOP + 38.0, right - x, palette.line);
        let words = self.find_words();
        self.cv.text_in(x, TOP + 46.0, 28.0, &words, SMALL, palette.quiet);
        let top = TOP + 86.0;
        self.draw_found(Rect::new(area.x, top, area.w, area.h - top), x, right, 24.0);
    }

    pub(super) fn draw_phone_find(&mut self, side: f32, top: f32) {
        let palette = self.palette();
        let (w, h, insets) = (self.cv.width, self.cv.height, self.phone.insets);
        let words = self.find_words();
        self.cv.text_in(side, top + 8.0, 26.0, &words, Type::size(13.0), palette.quiet);
        let top = top + 42.0;
        let list = Rect::new(0.0, top, w, h - top - insets.keyboard);
        let below = if insets.keyboard > 0.0 { 16.0 } else { insets.bottom + 16.0 };
        self.draw_found(list, side, w - side, below);
    }

    /// The list of places, under the names of their chapters.
    fn draw_found(&mut self, list: Rect, left: f32, right: f32, below: f32) {
        let palette = self.palette();
        let width = right - left;
        let Some(reader) = &mut self.reader else { return };
        let mut find = std::mem::take(&mut reader.find);
        let contents = std::mem::take(&mut reader.contents);
        if find.lines_for != width {
            find.lines_for = width;
            let set = |f: &Found| {
                let mut lines = self.cv.setter.wrap_typed(&f.around, WORDS, width);
                // The words must be in the lines that are shown.
                let at = lines.iter().position(|l| l.end > f.words.start).unwrap_or(0);
                lines.drain(..(at + 1).saturating_sub(LINES));
                lines.truncate(LINES);
                lines
            };
            find.lines = find.found.iter().map(set).collect();
        }
        let leading = |f: &Found| if is_kannada(&f.around) { 32.0 } else { 26.0 };
        let chapters: Vec<Option<usize>> = find.found.iter().map(|f| entry_at(&contents, f.chapter)).collect();
        let is_new = |i: usize| chapters[i].is_some() && (i == 0 || chapters[i] != chapters[i - 1]);
        let height = |i: usize| find.lines[i].len() as f32 * leading(&find.found[i]) + 20.0;
        let heads = (0..find.found.len()).filter(|&i| is_new(i)).count() as f32 * 40.0;
        let total = (0..find.found.len()).map(height).sum::<f32>() + heads + below;
        let at = self.scrolled(ScrollId::Found, list, false, total - list.h);
        let ink = self.chosen_ink();
        self.cv.push_clip(list);
        let mut y = list.y - at;
        for (i, place) in find.found.iter().enumerate() {
            if is_new(i) {
                let name = chapters[i].map_or("", |c| contents[c].1.title.trim());
                if self.cv.shows(&Rect::new(left, y, width, 40.0)) {
                    let name = self.cv.setter.shorten(name, SMALL, width);
                    self.cv.text_in(left, y + 6.0, 30.0, &name, SMALL, palette.quiet);
                }
                y += 40.0;
            }
            let r = Rect::new(left, y, width, height(i));
            y += r.h;
            if !self.cv.shows(&r) {
                continue;
            }
            if find.current == Some(i) {
                self.cv.round_fill(Rect::new(left - 14.0, r.y + 7.0, 3.0, r.h - 14.0), 1.5, palette.ink);
            }
            let leading = leading(place);
            for (n, line) in find.lines[i].iter().enumerate() {
                let top = r.y + 10.0 + n as f32 * leading;
                let (from, to) = (place.words.start.max(line.start), place.words.end.min(line.end));
                if from < to {
                    let x = left + self.text_width(&place.around[line.start..from], WORDS);
                    let wide = self.text_width(&place.around[from..to], WORDS);
                    self.cv.fill(Rect::new(x - 1.0, top + 1.0, wide + 2.0, leading - 2.0), ink);
                }
                self.cv.text_in(left, top, leading, &place.around[line.clone()], WORDS, palette.ink);
            }
            self.zone(Rect::new(left - 14.0, r.y, width + 28.0, r.h), Action::GoToFound(i));
        }
        self.cv.pop_clip();
        if let Some(reader) = &mut self.reader {
            reader.find = find;
            reader.contents = contents;
        }
    }

    /// Whether words are being looked for in the open book.
    pub(crate) fn is_finding(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.panel == Some(Panel::Find))
    }

    /// Show where the words that were gone to stand.
    pub(super) fn draw_hit(&mut self, leaf: Leaf, side: usize, sheet: &super::Sheet) {
        let (Leaf::Page { chapter, page }, Some(reader)) = (leaf, &self.reader) else { return };
        let Some((on, start, end)) = reader.hit.filter(|h| h.0 == chapter) else { return };
        let id = reader.book_id.clone();
        let ink = self.chosen_ink();
        let rects = self.engine.passage_rects(&id, on, page, sheet.viewport, start, end);
        for r in rects.unwrap_or_default() {
            let r = Rect::new(sheet.x[side] + r.x, sheet.top + r.y + 1.0, r.width, r.height - 2.0);
            self.cv.fill(r, ink);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, query: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let (found, _) = find_all(&[ChapterText::new(text.into())], query);
        for f in &found {
            let words: String = chars[f.start as usize..f.end as usize].iter().collect();
            assert!(f.around[f.words.clone()].starts_with(words.chars().next().unwrap()));
        }
        found.iter().map(|f| chars[f.start as usize..f.end as usize].iter().collect()).collect()
    }

    #[test]
    fn words_are_found_however_they_are_written() {
        let text = "Charlotte Brontë’s sea.\n  The SEA,\nthe  deep\u{AD}est sea";
        assert_eq!(found(text, "sea"), ["sea", "SEA", "sea"]);
        assert_eq!(found(text, "bronte's"), ["Brontë’s"]);
        assert_eq!(found(text, "the deepest"), ["the  deep\u{AD}est"]);
        assert_eq!(found(text, "Bronte\u{308}"), ["Brontë"]);
        assert!(found(text, "  ").is_empty());
        assert!(found(text, "lake").is_empty());
        assert_eq!(found("İstanbul", "stanbul"), ["stanbul"]);
    }

    #[test]
    fn kannada_is_found_in_either_spelling() {
        // The vowel of ಕೊ as one sign, and as two.
        assert_eq!(found("ಒಂದು ಕೊಡೆ", "ಕ\u{0CC6}\u{0CC2}ಡೆ"), ["ಕೊಡೆ"]);
        assert_eq!(found("ಒಂದು ಕ\u{0CC6}\u{0CC2}ಡೆ", "ಕೊಡೆ"), ["ಕ\u{0CC6}\u{0CC2}ಡೆ"]);
        assert_eq!(found("ರಾಜ್\u{200C}ಕುಮಾರ್", "ರಾಜ್ಕುಮಾರ್"), ["ರಾಜ್\u{200C}ಕುಮಾರ್"]);
    }

    #[test]
    fn a_word_that_is_everywhere_is_listed_only_so_often() {
        let chapters = [ChapterText::new("a ".repeat(400)), ChapterText::new("a ".repeat(400))];
        let (found, has_more) = find_all(&chapters, "a");
        assert_eq!((found.len(), has_more, found[MOST - 1].chapter), (MOST, true, 1));
    }

    #[test]
    fn the_words_around_begin_with_a_whole_one() {
        let text = format!("{}needle{}", "straw ".repeat(30), " straw".repeat(30));
        let (found, _) = find_all(&[ChapterText::new(text)], "needle");
        let around = &found[0].around;
        assert!(around.starts_with("… straw") && around.ends_with("straw …"), "{around}");
        assert_eq!(&found[0].around[found[0].words.clone()], "needle");
    }
}
