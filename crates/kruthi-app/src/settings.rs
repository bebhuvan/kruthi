//! How the person likes to read, kept in a small file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use kruthi_core::Spacing;

use crate::canvas::{Face, Ink, Kannada};

/// Sizes of type, from one that fills a page to one that can be read without glasses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Size {
    Smallest,
    Smaller,
    Small,
    #[default]
    Medium,
    Large,
    Larger,
    Largest,
    Huge,
}

impl Size {
    pub const ALL: [Size; 8] = [
        Size::Smallest,
        Size::Smaller,
        Size::Small,
        Size::Medium,
        Size::Large,
        Size::Larger,
        Size::Largest,
        Size::Huge,
    ];

    /// Type size in Garamond, and the distance from one line to the next.
    fn measures(self) -> (f32, f32) {
        match self {
            Size::Smallest => (16.0, 23.0),
            Size::Smaller => (18.0, 26.0),
            Size::Small => (20.0, 29.0),
            Size::Medium => (22.0, 32.0),
            Size::Large => (25.0, 36.0),
            Size::Larger => (28.0, 40.0),
            Size::Largest => (33.0, 47.0),
            Size::Huge => (39.0, 55.0),
        }
    }

    /// The same on a phone, which is held closer.
    fn phone_measures(self) -> (f32, f32) {
        match self {
            Size::Smallest => (15.0, 22.0),
            Size::Smaller => (17.0, 24.0),
            Size::Small => (19.0, 27.0),
            Size::Medium => (21.0, 30.0),
            Size::Large => (24.0, 34.0),
            Size::Larger => (27.0, 38.0),
            Size::Largest => (31.0, 43.0),
            Size::Huge => (36.0, 50.0),
        }
    }
}

/// How far apart lines stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Lines {
    Close,
    #[default]
    Usual,
    Open,
}

impl Lines {
    pub const ALL: [Lines; 3] = [Lines::Close, Lines::Usual, Lines::Open];

    fn scale(self) -> f32 {
        match self {
            Lines::Close => 0.88,
            Lines::Usual => 1.0,
            Lines::Open => 1.18,
        }
    }
}

/// How heavy the letters are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Weight {
    #[default]
    Usual,
    Bolder,
    Boldest,
}

impl Weight {
    pub const ALL: [Weight; 3] = [Weight::Usual, Weight::Bolder, Weight::Boldest];

    /// How much thicker strokes are than in the font, in ems.
    pub fn added(self) -> f32 {
        match self {
            Weight::Usual => 0.0,
            Weight::Bolder => 0.014,
            Weight::Boldest => 0.03,
        }
    }
}

/// How fast the book is read aloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Pace {
    Slowest,
    Slow,
    #[default]
    Usual,
    Fast,
    Faster,
    Fastest,
}

impl Pace {
    pub const ALL: [Pace; 6] =
        [Pace::Slowest, Pace::Slow, Pace::Usual, Pace::Fast, Pace::Faster, Pace::Fastest];

    /// Of how fast people usually speak.
    pub fn percent(self) -> u16 {
        match self {
            Pace::Slowest => 60,
            Pace::Slow => 80,
            Pace::Usual => 100,
            Pace::Fast => 125,
            Pace::Faster => 150,
            Pace::Fastest => 200,
        }
    }
}

/// Room between letters, or between words.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Apart {
    #[default]
    Usual,
    Wide,
    Wider,
}

impl Apart {
    pub const ALL: [Apart; 3] = [Apart::Usual, Apart::Wide, Apart::Wider];

    /// In ems, on top of what the font has.
    fn letters(self) -> f32 {
        match self {
            Apart::Usual => 0.0,
            Apart::Wide => 0.04,
            Apart::Wider => 0.1,
        }
    }

    fn words(self) -> f32 {
        match self {
            Apart::Usual => 0.0,
            Apart::Wide => 0.12,
            Apart::Wider => 0.3,
        }
    }
}

/// Room at the sides of a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Margins {
    Narrow,
    #[default]
    Usual,
    Wide,
}

impl Margins {
    pub const ALL: [Margins; 3] = [Margins::Narrow, Margins::Usual, Margins::Wide];

    /// The longest line, in sizes of its type.
    pub fn longest_line(self) -> f32 {
        match self {
            Margins::Narrow => 31.0,
            // About 72 letters, and no more than are easy to follow.
            Margins::Usual => 25.5,
            Margins::Wide => 20.5,
        }
    }

    /// Room at both sides on a phone.
    pub fn on_phone(self) -> f32 {
        match self {
            Margins::Narrow => 16.0,
            Margins::Usual => 26.0,
            Margins::Wide => 42.0,
        }
    }
}

/// Where lines end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Align {
    /// All at the same place, as in most printed books.
    #[default]
    Even,
    /// Where their words do, which leaves the space between words alone.
    Ragged,
}

impl Align {
    pub const ALL: [Align; 2] = [Align::Even, Align::Ragged];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Paper {
    /// Files from before White was pure white can say Snow.
    #[default]
    #[serde(alias = "Snow")]
    White,
    /// A little darker than White, and easier on the eyes in a dim room.
    Soft,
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

/// How books that were read to the end stand on their shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Finished {
    #[default]
    Spines,
    Covers,
}

impl Finished {
    pub const ALL: [Finished; 2] = [Finished::Spines, Finished::Covers];

    pub fn name(self) -> &'static str {
        match self {
            Finished::Spines => "Show their spines",
            Finished::Covers => "Show their covers",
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
    /// Shelves, and lines between things.
    pub line: Ink,
    /// Links and the notes they lead to.
    pub blue: Ink,
    /// The person's own notes, and what cannot be undone.
    pub red: Ink,
}

impl Paper {
    pub const ALL: [Paper; 7] =
        [Paper::White, Paper::Soft, Paper::Mist, Paper::Sky, Paper::Lilac, Paper::Leaf, Paper::Night];

