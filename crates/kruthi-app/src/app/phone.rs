//! Kruthi on a phone: touch, going back, typing, and what the system around it needs to know.
//!
//! The library, the reader and everything they do are the same as on a computer. Only the
//! screens and the input differ. The screens are in `library_screens/phone.rs` and
//! `reader/phone.rs`.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use kruthi_core::is_dictionary;

use crate::canvas::Rect;
use crate::reader::Track;
use super::{Action, App, Field, FieldId, Input, Screen, ScrollId, Zone};
use crate::settings::Paper;

/// Windows narrower than this get the screens of a phone.
const PHONE: f32 = 600.0;
/// How far a finger moves before it is no longer a tap.
const SLOP: f32 = 8.0;
/// How long a finger rests on a word before it marks it.
const HOLD: Duration = Duration::from_millis(400);
/// How quickly a list that was thrown slows down.
const FRICTION: f32 = 3.2;
/// Speeds in logical pixels a second.
const FASTEST: f32 = 6000.0;
const THROWN: f32 = 120.0;

/// Parts of the screen that the system draws over, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Insets {
    pub top: f32,
    pub bottom: f32,
    /// Height of the keyboard, from the bottom of the screen.
    pub keyboard: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    Down,
    Move,
    Up,
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
enum Gesture {
    /// Not known yet. Ends as a tap if the finger does not move.
    Open,
    /// It stopped something that was moving, and does nothing else.
    Caught,
    Scroll { id: ScrollId, is_sideways: bool, from: f32 },
    Page,
    /// Drawn along something that has a value at every place.
    Slide { track: Track, area: Rect },
    /// The panel for type is pulled down.
    Panel,
    /// It rested on a word, and marks from there on.
    Marking,
    /// Nothing here can be moved that way.
    Lost,
}

#[derive(Debug, Clone, PartialEq)]
struct Finger {
    start: (f32, f32),
    last: (f32, f32),
    at: f32,
    speed: (f32, f32),
    gesture: Gesture,
    /// Since when it rests on words of a book.
    held_since: Option<Instant>,
}

/// What only a phone needs to remember.
#[derive(Debug, Clone, Default)]
pub(crate) struct Phone {
    pub insets: Insets,
    finger: Option<Finger>,
    /// A list that keeps moving after it was let go, and its speed.
    thrown: Option<(ScrollId, bool, f32)>,
    /// How far the page has been pulled to the side.
    pub shift: f32,
    /// Where the page is moving to by itself: 1 for the next one, -1 for the one before.
    pub settling: Option<i32>,
    /// Where a finger on the line at the foot would lead, as a part of the book.
    pub seek: Option<f32>,
    /// How far the panel for type is below its place.
    pub lowered: f32,
    /// The buttons above the page are shown.
    pub has_buttons: bool,
    /// The book was found in the list of all books.
    from_all: bool,
    /// Height of what scrolls, as it was last drawn.
    pub below: f32,
    /// How far the page has moved up, to keep a marked passage in sight above what covers it.
    pub raised: f32,
    /// A finger has just begun to mark words, which can be felt.
    has_caught_word: bool,
    /// Where the caret was put by touch, in UTF-16 units.
    caret: Option<usize>,
}

impl Phone {
    /// Whether a finger holds the panel for type.
    pub fn is_pulling(&self) -> bool {
        self.finger.as_ref().is_some_and(|f| f.gesture == Gesture::Panel)
    }

    pub(super) fn hold_at(&self) -> Option<Instant> {
        let finger = self.finger.as_ref().filter(|f| f.gesture == Gesture::Open)?;
        finger.held_since.map(|at| at + HOLD)
    }
}

impl App {
    /// Whether the window is as narrow as a phone.
    pub fn is_phone(&self) -> bool {
        self.cv.width < PHONE
    }

    pub fn set_insets(&mut self, insets: Insets) {
        self.phone.insets = insets;
    }

    pub fn is_reading(&self) -> bool {
        self.screen == Screen::Reading && !self.phone.has_buttons && !self.has_panel()
    }

    /// Whether the screen is dark, so that the system's own signs should be light.
    pub fn is_dark(&self) -> bool {
        self.shows_paper() && self.paper() == Paper::Night
    }

    pub fn is_importing(&self) -> bool {
        self.import.running > 0
    }

    /// Add books that were chosen in the system's file picker or sent by another app, which is
    /// also possible while another book is read.
    pub fn receive(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if files.iter().all(|f| is_dictionary(f)) {
            return self.add(files); // The word that it was for is still waiting.
        }
        if self.screen == Screen::Reading {
            self.close_reader();
        }
        self.add(files);
        self.go(Screen::Add);
    }

