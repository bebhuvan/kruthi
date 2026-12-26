//! Covers: the pictures that came with books, and the plain ones for books without.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{imageops::FilterType, DynamicImage, ImageDecoder, ImageReader};
use kruthi_core::KruthiError;
use vello_cpu::peniko::ImageAlphaType;
use vello_cpu::{PixelMetadata, Pixmap};

use crate::library::write_whole;
use crate::canvas::{is_kannada, Canvas, Ink, Rect, Type};

/// Width of a plain cover for a height of 1.
pub const PLAIN_RATIO: f32 = 2.0 / 3.0;

/// Kept covers are at most this tall, enough for the largest one shown on a sharp screen.
const KEPT_HEIGHT: u32 = 1400;

/// Most memory for a picture while it is read (a cover of 8000 by 8000).
const MAX_PICTURE_BYTES: u64 = 256 * 1024 * 1024;

/// Most memory for pictures ready to be drawn.
const MAX_READY_BYTES: usize = 96 * 1024 * 1024;

/// A plain cover: its name in the library file, its ground and its letters.
pub struct Plain {
    pub name: &'static str,
    pub ground: Ink,
    pub letters: Ink,
}

const fn plain(name: &'static str, ground: u32, letters: u32) -> Plain {
    Plain { name, ground: Ink::new(ground), letters: Ink::new(letters) }
}

