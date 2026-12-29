//! What is on the screen, in words, for screen readers.
//!
//! The app draws everything itself, so the system cannot see what is a button and what is
//! text. This puts it together from what was drawn: the words, with where they are, and the
//! areas that can be pressed. The window passes it on in the way of its system.

use std::hash::{DefaultHasher, Hash, Hasher};

use super::{Action, App, FieldId, Request, Screen, ScrollId, Zone};
use crate::canvas::{Rect, Said};
use crate::reader::{Leaf, Panel};
use crate::settings::{Align, Choice, Size};

/// Part of the window that an area covers if it lies over everything else.
const WHOLE: f32 = 0.6;
/// Words of this size or larger are the name of what follows.
const HEADING: f32 = 24.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Heading,
    Button,
    /// Its text is typed by the person.
    Field,
    /// The page of the open book.
    Page,
}

/// Something on the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The same for as long as it stays.
    pub id: u64,
    pub kind: Kind,
    pub name: String,
    /// What was typed into a field.
    pub value: String,
    pub area: Rect,
    /// For what can be chosen or switched on: whether it is.
    pub is_on: Option<bool>,
    /// It is said as soon as it appears.
    pub is_news: bool,
}

/// Everything that is on the screen, in the order in which it is read.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Description {
    pub title: String,
    pub nodes: Vec<Node>,
    /// Where the keyboard is, or the page that was just turned to.
    pub focus: Option<u64>,
}

/// What pressing a node does.
#[derive(Debug, Clone)]
pub(super) enum Press {
    Zone(Zone, usize),
    Further { id: ScrollId, by: f32 },
    ShowButtons,
}

fn id_of(what: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    what.hash(&mut hasher);
    // 0 is the window.
    hasher.finish().max(1)
}

fn middle(area: &Rect) -> (f32, f32) {
    (area.x + area.w * 0.5, area.y + area.h * 0.5)
}

fn around(a: &Rect, b: &Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, (a.x + a.w).max(b.x + b.w) - x, (a.y + a.h).max(b.y + b.h) - y)
}

impl App {
    /// A screen reader is listening, or has stopped. Nothing is kept for one otherwise.
    pub fn set_described(&mut self, is_described: bool) {
        self.cv.said = is_described.then(Vec::new);
        self.presses.clear();
    }

    pub fn is_described(&self) -> bool {
        self.cv.said.is_some()
    }

    /// What was last drawn.
    pub fn describe(&mut self) -> Description {
        let said = self.cv.said.clone().unwrap_or_default();
        let zones = self.zones.clone();
        self.presses.clear();
        // With where each comes among the words that were drawn.
        let mut nodes: Vec<(usize, Node)> = Vec::new();
        let mut focus = None;

        let mut words = vec![String::new(); zones.len()];
        let mut plain: Vec<(usize, Said, usize)> = Vec::new();
        for (i, s) in said.into_iter().enumerate() {
            let (x, y) = middle(&s.area);
            if zones.iter().any(|z| self.is_surface(z) && z.area.has(x, y) && z.said > i) {
                continue;
            }
            match zones.iter().rposition(|z| z.area.has(x, y)) {
                Some(top) if self.is_surface(&zones[top]) => {
                    if i >= zones[top].said {
                        join(&mut plain, i, s);
                    }
                }
                Some(top) => {
                    if !words[top].is_empty() {
                        words[top].push(' ');
                    }
                    words[top].push_str(&s.text);
                }
                None => join(&mut plain, i, s),
            }
        }
        for (i, s, _) in plain {
            let is_news = self.notice.as_ref().is_some_and(|n| n.contains(&s.text));
            let kind = if s.size >= HEADING { Kind::Heading } else { Kind::Text };
            let nth = nodes.iter().filter(|(_, n)| n.name == s.text).count();
            let id = id_of((&s.text, nth));
            let node =
                Node { id, kind, name: s.text, value: String::new(), area: s.area, is_on: None, is_news };
            nodes.push((i, node));
        }

        for (i, zone) in zones.iter().enumerate() {
            let nth = zones[..i].iter().filter(|z| z.action == zone.action).count();
            // The letters at either end of the sizes do the same as the steps between them.
            if nth > 0 && matches!(zone.action, Action::Choose(_)) {
                continue;
            }
            if zone.action == Action::Nothing || !self.is_reachable(&zones, i) {
                continue;
            }
            let id = id_of((format!("{:?}", zone.action), nth));
            let (kind, value) = match zone.action {
                Action::Focus(field) => (Kind::Field, self.field_text(field).to_string()),
                _ => (Kind::Button, String::new()),
            };
            let name = self.name_of(zone, &words[i]);
            let is_on = self.is_on(&zone.action);
            let is_chosen = match (self.field, &zone.action) {
                (Some(field), Action::Focus(id)) => field == *id,
                (Some(_), _) => false,
                _ => self.chosen.as_ref().is_some_and(|c| (&c.0, c.1) == (&zone.action, nth)),
            };
            if is_chosen {
                focus = Some(id);
            }
            nodes.push((zone.said, Node { id, kind, name, value, area: zone.area, is_on, is_news: false }));
            self.presses.insert(id, Press::Zone(zone.clone(), nth));
        }
        nodes.sort_by_key(|(at, _)| *at);
        let mut nodes: Vec<Node> = nodes.into_iter().map(|(_, node)| node).collect();

        if let Some(page) = self.page_node() {
            focus = focus.or(Some(page.id));
            nodes.insert(0, page);
            self.add_page_buttons(&mut nodes);
        }
        self.add_scrolling(&zones, &mut nodes);
        Description { title: "Kruthi".into(), nodes, focus }
    }

