//! Covers: the pictures that came with books, and the plain ones for books without.

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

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

/// Longest side of a picture that is read. Some comics are one strip for each chapter.
const MAX_PICTURE_SIDE: u32 = 1_000_000;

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
///
/// Cached by file length and modification time so reloading a large library does not reopen
/// every cover file on disk.
pub fn ratio(path: &Path) -> Option<f32> {
    type RatioEntry = (u64, Option<SystemTime>, Option<f32>);
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, RatioEntry>>> = OnceLock::new();
    let meta = std::fs::metadata(path).ok()?;
    let stamp = (meta.len(), meta.modified().ok());
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(&(len, modified, value)) = guard.get(path) {
            if (len, modified) == stamp {
                return value;
            }
        }
    }
    let value = image::image_dimensions(path).ok().and_then(|(w, h)| {
        // A few "covers" are banners or strips. They would push everything else off a shelf.
        (w > 0 && h > 0).then(|| (w as f32 / h as f32).clamp(0.35, 1.2))
    });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= 8192 {
            guard.clear();
        }
        guard.insert(path.to_path_buf(), (stamp.0, stamp.1, value));
    }
    value
}

pub fn decode(data: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(data)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PICTURE_BYTES);
    // More than a picture on a page can have.
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    // The limit covers only what decoders need besides the picture itself. A few bytes can claim
    // a picture of many gigabytes, and running out of memory would end the app.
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
        let width = u64::from(picture.width()) * u64::from(KEPT_HEIGHT) / u64::from(picture.height());
        // Nobody sees more of a wide strip.
        let width = width.clamp(1, u64::from(KEPT_HEIGHT) * 3) as u32;
        picture = resized(&picture, width, KEPT_HEIGHT);
    }
    if picture.width() < 40 || picture.height() < 40 {
        return None; // A placeholder, not a cover.
    }
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
    picture.to_rgb8().write_with_encoder(encoder).ok()?;
    write_whole(path, &out).ok()
}

fn resized(picture: &DynamicImage, width: u32, height: u32) -> DynamicImage {
    // Shrinking a very large picture in two steps is much faster and looks the same. In one
    // step, a strip that is long in one direction needs gigabytes.
    let near = (width.saturating_mul(3).min(picture.width()), height.saturating_mul(3).min(picture.height()));
    let small = (near != (picture.width(), picture.height())).then(|| picture.thumbnail_exact(near.0, near.1));
    small.as_ref().unwrap_or(picture).resize_exact(width, height, FilterType::Lanczos3)
}

/// Fit a picture into `width` by `height` pixels. What it leaves free if it has another shape
/// stays clear, on both sides.
pub fn ready(picture: &DynamicImage, width: u32, height: u32) -> Option<Pixmap> {
    let (w, h) = (u16::try_from(width).ok()?, u16::try_from(height).ok()?);
    if w == 0 || h == 0 {
        return None;
    }
    let (across, down) = (f64::from(width) / f64::from(picture.width()), f64::from(height) / f64::from(picture.height()));
    // Up to a pixel or so is lost where sizes are rounded.
    let is_same_shape = (across / down - 1.0).abs() < 0.03 || width.min(height) < 40;
    let (inner_w, inner_h) = if is_same_shape {
        (width, height)
    } else {
        let scale = across.min(down);
        let side = |length: u32, most: u32| ((f64::from(length) * scale).round() as u32).clamp(1, most);
        (side(picture.width(), width), side(picture.height(), height))
    };
    let fitted = if (picture.width(), picture.height()) == (inner_w, inner_h) {
        picture.to_rgba8()
    } else {
        resized(picture, inner_w, inner_h).to_rgba8()
    };
    let is_whole = (inner_w, inner_h) == (width, height);
    let fitted = if is_whole {
        fitted
    } else {
        let mut whole = image::RgbaImage::new(width, height);
        image::imageops::replace(&mut whole, &fitted, i64::from((width - inner_w) / 2), i64::from((height - inner_h) / 2));
        whole
    };
    let metadata = PixelMetadata {
        may_have_transparency: picture.color().has_alpha() || !is_whole,
        alpha_type: ImageAlphaType::Alpha,
    };
    Some(Pixmap::from_parts(fitted.into_raw(), w, h, metadata))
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
    ready(&decode(&data)?, key.width, key.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a PNG of this size, with nothing after it.
    fn png_start(width: u32, height: u32) -> Vec<u8> {
        let mut head = b"IHDR".to_vec();
        head.extend(width.to_be_bytes());
        head.extend(height.to_be_bytes());
        head.extend([8, 6, 0, 0, 0]);
        let mut sum = u32::MAX;
        for byte in &head {
            sum ^= u32::from(*byte);
            for _ in 0..8 {
                sum = if sum & 1 == 1 { (sum >> 1) ^ 0xedb8_8320 } else { sum >> 1 };
            }
        }
        [b"\x89PNG\r\n\x1a\n\0\0\0\x0d", &head[..], &(!sum).to_be_bytes(), b"\0\0\0\0IDAT"].concat()
    }

    #[test]
    fn pictures_that_claim_to_be_huge_are_not_read() {
        let mut gif = b"GIF89a\xff\xff\xff\xff\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0".to_vec();
        gif.extend(b"\xff\xff\xff\xff\0\x02\x02D\x01\0;");
        assert!(decode(&gif).is_none());
        for (width, height) in [(50_000, 50_000), (9_000, 9_000), (1_000_000, 60), (60, 1_000_000)] {
            assert!(decode(&png_start(width, height)).is_none(), "{width}x{height}");
        }
    }

    #[test]
    fn pictures_are_not_stretched() {
        let red = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(100, 50, image::Rgb([200, 0, 0])));
        let clear = |picture: &Pixmap| picture.data().iter().filter(|p| p.a == 0).count();
        // The free half is above and below.
        let fitted = ready(&red, 100, 100).unwrap();
        assert_eq!(clear(&fitted), 100 * 50);
        assert_eq!(fitted.data()[50 * 100].a, 255);
        assert_eq!(clear(&ready(&red, 200, 99).unwrap()), 0);
    }

    #[test]
    fn long_strips_are_fitted_in_little_time() {
        let strip = DynamicImage::ImageLuma8(image::GrayImage::new(50_000, 60));
        let started = std::time::Instant::now();
        assert!(ready(&strip, 300, 1).is_some());
        assert!(started.elapsed().as_secs() < 5);
    }
}