pub const PLAIN: [Plain; 8] = [
    plain("blue", 0x34495c, 0xe6edf3),
    plain("green", 0x4c5e50, 0xe8efe8),
    plain("yellow", 0xdcb84f, 0x2a2005),
    plain("red", 0x7c3b36, 0xf6e9e6),
    plain("sky", 0xc9d6df, 0x1d2f3c),
    plain("plum", 0x4a2e3f, 0xf0dfe6),
    plain("orange", 0xa5552e, 0xfff1e9),
    plain("lime", 0xd5dacb, 0x2b331f),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cover {
    /// The one that came with the book.
    Own,
    /// A picture that the person chose.
    Chosen,
    /// One of [`PLAIN`].
    Plain(usize),
}

impl Cover {
    /// The cover saved as `name`, if it is still there, or the usual one for the book.
    pub fn choose(book_id: &str, name: Option<&str>, own: Option<f32>, chosen: Option<f32>) -> Self {
        let usual = Cover::Plain(usual_colour(book_id));
        match name {
            Some("chosen") if chosen.is_some() => Cover::Chosen,
            Some("plain") => usual,
            Some(name) if PLAIN.iter().any(|p| p.name == name) => {
                Cover::Plain(PLAIN.iter().position(|p| p.name == name).unwrap_or(0))
            }
            _ if own.is_some() => Cover::Own,
            _ => usual,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Cover::Own => "own",
            Cover::Chosen => "chosen",
            Cover::Plain(i) => PLAIN[i].name,
        }
    }
}

/// Always the same colour of [`PLAIN`] for a book.
fn usual_colour(book_id: &str) -> usize {
    let hash = book_id.bytes().fold(7_usize, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    hash % PLAIN.len()
}

/// The colour for a new book, which is not one of the few `recent` ones beside it.
pub fn fresh_colour(book_id: &str, recent: &[usize]) -> usize {
    let usual = usual_colour(book_id);
    (0..PLAIN.len())
        .map(|step| (usual + step) % PLAIN.len())
        .find(|colour| !recent.contains(colour))
        .unwrap_or(usual)
}

/// Width for a height of 1 of a picture file, without reading all of it.
pub fn ratio(path: &Path) -> Option<f32> {
    let (w, h) = image::image_dimensions(path).ok()?;
    // A few "covers" are banners or strips. They would push everything else off a shelf.
    (w > 0 && h > 0).then(|| (w as f32 / h as f32).clamp(0.35, 1.2))
}

pub fn decode(data: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PICTURE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // The limit only counts what the decoder needs besides the picture itself.
    if decoder.total_bytes() > MAX_PICTURE_BYTES {
        return None;
    }
    let turned = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    Some(picture)
}

/// Save a cover at a size that is quick to read again.
pub fn keep(data: &[u8], path: &Path) -> Option<()> {
    let mut picture = decode(data)?;
    if picture.height() > KEPT_HEIGHT {
        picture = picture.resize(u32::MAX, KEPT_HEIGHT, FilterType::Lanczos3);
    }
    if picture.width() < 40 || picture.height() < 40 {
        return None; // A placeholder, not a cover.
    }
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
    picture.to_rgb8().write_with_encoder(encoder).ok()?;
    write_whole(path, &out).ok()
}

/// Fit a picture to exactly `width` by `height` pixels.
pub fn ready(picture: &DynamicImage, width: u32, height: u32) -> Option<Pixmap> {
    let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    if w == 0 || h == 0 {
        return None;
    }
    let fitted = if (picture.width(), picture.height()) == (width, height) {
        picture.to_rgba8()
    } else {
        // Shrinking a very large picture in two steps is much faster and looks the same.
        // Either side counts, as a long strip is large too.
        let near = (picture.width().min(width.saturating_mul(3)), picture.height().min(height.saturating_mul(3)));
        let small = (near != (picture.width(), picture.height())).then(|| picture.thumbnail_exact(near.0, near.1));
        small.as_ref().unwrap_or(picture).resize_exact(width, height, FilterType::Lanczos3).to_rgba8()
    };
    let metadata = PixelMetadata {
        may_have_transparency: picture.color().has_alpha(),
        alpha_type: ImageAlphaType::Alpha,
    };
    Some(Pixmap::from_parts(fitted.into_raw(), w, h, metadata))
}

/// The same without stretching it: if the room has another shape, some of it stays empty.
fn ready_whole(picture: &DynamicImage, width: u32, height: u32) -> Option<Pixmap> {
    let (pw, ph) = (picture.width() as f32, picture.height() as f32);
    let scale = (width as f32 / pw.max(1.0)).min(height as f32 / ph.max(1.0));
    let fit = |side: f32, most: u32| ((side * scale).round() as u32).clamp(1, most.max(1));
    let (w, h) = (fit(pw, width), fit(ph, height));
    // A pixel or two is only rounding.
    if w.abs_diff(width) <= 2 && h.abs_diff(height) <= 2 {
        return ready(picture, width, height);
    }
    let small = ready(picture, w, h)?;
    let mut whole = Pixmap::new(u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    let (x, y) = ((width - w) as usize / 2, (height - h) as usize / 2);
    let (w, width) = (w as usize, width as usize);
    for (row, line) in small.data().chunks_exact(w).enumerate() {
        let start = (y + row) * width + x;
        whole.data_mut()[start..start + w].copy_from_slice(line);
    }
    whole.recompute_may_have_transparency();
    Some(whole)
}

/// Which picture, at which size in pixels.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PictureKey {
    pub file: PathBuf,
    /// For a picture inside a book: its address there.
    pub inside: Option<String>,
    pub width: u32,
    pub height: u32,
    /// How often the file has changed since the app was started.
    pub version: u32,
}

/// Pictures ready to be drawn, and those that are being prepared.
#[derive(Default)]
pub struct Pictures {
    ready: HashMap<PictureKey, Entry>,
    clock: u64,
    bytes: usize,
    versions: HashMap<PathBuf, u32>,
    /// To be prepared, for the worker to take.
    pub wanted: Vec<PictureKey>,
}

struct Entry {
    /// `None` while it is being prepared, or if it cannot be read.
    picture: Option<Arc<Pixmap>>,
    used: u64,
}

impl Pictures {
    pub fn get(&mut self, key: PictureKey) -> Option<Arc<Pixmap>> {
        self.clock += 1;
        if let Some(entry) = self.ready.get_mut(&key) {
            entry.used = self.clock;
            return entry.picture.clone();
        }
        self.ready.insert(key.clone(), Entry { picture: None, used: self.clock });
        self.wanted.push(key);
        None
    }

    pub fn version(&self, file: &Path) -> u32 {
        self.versions.get(file).copied().unwrap_or(0)
    }

    /// The same picture at another size, to show in the meantime.
    pub fn any_size(&self, file: &Path) -> Option<Arc<Pixmap>> {
        let version = self.version(file);
        let is_same = |k: &PictureKey| k.file == file && k.version == version;
        let same = self.ready.iter().filter(|(k, e)| is_same(k) && e.picture.is_some());
        same.max_by_key(|(k, _)| k.height).and_then(|(_, e)| e.picture.clone())
    }

    pub fn put(&mut self, key: PictureKey, picture: Option<Pixmap>) {
        let size = |p: &Pixmap| usize::from(p.width()) * usize::from(p.height()) * 4;
        self.bytes += picture.as_ref().map_or(0, size);
        self.clock += 1;
        let entry = Entry { picture: picture.map(Arc::new), used: self.clock };
        if let Some(old) = self.ready.insert(key, entry) {
            self.bytes -= old.picture.as_deref().map_or(0, size);
        }
        while self.bytes > MAX_READY_BYTES {
            let with_picture = self.ready.iter().filter(|(_, e)| e.picture.is_some());
            let Some(oldest) = with_picture.min_by_key(|(_, e)| e.used).map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(old) = self.ready.remove(&oldest) {
                self.bytes -= old.picture.as_deref().map_or(0, size);
            }
        }
    }

    /// Forget a file that has changed.
    pub fn forget(&mut self, file: &Path) {
        // The old picture may still be on its way.
        *self.versions.entry(file.to_path_buf()).or_default() += 1;
        let size = |p: &Pixmap| usize::from(p.width()) * usize::from(p.height()) * 4;
        let mut freed = 0;
        self.ready.retain(|key, entry| {
            let keep = key.file != file;
            if !keep {
                freed += entry.picture.as_deref().map_or(0, size);
            }
            keep
        });
        self.bytes -= freed;
    }
}

/// Draw a plain cover: the title at the top and the author at the foot.
pub fn draw_plain(cv: &mut Canvas, plain: &Plain, title: &str, author: &str, r: Rect) {
    if r.w < 1.0 || r.h < 1.0 {
        return;
    }
    cv.fill(r, plain.ground);
    cv.push_clip(r);
    let words: Vec<&str> = title.split_whitespace().collect();
    let kannada = is_kannada(title);
    let room = r.w * 0.82;
    // As large as the longest word allows.
    let widest = |cv: &Canvas, size: f32| {
        let t = Type::size(size).tracked(-0.01);
        words.iter().map(|w| cv.setter.width(w, t)).fold(1.0, f32::max)
    };
    let usual = r.w * if kannada { 0.13 } else { 0.115 };
    let mut size = usual.min(usual * room / widest(cv, usual)).max(1.0);
    let leading = if kannada { 1.42 } else { 1.14 };
    let lines = loop {
        let t = Type::size(size).tracked(-0.01);
        let lines = if words.len() < 4 {
            words.iter().map(|w| (*w).to_string()).collect()
        } else {
            cv.setter.wrap(title, t, room)
        };
        if lines.len() as f32 * size * leading <= r.h * 0.72 || size < r.w * 0.05 {
            break lines;
        }
        size *= 0.92;
    };
    let t = Type::size(size).tracked(-0.01);
    for (i, line) in lines.iter().enumerate() {
        let top = r.y + r.w * 0.09 + i as f32 * size * leading;
        cv.text_in(r.x + r.w * 0.09, top, size * leading, line, t, plain.letters);
    }
    if r.w >= 100.0 && !author.is_empty() {
        let t = Type::size(r.w * 0.066);
        let height = t.size * if is_kannada(author) { 1.45 } else { 1.3 };
        let lines = cv.setter.wrap(author, t, room);
        let shown = &lines[..lines.len().min(2)];
        for (i, line) in shown.iter().enumerate() {
            let line = cv.setter.shorten(line, t, room);
            let top = r.y + r.h - r.w * 0.09 - (shown.len() - i) as f32 * height;
            cv.text_in(r.x + r.w * 0.09, top, height, &line, t, plain.letters);
        }
    }
    cv.pop_clip();
}

/// Read and fit one picture. Runs on another thread.
pub fn prepare(
    key: &PictureKey,
    mut from_book: impl FnMut(&Path, &str) -> Result<Vec<u8>, KruthiError>,
) -> Option<Pixmap> {
    let data = match &key.inside {
        Some(address) => from_book(&key.file, address).ok()?,
        None => std::fs::read(&key.file).ok()?,
    };
    let picture = decode(&data)?;
    if key.inside.is_some() { ready_whole(&picture, key.width, key.height) } else { ready(&picture, key.width, key.height) }
}