    /// Whether a book is open on screen, even while its buttons or a panel are shown.
    pub fn is_book_open(&self) -> bool {
        self.screen == Screen::Reading
    }

    pub(crate) fn draw_phone(&mut self) {
        match self.screen.clone() {
            Screen::Shelves => self.draw_phone_shelves(),
            Screen::Shelf(kind) => self.draw_phone_shelf(&kind),
            Screen::Book(id) => self.draw_phone_book(&id),
            Screen::All => self.draw_phone_all(),
            Screen::Notes => self.draw_phone_notebook(),
            Screen::Settings => self.draw_phone_settings(),
            Screen::Add => self.draw_phone_add(),
            Screen::Arrivals => self.draw_phone_arrivals(),
            Screen::Edit(id) => self.draw_phone_edit(&id),
            Screen::Removed(id) => self.draw_phone_removed(&id),
            Screen::Reading => self.draw_phone_reading(),
        }
    }

    /// How far something is scrolled, and where it is going.
    #[cfg(test)]
    pub(crate) fn scroll_of(&self, id: &ScrollId) -> (f32, f32) {
        self.scrolls.get(id).map_or((0.0, 0.0), |s| (s.at, s.target))
    }

    // ── Typing ───────────────────────────────────────────────────────────────

    /// The field that is being typed in, and its text.
    pub fn typing(&self) -> Option<(&'static str, &str)> {
        let id = self.field?;
        let name = match id {
            FieldId::Find => "find",
            FieldId::ShelfName => "shelf",
            FieldId::Title => "title",
            FieldId::Author => "author",
            FieldId::Note => "note",
            FieldId::FindNotes => "find notes",
            FieldId::FindInBook => "find in book",
        };
        Some((name, self.field_text(id)))
    }

    /// Take the text from the system's keyboard, with the caret in UTF-16 units.
    pub fn set_typed(&mut self, text: &str, caret: usize) {
        let Some(id) = self.field else { return };
        let mut before = String::new();
        let mut after = String::new();
        let mut units = 0;
        for c in text.chars() {
            let side = if units < caret { &mut before } else { &mut after };
            units += c.len_utf16();
            side.extend(super::in_paragraph(c));
        }
        let field = Field { caret: before.len(), text: before + &after };
        if self.fields.insert(id, field.clone()).is_none_or(|old| old.text != field.text) {
            self.field_changed(id);
        }
    }

    /// Where the system's keyboard should put its caret, once after it was moved by touch.
    pub fn take_caret(&mut self) -> Option<usize> {
        self.phone.caret.take()
    }

    /// Whether a finger has just begun to mark words. True once.
    pub fn take_caught_word(&mut self) -> bool {
        std::mem::take(&mut self.phone.has_caught_word)
    }

    /// The keyboard's own button was pressed.
    pub fn finish_typing(&mut self) {
        if self.field == Some(FieldId::ShelfName) {
            self.do_action(Action::KeepShelf, None);
        } else {
            self.leave_field();
        }
    }

    // ── Going back ───────────────────────────────────────────────────────────

    pub fn can_go_back(&self) -> bool {
        match self.screen {
            Screen::Shelves => false,
            Screen::Add => !self.lib.books.is_empty(),
            _ => true,
        }
    }

    /// Go back as far as the system's own way of going back should. Returns whether there was
    /// anywhere to go.
    pub fn back(&mut self) -> bool {
        if self.field == Some(FieldId::ShelfName) {
            self.do_action(Action::CancelShelf, None);
            return true;
        }
        if !self.can_go_back() {
            return false;
        }
        match self.screen.clone() {
            Screen::Reading => {
                if !self.close_what_covers_the_page() {
                    self.phone.has_buttons = false;
                    self.close_reader();
                    self.field = None;
                }
            }
            Screen::Book(_) if self.phone.from_all => {
                // With what was being looked for.
                let sought = self.fields.get(&FieldId::Find).cloned().unwrap_or_default();
                self.go(Screen::All);
                self.fields.insert(FieldId::Find, sought);
                self.field = None;
            }
            Screen::Settings => self.leave_settings(),
            Screen::Edit(id) => {
                let back = self.before_edit(&id);
                self.go(back);
            }
            _ => self.go(Screen::Shelves),
        }
        true
    }

    /// Where the page for putting a book right was opened from.
    pub(crate) fn before_edit(&self, id: &str) -> Screen {
        let is_new = self.import.new.len() > 1 && self.import.new.iter().any(|n| n == id);
        if is_new { Screen::Arrivals } else { Screen::Book(id.to_string()) }
    }

