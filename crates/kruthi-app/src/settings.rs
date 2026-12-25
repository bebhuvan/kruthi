//! How the person likes to read, kept in a small file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::canvas::{Face, Ink, Kannada};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Size {
    Small,
    #[default]
    Medium,
    Large,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Small, Size::Medium, Size::Large];

    pub fn name(self) -> &'static str {
        match self {
            Size::Small => "Small",
            Size::Medium => "Medium",
            Size::Large => "Large",
        }
    }

    /// Type size in Garamond, and the distance from one line to the next.
    pub fn measures(self) -> (f32, f32) {
        match self {
            Size::Small => (20.0, 29.0),
            Size::Medium => (22.0, 32.0),
            Size::Large => (25.0, 36.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Paper {
    /// Files from before White was pure white can say Snow.
    #[default]
    #[serde(alias = "Snow")]
    White,
    /// The soft grey that White was before.
    Mist,
    Sky,
    Lilac,
    Leaf,
    Night,
}

/// When pages turn to [`Paper::Night`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Night {
    #[default]
    Chosen,
    Evenings,
}

impl Night {
    pub const ALL: [Night; 2] = [Night::Chosen, Night::Evenings];

    pub fn name(self) -> &'static str {
        match self {
            Night::Chosen => "When I choose it",
            Night::Evenings => "Every evening",
        }
    }
}

/// How many pages are shown side by side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Pages {
    One,
    Two,
    #[default]
    AsFit,
}

impl Pages {
    pub const ALL: [Pages; 3] = [Pages::One, Pages::Two, Pages::AsFit];

    pub fn name(self) -> &'static str {
        match self {
            Pages::One => "One",
            Pages::Two => "Two",
            Pages::AsFit => "Whatever fits",
        }
    }
}

/// What Kruthi opens with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Start {
    #[default]
    LastBook,
    Shelves,
}

impl Start {
    pub const ALL: [Start; 2] = [Start::LastBook, Start::Shelves];

    pub fn name(self) -> &'static str {
        match self {
            Start::LastBook => "The book I was reading",
            Start::Shelves => "My shelves",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Covers {
    #[default]
    AsTheyCame,
    Plain,
}

impl Covers {
    pub const ALL: [Covers; 2] = [Covers::AsTheyCame, Covers::Plain];

    pub fn name(self) -> &'static str {
        match self {
            Covers::AsTheyCame => "As they came",
            Covers::Plain => "All plain",
        }
    }
}

/// An hour of the day in words.
pub fn clock(hour: u8) -> String {
    let half = if hour % 24 < 12 { "am" } else { "pm" };
    format!("{} {half}", (hour + 11) % 12 + 1)
}

/// What a passage is marked with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Colour {
    #[default]
    Yellow,
    Pink,
    Green,
    Blue,
}

impl Colour {
    pub const ALL: [Colour; 4] = [Colour::Yellow, Colour::Pink, Colour::Green, Colour::Blue];

    /// As it is saved with a mark.
    pub fn name(self) -> &'static str {
        match self {
            Colour::Yellow => "yellow",
            Colour::Pink => "pink",
            Colour::Green => "green",
            Colour::Blue => "blue",
        }
    }

    /// Marks from elsewhere can have other colours, which are shown as yellow.
    pub fn named(name: &str) -> Self {
        Self::ALL.into_iter().find(|c| c.name() == name).unwrap_or_default()
    }

    pub const fn ink(self, is_night: bool) -> Ink {
        Ink::new(match (self, is_night) {
            (Colour::Yellow, false) => 0xf9e88a,
            (Colour::Pink, false) => 0xf5c6d2,
            (Colour::Green, false) => 0xc4e4b8,
            (Colour::Blue, false) => 0xb7d8f2,
            (Colour::Yellow, true) => 0x51481a,
            (Colour::Pink, true) => 0x5a303e,
            (Colour::Green, true) => 0x2a4a35,
            (Colour::Blue, true) => 0x284662,
        })
    }
}

