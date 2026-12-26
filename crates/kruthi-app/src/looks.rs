//! What books look like from the side: how long they are, and the main colour of their covers.
//!
//! Both take a while to find out, so they are kept in a file beside the library. It can be
//! thrown away at any time, and is made again.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use image::DynamicImage;
use serde::{Deserialize, Serialize};

use crate::canvas::Ink;
use crate::covers::{Cover, PLAIN};
use crate::library::{write_whole, Book, Folders};
use crate::worker::LookJob;

/// Words on a page of a printed book, more or less.
const WORDS_ON_A_PAGE: f32 = 300.0;
/// Pages of a book that has not been counted yet.
const USUAL_PAGES: f32 = 250.0;
/// Colours closer to each other than this are the same colour in another light.
const NEAR: i32 = 48;

/// What is known about one book.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub words: Option<u32>,
    /// Main colours of the cover it came with, and of the picture chosen instead.
    pub own: Option<u32>,
    pub chosen: Option<u32>,
}

#[derive(Debug, Default)]
pub struct Looks {
    known: BTreeMap<String, Look>,
    asked: HashSet<String>,
    is_changed: bool,
}

impl Looks {
    /// What was found out before. A file that cannot be read is made again.
    pub fn load(path: &Path) -> Self {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        Self { known: serde_json::from_str(&text).unwrap_or_default(), ..Self::default() }
    }

    /// Save what is new, once everything that was asked for is known.
    pub fn save(&mut self, path: &Path) -> std::io::Result<()> {
        if self.is_changed && self.asked.is_empty() {
            self.is_changed = false;
            write_whole(path, serde_json::to_string(&self.known)?.as_bytes())?;
        }
        Ok(())
    }

    /// The main colour of the cover of a book, if it is known.
    pub fn colour(&self, book: &Book) -> Option<Ink> {
        let look = self.known.get(&book.id).copied().unwrap_or_default();
        match book.cover {
            Cover::Own => look.own.map(Ink::new),
            Cover::Chosen => look.chosen.map(Ink::new),
            Cover::Plain(i) => Some(PLAIN[i].ground),
        }
    }

    /// About how many pages the book would have in print.
    pub fn pages(&self, book: &Book) -> f32 {
        let words = self.known.get(&book.id).and_then(|l| l.words);
        words.map_or(USUAL_PAGES, |w| w as f32 / WORDS_ON_A_PAGE)
    }

    /// What has to be found out about a book, unless it is known or was asked for.
    pub fn missing(&mut self, book: &Book, folders: &Folders) -> Option<LookJob> {
        let look = self.known.get(&book.id).copied().unwrap_or_default();
        if look.words.is_some() && self.colour(book).is_some() || self.asked.contains(&book.id) {
            return None;
        }
        self.asked.insert(book.id.clone());
        let of = |known: Option<u32>, has: Option<f32>, file| {
            (known.is_none() && has.is_some()).then_some(file)
        };
        Some(LookJob {
            book_id: book.id.clone(),
            file: look.words.is_none().then(|| book.file.clone()),
            own: of(look.own, book.own_cover, folders.cover_file(&book.id)),
            chosen: of(look.chosen, book.chosen_cover, folders.chosen_cover_file(&book.id)),
        })
    }

    pub fn learn(&mut self, book_id: String, new: Look) {
        self.asked.remove(&book_id);
        let look = self.known.entry(book_id).or_default();
        look.words = new.words.or(look.words);
        look.own = new.own.or(look.own);
        look.chosen = new.chosen.or(look.chosen);
        self.is_changed = true;
    }

    /// The book has another cover or other contents now.
    pub fn forget(&mut self, book_id: &str) {
        self.is_changed |= self.known.remove(book_id).is_some();
    }
}