    // ── Touch ────────────────────────────────────────────────────────────────

    /// A finger, at a place in logical pixels and a time in seconds.
    pub fn touch(&mut self, touch: Touch, x: f32, y: f32, at: f32) {
        match touch {
            Touch::Down => {
                let was_moving = self.phone.thrown.take().is_some();
                // A page that was still on its way arrives at once.
                self.settle_page();
                let gesture = if was_moving { Gesture::Caught } else { Gesture::Open };
                let start = (x, y);
                let speed = (0.0, 0.0);
                let is_on_page = self.is_phone()
                    && self.screen == Screen::Reading
                    && !self.has_panel()
                    && !self.is_writing()
                    && self.zone_at(x, y).is_none()
                    && self.track_at(x, y).is_none();
                let held_since = is_on_page.then(Instant::now);
                self.phone.finger = Some(Finger { start, last: start, at, speed, gesture, held_since });
            }
            Touch::Move => self.drag(x, y, at),
            Touch::Up => {
                self.drag(x, y, at);
                self.let_go(at);
            }
            Touch::Cancel => {
                match self.phone.finger.take().map(|f| f.gesture) {
                    Some(Gesture::Page) => self.phone.settling = Some(0),
                    Some(Gesture::Slide { .. }) => self.phone.seek = None,
                    Some(Gesture::Marking) => {
                        self.end_drag();
                    }
                    _ => {}
                }
            }
        }
    }

    /// Mark the word under a finger that has rested on it. Returns whether it did.
    pub(super) fn hold(&mut self, now: Instant) -> bool {
        if self.phone.hold_at().is_none_or(|at| at > now) {
            return false;
        }
        let Some(mut finger) = self.phone.finger.take() else { return false };
        finger.held_since = None;
        let (x, y) = finger.start;
        // Between two words, the nearest one is meant.
        let is_word = [0.0, -7.0, 7.0, -14.0, 14.0].iter().any(|dx| self.choose_word(x + dx, y));
        if is_word {
            finger.gesture = Gesture::Marking;
            self.phone.has_buttons = false;
            self.phone.has_caught_word = true;
        }
        self.phone.finger = Some(finger);
        is_word
    }

    fn drag(&mut self, x: f32, y: f32, at: f32) {
        let Some(mut finger) = self.phone.finger.take() else { return };
        let seconds = at - finger.at;
        if seconds > 0.0 {
            // Smoothed, as single movements are uneven.
            let mix = |old: f32, step: f32| old * 0.4 + step / seconds * 0.6;
            finger.speed = (
                mix(finger.speed.0, x - finger.last.0),
                mix(finger.speed.1, y - finger.last.1),
            );
            finger.at = at;
            finger.last = (x, y);
        }
        let (dx, dy) = (x - finger.start.0, y - finger.start.1);
        if matches!(finger.gesture, Gesture::Open | Gesture::Caught) && dx.hypot(dy) > SLOP {
            finger.gesture = self.gesture(finger.start, dx, dy);
            // It moves from here on, without a jump.
            finger.start = (x, y);
        }
        match &finger.gesture {
            Gesture::Scroll { id, is_sideways, from } => {
                let moved = if *is_sideways { x - finger.start.0 } else { y - finger.start.1 };
                let scroll = self.scrolls.entry(id.clone()).or_default();
                scroll.at = from - moved;
                scroll.target = scroll.at;
            }
            Gesture::Page => self.pull_page(x - finger.start.0),
            Gesture::Slide { track, area } => self.slide(*track, *area, x),
            Gesture::Panel => self.pull_panel(y - finger.start.1),
            Gesture::Marking => self.drag_to(x, y),
            _ => {}
        }
        self.phone.finger = Some(finger);
    }

    /// What a finger that starts to move does.
    fn gesture(&mut self, (x, y): (f32, f32), dx: f32, dy: f32) -> Gesture {
        let is_sideways = dx.abs() > dy.abs();
        if let Some((area, track)) = self.track_at(x, y).filter(|_| is_sideways) {
            return Gesture::Slide { track, area };
        }
        let under = self.scroll_areas.iter().rev().filter(|(area, ..)| area.has(x, y));
        // The page around a row moves too, when it cannot move the way the finger does.
        let found = under.clone().find(|(_, _, s)| *s == is_sideways);
        if let Some((_, id, is_sideways)) = found.cloned() {
            if matches!(self.screen, Screen::All | Screen::Notes) || self.is_finding() {
                self.field = None; // Makes room by putting the keyboard away.
            }
            let from = self.scrolls.get(&id).map_or(0.0, |s| s.at);
            return Gesture::Scroll { id, is_sideways, from };
        }
        if self.screen == Screen::Reading && is_sideways && !self.has_panel() && !self.is_writing()
        {
            return Gesture::Page;
        }
        if self.screen == Screen::Reading && !is_sideways && self.is_on_panel(y) {
            return Gesture::Panel;
        }
        Gesture::Lost
    }