    /// Do what pressing the node does.
    pub fn press_node(&mut self, id: u64) {
        match self.presses.get(&id).cloned() {
            Some(Press::Zone(zone, _)) if self.is_phone() => {
                // What lies there for a finger can be something else, such as the page itself.
                self.act_for_finger(|app| {
                    app.leave_field();
                    app.press(zone);
                });
            }
            Some(Press::Zone(zone, _)) => {
                self.leave_field();
                self.press(zone);
            }
            Some(Press::Further { id, by }) => self.scrolls.entry(id).or_default().target += by,
            Some(Press::ShowButtons) => self.phone.has_buttons = true,
            None => {}
        }
    }

    /// Move the keyboard to the node.
    pub fn focus_node(&mut self, id: u64) {
        let Some(Press::Zone(zone, nth)) = self.presses.get(&id).cloned() else { return };
        self.leave_field();
        self.field = if let Action::Focus(field) = zone.action { Some(field) } else { None };
        self.chosen = Some((zone.action, nth));
    }

    /// It lies over what was drawn before, and is not itself a button.
    fn is_surface(&self, zone: &Zone) -> bool {
        zone.action == Action::Nothing || self.is_whole(&zone.area)
    }

    fn is_whole(&self, area: &Rect) -> bool {
        area.w * area.h > self.cv.width * self.cv.height * WHOLE
    }

    /// Whether some of the area can be pressed. Smaller buttons can lie on it.
    fn is_reachable(&self, zones: &[Zone], i: usize) -> bool {
        let area = &zones[i].area;
        if area.w < 1.0 || area.h < 1.0 {
            return false;
        }
        if self.is_whole(area) {
            return true;
        }
        let (x, y) = middle(area);
        zones[i + 1..].iter().filter(|z| z.area.has(x, y)).all(|z| {
            z.action != Action::Nothing && z.area.w * z.area.h <= area.w * area.h
        })
    }