/// The colours of one paper.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub page: Ink,
    pub ink: Ink,
    pub quiet: Ink,
    /// Links and the notes they lead to.
    pub blue: Ink,
    /// The person's own notes, and what cannot be undone.
    pub red: Ink,
}

impl Paper {
    pub const ALL: [Paper; 6] =
        [Paper::White, Paper::Mist, Paper::Sky, Paper::Lilac, Paper::Leaf, Paper::Night];

    pub fn name(self) -> &'static str {
        match self {
            Paper::White => "White",
            Paper::Mist => "Mist",
            Paper::Sky => "Sky",
            Paper::Lilac => "Lilac",
            Paper::Leaf => "Leaf",
            Paper::Night => "Night",
        }
    }

    pub const fn palette(self) -> Palette {
        let (page, ink, quiet, blue, red) = match self {
            Paper::White => (0xffffff, 0x14161a, 0x5a5f67, 0x1f3f9c, 0xa3182c),
            Paper::Mist => (0xeff0f1, 0x14161a, 0x5a5f67, 0x1f3f9c, 0xa3182c),
            Paper::Sky => (0xdde7ef, 0x10202c, 0x49596a, 0x1b3a94, 0x96152a),
            Paper::Lilac => (0xd9d5e3, 0x1d1830, 0x565069, 0x1f3f9c, 0xa3182c),
            Paper::Leaf => (0xd8e4db, 0x13211a, 0x46584d, 0x1c3c8e, 0x96152a),
            Paper::Night => (0x14161b, 0xc9ccd2, 0x8b9099, 0x93aef0, 0xee8c94),
        };
        Palette {
            page: Ink::new(page),
            ink: Ink::new(ink),
            quiet: Ink::new(quiet),
            blue: Ink::new(blue),
            red: Ink::new(red),
        }
    }
}

/// A new value for one of the [`Settings`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Face(Face),
    Kannada(Kannada),
    Size(Size),
    Paper(Paper),
    Night(Night),
    NightFrom(u8),
    NightUntil(u8),
    Pages(Pages),
    Start(Start),
    Covers(Covers),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub face: Face,
    pub kannada: Kannada,
    pub size: Size,
    pub paper: Paper,
    pub night: Night,
    /// The hours when the evening begins and the night ends, from 0 to 23.
    pub night_from: u8,
    pub night_until: u8,
    pub pages: Pages,
    pub start: Start,
    pub covers: Covers,
    /// Marks and notes are left out of the pages.
    pub hides_notes: bool,
    /// The colour a passage was marked in last.
    pub colour: Colour,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            face: Face::default(),
            kannada: Kannada::default(),
            size: Size::default(),
            paper: Paper::default(),
            night: Night::default(),
            night_from: 20,
            night_until: 6,
            pages: Pages::default(),
            start: Start::default(),
            covers: Covers::default(),
            hides_notes: false,
            colour: Colour::default(),
        }
    }
}

impl Settings {
    pub fn choose(&mut self, choice: Choice) {
        match choice {
            Choice::Face(face) => self.face = face,
            Choice::Kannada(kannada) => self.kannada = kannada,
            Choice::Size(size) => self.size = size,
            Choice::Paper(paper) => self.paper = paper,
            Choice::Night(night) => self.night = night,
            Choice::NightFrom(hour) => self.night_from = hour,
            Choice::NightUntil(hour) => self.night_until = hour,
            Choice::Pages(pages) => self.pages = pages,
            Choice::Start(start) => self.start = start,
            Choice::Covers(covers) => self.covers = covers,
        }
    }

    /// Whether pages turn dark by themselves at `hour`.
    pub fn is_evening(&self, hour: u8) -> bool {
        let (from, until) = (self.night_from, self.night_until);
        let is_between = if from <= until {
            (from..until).contains(&hour)
        } else {
            hour >= from || hour < until
        };
        self.night == Night::Evenings && is_between
    }

    /// The saved settings, or the usual ones if there are none that can be read.
    pub fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::library::write_whole(path, serde_json::to_string_pretty(self)?.as_bytes())
    }
}
