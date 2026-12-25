//! How the person likes to read, kept in a small file.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::canvas::{Face, Ink};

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
    #[default]
    White,
    Snow,
    Sky,
    Lilac,
    Leaf,
    Night,
}

/// The colours of one paper.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub page: Ink,
    pub ink: Ink,
    pub quiet: Ink,
    /// Links and the notes they lead to.
    pub blue: Ink,
}

impl Paper {
    pub const ALL: [Paper; 6] =
        [Paper::White, Paper::Snow, Paper::Sky, Paper::Lilac, Paper::Leaf, Paper::Night];

    pub fn name(self) -> &'static str {
        match self {
            Paper::White => "White",
            Paper::Snow => "Snow",
            Paper::Sky => "Sky",
            Paper::Lilac => "Lilac",
            Paper::Leaf => "Leaf",
            Paper::Night => "Night",
        }
    }

    pub const fn palette(self) -> Palette {
        let (page, ink, quiet, blue) = match self {
            Paper::White => (0xeff0f1, 0x14161a, 0x5a5f67, 0x1f3f9c),
            Paper::Snow => (0xffffff, 0x14161a, 0x5a5f67, 0x1f3f9c),
            Paper::Sky => (0xdde7ef, 0x10202c, 0x49596a, 0x1b3a94),
            Paper::Lilac => (0xd9d5e3, 0x1d1830, 0x565069, 0x1f3f9c),
            Paper::Leaf => (0xd8e4db, 0x13211a, 0x46584d, 0x1c3c8e),
            Paper::Night => (0x14161b, 0xc9ccd2, 0x8b9099, 0x93aef0),
        };
        Palette {
            page: Ink::new(page),
            ink: Ink::new(ink),
            quiet: Ink::new(quiet),
            blue: Ink::new(blue),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub face: Face,
    pub size: Size,
    pub paper: Paper,
}

impl Settings {
    /// The saved settings, or the usual ones if there are none that can be read.
    pub fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        // Written beside the old file first, so a crash cannot leave half a file.
        let new = path.with_extension("new");
        std::fs::write(&new, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(new, path)
    }
}