    pub fn name(self) -> &'static str {
        match self {
            Paper::White => "White",
            Paper::Soft => "Soft",
            Paper::Mist => "Mist",
            Paper::Sky => "Sky",
            Paper::Lilac => "Lilac",
            Paper::Leaf => "Leaf",
            Paper::Night => "Night",
        }
    }

    pub const fn palette(self) -> Palette {
        let (page, ink, quiet, line, blue, red) = match self {
            Paper::White => (0xffffff, 0x17181a, 0x63666b, 0xdfe1e3, 0x1f3f9c, 0xa3182c),
            Paper::Soft => (0xf7f7f5, 0x1a1b1c, 0x606367, 0xdcdddc, 0x1f3f9c, 0xa3182c),
            Paper::Mist => (0xebedef, 0x17191c, 0x565a60, 0xd2d5d8, 0x1f3f9c, 0xa3182c),
            Paper::Sky => (0xe1eaf1, 0x12202b, 0x4b5a67, 0xc7d3dd, 0x1b3a94, 0x96152a),
            Paper::Lilac => (0xe7e4ef, 0x1e1a2c, 0x585268, 0xd0cbdc, 0x1f3f9c, 0xa3182c),
            Paper::Leaf => (0xe1eae2, 0x152119, 0x4a5b4f, 0xc7d4c9, 0x1c3c8e, 0x96152a),
            Paper::Night => (0x17191c, 0xc9ccd0, 0x91969c, 0x303338, 0x93aef0, 0xee8c94),
        };
        Palette {
            page: Ink::new(page),
            ink: Ink::new(ink),
            quiet: Ink::new(quiet),
            line: Ink::new(line),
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
    Lines(Lines),
    Margins(Margins),
    Align(Align),
    Weight(Weight),
    Letters(Apart),
    Words(Apart),
    Paper(Paper),
    Night(Night),
    NightFrom(u8),
    NightUntil(u8),
    Pages(Pages),
    Start(Start),
    Covers(Covers),
    Finished(Finished),
    Pace(Pace),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub face: Face,
    pub kannada: Kannada,
    pub size: Size,
    pub lines: Lines,
    pub margins: Margins,
    /// Only once it was chosen, as what suits a page depends on its typeface.
    pub align: Option<Align>,
    pub weight: Weight,
    pub letters: Apart,
    pub words: Apart,
    pub paper: Paper,
    pub night: Night,
    /// The hours when the evening begins and the night ends, from 0 to 23.
    pub night_from: u8,
    pub night_until: u8,
    pub pages: Pages,
    pub start: Start,
    pub covers: Covers,
    pub finished: Finished,
    pub pace: Pace,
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
            lines: Lines::default(),
            margins: Margins::default(),
            align: None,
            weight: Weight::default(),
            letters: Apart::default(),
            words: Apart::default(),
            paper: Paper::default(),
            night: Night::default(),
            night_from: 20,
            night_until: 6,
            pages: Pages::default(),
            start: Start::default(),
            covers: Covers::default(),
            finished: Finished::default(),
            pace: Pace::Usual,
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
            Choice::Lines(lines) => self.lines = lines,
            Choice::Margins(margins) => self.margins = margins,
            Choice::Align(align) => self.align = Some(align),
            Choice::Weight(weight) => self.weight = weight,
            Choice::Letters(letters) => self.letters = letters,
            Choice::Words(words) => self.words = words,
            Choice::Paper(paper) => self.paper = paper,
            Choice::Night(night) => self.night = night,
            Choice::NightFrom(hour) => self.night_from = hour,
            Choice::NightUntil(hour) => self.night_until = hour,
            Choice::Pages(pages) => self.pages = pages,
            Choice::Start(start) => self.start = start,
            Choice::Covers(covers) => self.covers = covers,
            Choice::Finished(finished) => self.finished = finished,
            Choice::Pace(pace) => self.pace = pace,
        }
    }

    /// Type size in Garamond, and the distance from one line to the next.
    pub fn measures(&self, is_phone: bool) -> (f32, f32) {
        let (size, leading) =
            if is_phone { self.size.phone_measures() } else { self.size.measures() };
        (size, (leading * self.lines.scale()).round())
    }

    /// Room between letters and words.
    pub fn spacing(&self) -> Spacing {
        Spacing { letter: self.letters.letters(), word: self.words.words() }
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

    /// Whether the lines of a page end evenly. OpenDyslexic is so wide that even lines have large
    /// gaps between their words, which makes them harder to read for those who need it.
    pub fn align(&self) -> Align {
        let of_face = if self.face == Face::Dyslexic { Align::Ragged } else { Align::Even };
        self.align.unwrap_or(of_face)
    }

    /// The saved settings, or the usual ones if there are none that can be read.
    pub fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if let Ok(settings) = serde_json::from_str(&text) {
            return settings;
        }
        // One of them is not known here, such as a typeface of a newer version. Keep the others.
        let saved: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&text).unwrap_or_default();
        let mut settings = Self::default();
        for (name, value) in saved {
            let Ok(serde_json::Value::Object(mut all)) = serde_json::to_value(settings) else { break };
            all.insert(name, value);
            if let Ok(with) = serde_json::from_value(serde_json::Value::Object(all)) {
                settings = with;
            }
        }
        settings
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        crate::library::write_whole(path, serde_json::to_string_pretty(self)?.as_bytes())
    }
}