    fn name_of(&self, zone: &Zone, words: &str) -> String {
        let title = |id: &str| {
            let book = self.lib.get(id);
            book.map_or_else(String::new, |b| {
                if b.author.is_empty() { b.title.clone() } else { format!("{}, by {}", b.title, b.author) }
            })
        };
        let known = match &zone.action {
            Action::Focus(id) => match id {
                FieldId::Find => "Find a book",
                FieldId::ShelfName => "Name of the shelf",
                FieldId::Title => "Title",
                FieldId::Author => "Author",
                FieldId::Note => "Note",
                FieldId::FindNotes => "Find in your notes",
                FieldId::FindInBook => "Find in this book",
            },
            _ if self.is_whole(&zone.area) => "Close",
            Action::Mark(colour) => return format!("Mark in {}", colour.name()),
            Action::ShowColour(colour) => return format!("Only {} marks", colour.name()),
            Action::OpenBook(id) | Action::TurnRound(id) => {
                // The row of a list says more than the name.
                let title = title(id);
                return if words.len() > title.len() { words.to_string() } else { title };
            }
            Action::ToggleBookmark => "Bookmark this page",
            Action::ToggleNotes => "Show notes",
            Action::TurnOn => "Next page",
            Action::TurnBack => "Previous page",
            Action::Panel(Panel::Type) => "Text and page",
            Action::Panel(Panel::Contents) => "Contents",
            Action::Panel(Panel::Find) => "Find in this book",
            Action::Close => "Close the book",
            Action::Choose(Choice::Size(size)) => {
                return format!("Text size {} of {}", *size as usize + 1, Size::ALL.len());
            }
            Action::Choose(choice) => {
                // Pictures of what they do, or words that do not say what they are about.
                let (about, name) = words_for(choice);
                return if name.is_empty() { format!("{about}: {words}") } else { format!("{about}: {name}") };
            }
            Action::SetCover(_, kind) if words.is_empty() => match kind.as_str() {
                "own" => "Use the cover it came with",
                "chosen" => "Use your picture",
                "plain" => "Use a plain cover",
                colour => return format!("Use a {colour} plain cover"),
            },
            _ if !words.is_empty() => return words.to_string(),
            Action::Search => "Find a book",
            Action::AddBooks | Action::Request(Request::PickFiles) => "Add books",
            Action::OpenSettings => "All settings",
            Action::SetCover(..) => "Use this cover",
            Action::WriteOnPassage | Action::WriteNote(_) => "Change the note",
            Action::FinishNote => "Done",
            Action::Go(Screen::Shelves) | Action::LeaveBook | Action::GoBack => "Back",
            _ => "Button",
        };
        known.into()
    }

    /// Whether something that can be chosen is.
    fn is_on(&mut self, action: &Action) -> Option<bool> {
        Some(match action {
            Action::Choose(Choice::Align(align)) => self.settings.align() == *align,
            Action::Choose(choice) => {
                let mut settings = self.settings;
                settings.choose(*choice);
                settings == self.settings
            }
            Action::ToggleNotes => !self.settings.hides_notes,
            Action::ToggleBookmark => self.is_page_marked(),
            Action::Panel(panel) => self.reader.as_ref()?.panel == Some(*panel),
            _ => return None,
        })
    }

    /// The text of the pages that are shown, so that it is read in one go.
    fn page_node(&mut self) -> Option<Node> {
        if self.screen != Screen::Reading || self.reader.as_ref()?.panel.is_some() {
            return None;
        }
        let leaves = self.shown_leaves();
        let mut text = String::new();
        for leaf in &leaves {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(&match leaf {
                Leaf::Cover => "Cover".to_string(),
                leaf => self.leaf_text(*leaf),
            });
        }
        let id = id_of(format!("page {leaves:?}"));
        let area = self.page_area();
        Some(Node { id, kind: Kind::Page, name: text, value: String::new(), area, is_on: None, is_news: false })
    }

    /// Pages are turned by a finger or the keyboard, which a screen reader takes for itself.
    fn add_page_buttons(&mut self, nodes: &mut Vec<Node>) {
        if self.is_phone() && (self.is_writing() || self.aloud.is_some() || self.has_phone_sheet()) {
            return;
        }
        let has_hidden = self.is_phone() && !self.phone.has_buttons;
        let area = self.page_area();
        let half = area.w * 0.5;
        let mut at = 1.min(nodes.len());
        let mut add = |name: &str, action: Action, area: Rect| {
            let id = id_of(name);
            if nodes.iter().any(|n| n.name == name) {
                return;
            }
            let (kind, value) = (Kind::Button, String::new());
            nodes.insert(at, Node { id, kind, name: name.into(), value, area, is_on: None, is_news: false });
            at += 1;
            let press = match action {
                Action::Nothing => Press::ShowButtons,
                action => Press::Zone(Zone { area, action, cover: None, said: 0 }, 0),
            };
            self.presses.insert(id, press);
        };
        // Below the text, where a finger finds them.
        let below = area.y + area.h;
        add("Next page", Action::TurnOn, Rect::new(area.x + half, below, half, 40.0));
        add("Previous page", Action::TurnBack, Rect::new(area.x, below, half, 40.0));
        if has_hidden {
            add("Show the buttons", Action::Nothing, Rect::new(area.x, 0.0, area.w, area.y));
        }
    }