    fn track_at(&self, x: f32, y: f32) -> Option<(Rect, Track)> {
        // The handle at either end can be taken by its outer half.
        let has = |area: &Rect| Rect::new(area.x - 16.0, area.y, area.w + 32.0, area.h).has(x, y);
        self.tracks.iter().find(|(area, _)| has(area)).copied()
    }

    fn slide(&mut self, track: Track, area: Rect, x: f32) {
        let part = ((x - area.x) / area.w.max(1.0)).clamp(0.0, 1.0);
        match track {
            Track::Book => self.phone.seek = Some(part),
            Track::Size => self.slide_size(part),
        }
    }

    fn let_go(&mut self, at: f32) {
        let Some(finger) = self.phone.finger.take() else { return };
        // A finger that rested before it was lifted throws nothing.
        let is_resting = at - finger.at > 0.08;
        let speed = |v: f32| if is_resting { 0.0 } else { v.clamp(-FASTEST, FASTEST) };
        let (vx, vy) = (speed(finger.speed.0), speed(finger.speed.1));
        match finger.gesture {
            Gesture::Open => self.tap(finger.start.0, finger.start.1),
            Gesture::Scroll { id, is_sideways, .. } => {
                let v = if is_sideways { -vx } else { -vy };
                if v.abs() > THROWN {
                    self.phone.thrown = Some((id, is_sideways, v));
                }
            }
            Gesture::Page => self.let_go_of_page(vx),
            Gesture::Slide { .. } => {
                if let Some(part) = self.phone.seek {
                    self.go_to_part(part);
                }
            }
            Gesture::Panel => self.let_go_of_panel(vy),
            Gesture::Marking => {
                self.end_drag();
            }
            Gesture::Caught | Gesture::Lost => {}
        }
    }

    pub(super) fn tap(&mut self, x: f32, y: f32) {
        if let Some((area, Track::Book)) = self.track_at(x, y) {
            return self.go_to_part(((x - area.x) / area.w.max(1.0)).clamp(0.0, 1.0));
        }
        let is_on_zone = self.zones.iter().any(|z: &Zone| z.area.has(x, y));
        if self.is_phone() && self.screen == Screen::Reading && !is_on_zone {
            return self.tap_page(x, y);
        }
        self.act_for_finger(|app| {
            app.input(Input::Move(x, y));
            app.input(Input::Press);
            app.input(Input::Release);
        });
    }

    /// Do something that was asked for by touch, and see to what only a phone needs.
    pub(super) fn act_for_finger(&mut self, act: impl FnOnce(&mut Self)) {
        let (before, field) = (self.screen.clone(), self.field);
        act(self);
        // Nothing stays under a finger that has left. In the wide reader, the buttons at the
        // top are found by touching near them.
        if self.is_phone() || self.screen != Screen::Reading {
            self.input(Input::Leave);
        }
        if let Some(id) = self.field.filter(|_| self.field == field) {
            let field = &self.fields[&id];
            self.phone.caret = Some(field.text[..field.caret].encode_utf16().count());
        }
        if self.screen != before {
            match self.screen {
                Screen::Book(_) => self.phone.from_all = before == Screen::All,
                // The list comes first, and the keyboard when it is asked for.
                Screen::All | Screen::Notes => self.field = None,
                Screen::Reading => self.phone.has_buttons = false,
                _ => {}
            }
        }
    }

    /// Move on what was thrown. Part of every frame.
    pub(super) fn fling(&mut self) {
        let Some((id, is_sideways, speed)) = self.phone.thrown.take() else { return };
        let scroll = self.scrolls.entry(id.clone()).or_default();
        if scroll.at != scroll.target {
            return; // It has reached the end, and comes to rest there.
        }
        scroll.at += speed * self.seconds;
        scroll.target = scroll.at;
        let speed = speed * (-FRICTION * self.seconds).exp();
        if speed.abs() > 12.0 {
            self.phone.thrown = Some((id, is_sideways, speed));
            self.is_moving = true;
        }
    }
}
