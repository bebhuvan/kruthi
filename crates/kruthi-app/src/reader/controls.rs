//! The controls for how pages look. They are the same in the panel of a phone, in the one of
//! a computer, and in the settings.

use std::time::Instant;

use crate::app::{Action, App, ScrollId};
use crate::canvas::{Face, Kannada, Rect, Type};
use crate::settings::{Align, Apart, Choice, Lines, Margins, Paper, Size, Weight};

const SMALL: Type = Type::size(12.0);
/// Height of the cards for the typefaces.
const CARDS: f32 = 76.0;
/// Width of a card on a phone. Part of the fourth can be seen, which tells that there are more.
const CARD: f32 = 96.0;
const GAP: f32 = 10.0;
/// Height of a row that a finger can hit.
pub(crate) const ROW: f32 = 44.0;
/// Width of one picture in a row of them.
pub(crate) const PICTURE: f32 = 46.0;

/// Something that a finger can be drawn along.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Track {
    /// Through the pages of the book.
    Book,
    Size,
}

impl App {
    pub(crate) fn open_book_is_kannada(&self) -> bool {
        self.current_index().is_some_and(|i| self.lib.books[i].is_kannada)
    }

    /// A card for each typeface, with letters set in it. On a phone they are in one row that
    /// moves, and elsewhere in rows of three. Returns where they end.
    fn draw_faces(&mut self, left: f32, right: f32, top: f32) -> f32 {
        let mut end = if !self.is_phone() {
            let width = (right - left - 2.0 * GAP) / 3.0;
            for (i, face) in Face::ALL.into_iter().enumerate() {
                let (row, column) = ((i / 3) as f32, (i % 3) as f32);
                let (x, y) = (left + column * (width + GAP), top + row * (CARDS + GAP));
                self.draw_face(face, Rect::new(x, y, width, CARDS));
            }
            top + 2.0 * CARDS + GAP
        } else {
            let whole = self.cv.width;
            let area = Rect::new(0.0, top - 1.0, whole, CARDS + 2.0);
            let count = Face::ALL.len() as f32;
            let limit = left + count * (CARD + GAP) - GAP + left - whole;
            let at = self.scrolled(ScrollId::Faces, area, true, limit);
            self.cv.push_clip(area);
            for (i, face) in Face::ALL.into_iter().enumerate() {
                let x = left + i as f32 * (CARD + GAP) - at;
                self.draw_face(face, Rect::new(x, top, CARD, CARDS));
            }
            self.cv.pop_clip();
            top + CARDS
        };
        if self.open_book_is_kannada() {
            let y = end + GAP;
            let width = (right - left - 2.0 * GAP) / 3.0;
            for (i, kannada) in Kannada::ALL.into_iter().enumerate() {
                let x = left + i as f32 * (width + GAP);
                self.draw_kannada_face(kannada, Rect::new(x, y, width, 50.0));
            }
            end = y + 50.0;
        }
        end
    }

    /// Begin the row of typefaces where the chosen one can be seen.
    pub(super) fn show_chosen_face(&mut self) {
        let nth = Face::ALL.iter().position(|&f| f == self.settings.face).unwrap_or(0);
        let before = (nth as f32 - 1.0).max(0.0) * (CARD + GAP);
        self.scroll_from(ScrollId::Faces, before);
    }

    fn draw_face(&mut self, face: Face, card: Rect) {
        let palette = self.palette();
        let is_on = face == self.settings.face;
        let ink = if is_on { palette.ink } else { palette.quiet };
        let edge = if is_on { palette.ink } else { palette.line };
        self.cv.round_outline(card, 12.0, if is_on { 1.5 } else { 1.0 }, edge);
        let t = Type::size(30.0 * face.scale()).face(face);
        let x = card.x + (card.w - self.text_width("Aa", t)) * 0.5;
        self.cv.text(x, card.y + 40.0, "Aa", t, palette.ink);
        let name = self.cv.setter.shorten(face.short_name(), SMALL, card.w - 8.0);
        let x = card.x + (card.w - self.text_width(&name, SMALL)) * 0.5;
        self.cv.text(x, card.y + 61.0, &name, SMALL, ink);
        self.zone(card, Action::Choose(Choice::Face(face)));
    }