    /// What has been scrolled out of sight is not on the screen, so there are buttons for more.
    fn add_scrolling(&mut self, zones: &[Zone], nodes: &mut Vec<Node>) {
        for (area, id, is_sideways) in self.scroll_areas.clone() {
            let (x, y) = middle(&area);
            let is_covered = zones.iter().rev().find(|z| z.area.has(x, y)).is_some_and(|z| {
                z.action == Action::Nothing && z.area.w * z.area.h < area.w * area.h
            });
            let Some(scroll) = self.scrolls.get(&id).filter(|_| !is_covered && area.h > 0.0) else { continue };
            let length = if is_sideways { area.w } else { area.h } * 0.8;
            let names = if is_sideways { ["Further right", "Further left"] } else { ["Further down", "Further up"] };
            let can = [scroll.target < scroll.limit - 1.0, scroll.target > 1.0];
            for ((name, can), by) in names.into_iter().zip(can).zip([length, -length]) {
                if !can {
                    continue;
                }
                let node = id_of((name, &id));
                nodes.push(Node {
                    id: node,
                    kind: Kind::Button,
                    name: name.into(),
                    value: String::new(),
                    area: if by > 0.0 {
                        Rect::new(area.x + area.w - 24.0, area.y + area.h - 24.0, 24.0, 24.0)
                    } else {
                        Rect::new(area.x, area.y, 24.0, 24.0)
                    },
                    is_on: None,
                    is_news: false,
                });
                self.presses.insert(node, Press::Further { id: id.clone(), by });
            }
        }
    }
}

/// What a choice is about, and its name where its button may show only a picture.
fn words_for(choice: &Choice) -> (&'static str, &'static str) {
    let three = |nth: usize, names: [&'static str; 3]| names.get(nth).copied().unwrap_or_default();
    match *choice {
        Choice::Face(face) => ("Typeface", face.name()),
        Choice::Kannada(kannada) => ("Kannada typeface", kannada.display_name()),
        Choice::Size(_) => ("Text size", ""),
        Choice::Lines(lines) => ("Space between lines", three(lines as usize, ["close", "usual", "open"])),
        Choice::Margins(margins) => ("Margins", three(margins as usize, ["narrow", "usual", "wide"])),
        Choice::Align(Align::Even) => ("Line ends", "even"),
        Choice::Align(Align::Ragged) => ("Line ends", "uneven"),
        Choice::Weight(weight) => ("Weight of the letters", three(weight as usize, ["usual", "bolder", "boldest"])),
        Choice::Letters(apart) => ("Space between letters", three(apart as usize, ["usual", "wide", "wider"])),
        Choice::Words(apart) => ("Space between words", three(apart as usize, ["usual", "wide", "wider"])),
        Choice::Paper(paper) => ("Paper", paper.name()),
        Choice::Night(night) => ("Night paper", night.name()),
        Choice::NightFrom(_) => ("Night begins", ""),
        Choice::NightUntil(_) => ("Night ends", ""),
        Choice::Pages(pages) => ("Pages side by side", pages.name()),
        Choice::Start(start) => ("Kruthi opens with", start.name()),
        Choice::Covers(covers) => ("Covers", covers.name()),
        Choice::Pace(_) => ("Reading aloud", ""),
        Choice::Finished(finished) => ("Finished books", finished.name()),
    }
}

/// Add words, as another line of the ones before if they stand right below them.
fn join(plain: &mut Vec<(usize, Said, usize)>, i: usize, s: Said) {
    if let Some((_, last, lines)) = plain.last_mut() {
        let bottom = last.area.y + last.area.h;
        let is_next = last.size == s.size
            && (last.area.x - s.area.x).abs() < 1.0
            && (-0.5..1.0).contains(&((s.area.y - bottom) / s.size));
        if is_next && s.size < HEADING {
            last.text.push(' ');
            last.text.push_str(&s.text);
            last.area = around(&last.area, &s.area);
            *lines += 1;
            return;
        }
    }
    plain.push((i, s, 1));
}