/// The colour that most of a cover has. Its edges are left out, as scans often have a border.
pub fn main_colour(picture: &DynamicImage) -> u32 {
    let small = picture.thumbnail_exact(60, 90).to_rgb8();
    let inside = |(x, y): (u32, u32)| (6..54).contains(&x) && (9..81).contains(&y);
    let pixels: Vec<[i32; 3]> = small
        .enumerate_pixels()
        .filter(|(x, y, _)| inside((*x, *y)))
        .map(|(_, _, p)| p.0.map(i32::from))
        .collect();
    let mut groups: BTreeMap<[i32; 3], Vec<[i32; 3]>> = BTreeMap::new();
    for &p in &pixels {
        groups.entry(p.map(|v| v / 32)).or_default().push(p);
    }
    let mean = |group: &[[i32; 3]]| -> [i32; 3] {
        let count = group.len().max(1) as i32;
        [0, 1, 2].map(|i| group.iter().map(|p| p[i]).sum::<i32>() / count)
    };
    let largest = groups.values().max_by_key(|g| g.len()).map_or([128; 3], |g| mean(g));
    // Together with what is just across the border of the group.
    let is_near = |p: &&[i32; 3]| (0..3).all(|i| (p[i] - largest[i]).abs() < NEAR);
    let near: Vec<[i32; 3]> = pixels.iter().filter(is_near).copied().collect();
    let [r, g, b] = if near.is_empty() { largest } else { mean(&near) };
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

fn brightness(rgb: u32) -> f32 {
    let [_, r, g, b] = rgb.to_be_bytes();
    let linear = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

/// How well two colours can be told apart, from 1 to 21, as WCAG counts it.
pub fn contrast(a: Ink, b: Ink) -> f32 {
    let (a, b) = (brightness(a.0), brightness(b.0));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever can be read better on `ground`.
pub fn letters_on(ground: Ink) -> Ink {
    let (white, black) = (Ink::new(0xffffff), Ink::new(0x17181a));
    if contrast(white, ground) >= contrast(black, ground) { white } else { black }
}

/// `colour`, moved towards `ink` until a line of it can be seen on `page`.
pub fn seen_on(colour: Ink, page: Ink, ink: Ink) -> Ink {
    let mix = |part: f32| {
        let (from, to) = (colour.0.to_be_bytes(), ink.0.to_be_bytes());
        let at = |i: usize| {
            (f32::from(from[i]) + (f32::from(to[i]) - f32::from(from[i])) * part).round() as u8
        };
        Ink::new(u32::from_be_bytes([0, at(1), at(2), at(3)]))
    };
    let steps = (0..=20).map(|i| mix(i as f32 / 20.0));
    steps.into_iter().find(|&c| contrast(c, page) >= 3.0).unwrap_or(ink)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Paper;

    #[test]
    fn a_cover_has_the_colour_of_most_of_it() {
        // A red cover with a white border and a dark label.
        let picture = image::RgbImage::from_fn(200, 300, |x, y| {
            if !(12..188).contains(&x) || !(12..288).contains(&y) {
                image::Rgb([255, 255, 255])
            } else if (60..140).contains(&x) && (40..120).contains(&y) {
                image::Rgb([20, 20, 20])
            } else {
                image::Rgb([150, 18, 17])
            }
        });
        let colour = main_colour(&DynamicImage::ImageRgb8(picture)).to_be_bytes();
        let is_near = |a: u8, b: u8| a.abs_diff(b) < 6;
        assert!(is_near(colour[1], 150) && is_near(colour[2], 18), "{colour:?}");
    }

    #[test]
    fn words_and_lines_can_be_seen_on_every_colour() {
        for step in 0..4096_u32 {
            let part = |shift: u32| ((step >> shift) & 15) * 17;
            let colour = Ink::new(part(8) << 16 | part(4) << 8 | part(0));
            assert!(contrast(letters_on(colour), colour) >= 4.2, "{colour:?}");
            for paper in Paper::ALL {
                let palette = paper.palette();
                let line = seen_on(colour, palette.page, palette.ink);
                assert!(contrast(line, palette.page) >= 3.0, "{colour:?} on {paper:?}");
            }
        }
    }

    #[test]
    fn what_is_known_is_kept() {
        let path = std::env::temp_dir().join(format!("kruthi-looks-{}.json", std::process::id()));
        let mut looks = Looks::load(&path);
        let look = Look { words: Some(90_000), own: Some(0x961211), chosen: None };
        looks.learn("a-book".into(), look);
        looks.learn("a-book".into(), Look { chosen: Some(1), ..Look::default() });
        looks.save(&path).unwrap();
        let mut again = Looks::load(&path);
        assert_eq!(again.known["a-book"], Look { chosen: Some(1), ..look });
        again.forget("a-book");
        assert!(again.known.is_empty());
        std::fs::write(&path, "not json").unwrap();
        assert!(Looks::load(&path).known.is_empty());
        std::fs::remove_file(path).unwrap();
    }
}