    fn draw_kannada_face(&mut self, kannada: Kannada, card: Rect) {
        let palette = self.palette();
        let is_on = kannada == self.settings.kannada;
        let ink = if is_on { palette.ink } else { palette.quiet };
        let edge = if is_on { palette.ink } else { palette.line };
        self.cv.round_outline(card, 10.0, if is_on { 1.5 } else { 1.0 }, edge);
        let t = Type::size(16.0).kannada(kannada);
        let x = card.x + (card.w - self.text_width("ಕನ್ನಡ", t)) * 0.5;
        self.cv.text(x, card.y + 23.0, "ಕನ್ನಡ", t, palette.ink);
        let name = self.cv.setter.shorten(kannada.short_name(), SMALL, card.w - 8.0);
        let x = card.x + (card.w - self.text_width(&name, SMALL)) * 0.5;
        self.cv.text(x, card.y + 41.0, &name, SMALL, ink);
        self.zone(card, Action::Choose(Choice::Kannada(kannada)));
    }

    /// The sizes of type along a line, between a small letter and a large one.
    pub(crate) fn draw_sizes(&mut self, left: f32, right: f32, top: f32) {
        let palette = self.palette();
        let middle = top + ROW * 0.5;
        let current = self.settings.size;
        let (small, large) = (Type::size(14.0), Type::size(23.0));
        let from = left + 32.0;
        let to = right - 36.0;
        let at = Size::ALL.iter().position(|&s| s == current).unwrap_or(0);
        let last = Size::ALL.len() - 1;
        let step = (to - from) / last as f32;
        self.cv.text(left, middle + 5.0, "A", small, palette.quiet);
        let x = right - self.text_width("A", large);
        self.cv.text(x, middle + 8.0, "A", large, palette.quiet);
        // The letters lead one size down and up.
        let smaller = Size::ALL[at.saturating_sub(1)];
        let larger = Size::ALL[(at + 1).min(last)];
        self.zone(Rect::new(left - 8.0, top, 40.0 - step * 0.5 + 8.0, ROW), choose(smaller));
        self.zone(Rect::new(to + step * 0.5, top, right + 8.0 - to - step * 0.5, ROW), choose(larger));
        self.cv.rule(from, middle - 0.5, to - from, palette.quiet.faded(0.5));
        for (i, size) in Size::ALL.into_iter().enumerate() {
            let x = from + i as f32 * step;
            self.cv.disc((x, middle), 2.0, palette.quiet);
            self.zone(Rect::new(x - step * 0.5, top, step, ROW), choose(size));
        }
        self.cv.disc((from + at as f32 * step, middle), 9.0, palette.ink);
        self.tracks.push((Rect::new(from, top, to - from, ROW), Track::Size));
    }

    /// A dot of each paper, with a ring around the one that pages have now.
    pub(crate) fn draw_papers_in(&mut self, left: f32, right: f32, top: f32) {
        let palette = self.palette();
        let current = self.paper();
        let (radius, ring) = (14.0, 18.0);
        // The rings, and not the space around them, end where everything else does.
        let step = (right - left - 2.0 * ring) / (Paper::ALL.len() - 1) as f32;
        for (i, paper) in Paper::ALL.into_iter().enumerate() {
            let middle = (left + ring + i as f32 * step, top + ROW * 0.5);
            self.cv.disc(middle, radius, paper.palette().page);
            self.cv.ring(middle, radius, 1.0, palette.quiet.faded(0.4));
            if paper == current {
                self.cv.ring(middle, ring - 0.75, 1.5, palette.ink);
            }
            let area = Rect::new(middle.0 - step * 0.5, top, step, ROW);
            self.zone(area, Action::Choose(Choice::Paper(paper)));
        }
    }

    /// Three pictures of lines that stand closer together or further apart.
    pub(crate) fn draw_lines(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.lines;
        let choices = Lines::ALL.map(|l| (l == current, Choice::Lines(l)));
        self.draw_pictures((left, top, each), &choices, |i| {
            let gap = [3.5, 5.0, 7.0][i];
            [-1.5, -0.5, 0.5, 1.5].map(|n: f32| (n * gap, -9.0, 18.0)).to_vec()
        });
    }

    /// Three pictures of pages with less room at their sides, or more.
    pub(crate) fn draw_margins(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.margins;
        let choices = Margins::ALL.map(|m| (m == current, Choice::Margins(m)));
        self.draw_pictures((left, top, each), &choices, |i| {
            let half = [11.0, 8.0, 5.0][i];
            [-1.5, -0.5, 0.5, 1.5].map(|n: f32| (n * 4.5, -half, 2.0 * half)).to_vec()
        });
    }

    /// Lines that all end at the same place, or where their words do.
    pub(crate) fn draw_aligns(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.align();
        let choices = Align::ALL.map(|a| (a == current, Choice::Align(a)));
        self.draw_pictures((left, top, each), &choices, |i| {
            let widths = [[18.0; 4], [18.0, 12.0, 16.0, 10.0]][i];
            let heights = [-6.75, -2.25, 2.25, 6.75];
            heights.into_iter().zip(widths).map(|(y, width)| (y, -9.0, width)).collect()
        });
    }

    /// A letter with thicker and thicker strokes.
    pub(crate) fn draw_weights(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.weight;
        let choices = Weight::ALL.map(|w| (w == current, Choice::Weight(w)));
        self.draw_pictures((left, top, each), &choices, |_| Vec::new());
        let palette = self.palette();
        for (i, weight) in Weight::ALL.into_iter().enumerate() {
            let t = Type { bolder: weight.added() * 1.6, ..Type::page(24.0) };
            let x = left + (i as f32 + 0.5) * each - self.text_width("a", t) * 0.5;
            let ink = if weight == current { palette.ink } else { palette.quiet };
            self.cv.text(x, top + ROW * 0.5 + 5.0, "a", t, ink);
        }
    }

    /// Three letters that stand further and further apart.
    pub(crate) fn draw_letter_spaces(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.letters;
        let choices = Apart::ALL.map(|a| (a == current, Choice::Letters(a)));
        self.draw_pictures((left, top, each), &choices, |_| Vec::new());
        let palette = self.palette();
        for (i, apart) in Apart::ALL.into_iter().enumerate() {
            let t = Type::page(17.0).tracked([0.0, 0.1, 0.22][i]);
            let x = left + (i as f32 + 0.5) * each - self.text_width("abc", t) * 0.5;
            let ink = if apart == current { palette.ink } else { palette.quiet };
            self.cv.text(x, top + ROW * 0.5 + 5.0, "abc", t, ink);
        }
    }

    /// Lines of words that stand further and further apart.
    pub(crate) fn draw_word_spaces(&mut self, left: f32, top: f32, each: f32) {
        let current = self.settings.words;
        let choices = Apart::ALL.map(|a| (a == current, Choice::Words(a)));
        self.draw_pictures((left, top, each), &choices, |i| {
            let gap = [2.5, 4.5, 7.5][i];
            let word = (22.0 - 2.0 * gap) / 3.0;
            let starts = [0.0, 1.0, 2.0].map(|n: f32| -11.0 + n * (word + gap));
            [-4.5, 0.0, 4.5].iter().flat_map(|&y| starts.map(|x| (y, x, word))).collect()
        });
    }

    /// Choices as small pictures of lines, each `(y, x, width)` around its middle, side by side
    /// in one frame, `each` as wide.
    fn draw_pictures(
        &mut self,
        (left, top, each): (f32, f32, f32),
        choices: &[(bool, Choice)],
        lines: impl Fn(usize) -> Vec<(f32, f32, f32)>,
    ) {
        let palette = self.palette();
        let width = choices.len() as f32 * each;
        self.cv.round_outline(Rect::new(left, top, width, ROW), 12.0, 1.0, palette.line);
        for (i, &(is_on, choice)) in choices.iter().enumerate() {
            let area = Rect::new(left + i as f32 * each, top, each, ROW);
            let ink = if is_on { palette.ink } else { palette.quiet };
            let middle = (area.x + each * 0.5, top + ROW * 0.5);
            for (y, x, width) in lines(i) {
                self.cv.fill(Rect::new(middle.0 + x, middle.1 + y - 0.75, width, 1.5), ink);
            }
            if is_on {
                self.cv.round_outline(area, 12.0, 1.5, palette.ink);
            }
            self.zone(area, Action::Choose(choice));
        }
    }

    /// Everything about type and page, from `top` down. Returns where it ends.
    pub(super) fn draw_type_controls(&mut self, left: f32, right: f32, mut top: f32) -> f32 {
        let quiet = self.palette().quiet;
        top = self.draw_faces(left, right, top) + 14.0;
        self.draw_sizes(left, right, top);
        top += ROW + 10.0;
        self.draw_papers_in(left - 4.0, right + 4.0, top);
        top += ROW + 18.0;
        let each = PICTURE.min((right - left - 20.0) / 6.0).floor();
        let width = 3.0 * each;
        self.draw_lines(left, top, each);
        self.draw_margins(right - width, top, each);
        top += ROW + 4.0;
        for (words, x) in [("Line spacing", left), ("Margins", right - width)] {
            let x = x + (width - self.text_width(words, SMALL)) * 0.5;
            self.cv.text_in(x, top, 20.0, words, SMALL, quiet);
        }
        top + 20.0
    }

    /// Choose the size nearest to a place along its track.
    pub(crate) fn slide_size(&mut self, part: f32) {
        let last = (Size::ALL.len() - 1) as f32;
        let size = Size::ALL[(part * last).round() as usize];
        if size != self.settings.size {
            self.choose(Choice::Size(size));
            // The pages are counted when the finger has come to rest, and not at every size.
            self.resized_at = Instant::now();
        }
    }
}

fn choose(size: Size) -> Action {
    Action::Choose(Choice::Size(size))
}
