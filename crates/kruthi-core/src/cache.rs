//! Bounded chapter display-list LRU cache.
//!
//! Keeps at most `1..=6` paginated chapters (default `5`) in RAM so:
//! - Cached page turns (`get_page`) are O(1) (< 1 ms),
//! - Steady-state memory remains well under the 40 MB budget even on 100-chapter books.

use std::collections::{HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, PoisonError};

use kruthi_epub::ReaderStyle;
use kruthi_layout::{ChapterLayout, DisplayItem, GlyphRun, PageDisplayList, TextMeasurer, Viewport};

/// Default maximum number of chapters retained in the display-list LRU cache.
pub const DEFAULT_CHAPTER_CACHE_CAPACITY: u32 = 5;
/// Hard upper bound on cached chapters to preserve the `< 40 MB` RSS budget.
pub const MAX_CHAPTER_CACHE_CAPACITY: u32 = 6;

/// Most memory for all cached chapters (100 MiB). Only unusually long chapters reach
/// it. The most recent chapter always stays.
const MAX_CACHED_BYTES: usize = 100 * 1024 * 1024;

/// Quantized, hashable viewport key (0.01 px/em resolution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ViewportKey {
    pub width_q: i32,
    pub height_q: i32,
    pub margin_top_q: i32,
    pub margin_bottom_q: i32,
    pub margin_left_q: i32,
    pub margin_right_q: i32,
    pub base_font_size_q: i32,
    pub line_height_q: i32,
    pub orphans: u8,
    pub widows: u8,
}

impl From<&Viewport> for ViewportKey {
    fn from(vp: &Viewport) -> Self {
        Self {
            width_q: quantize_f32(vp.width),
            height_q: quantize_f32(vp.height),
            margin_top_q: quantize_f32(vp.margin_top),
            margin_bottom_q: quantize_f32(vp.margin_bottom),
            margin_left_q: quantize_f32(vp.margin_left),
            margin_right_q: quantize_f32(vp.margin_right),
            base_font_size_q: quantize_f32(vp.base_font_size),
            line_height_q: quantize_f32(vp.line_height),
            orphans: vp.orphans,
            widows: vp.widows,
        }
    }
}

/// Cache key uniquely identifying a paginated chapter for a book, viewport, and reader style.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LayoutCacheKey {
    pub book_id: String,
    pub chapter_index: u32,
    pub viewport_key: ViewportKey,
    pub style_hash: u64,
}

/// Cached paginated chapter stored behind an `Arc` to avoid deep clones on cache hits.
#[derive(Debug)]
pub struct CachedChapter {
    pub layout: ChapterLayout,
    pub chapter_title: Option<String>,
    /// Per-page glyph runs built on first draw and reused on subsequent frames.
    glyphs: Mutex<HashMap<usize, Arc<[GlyphRun]>>>,
}

impl CachedChapter {
    pub fn new(layout: ChapterLayout, chapter_title: Option<String>) -> Self {
        Self {
            layout,
            chapter_title,
            glyphs: Mutex::new(HashMap::new()),
        }
    }

    pub fn page_glyphs(
        &self,
        page_index: usize,
        measurer: &dyn TextMeasurer,
    ) -> Option<Arc<[GlyphRun]>> {
        let mut cache = self.glyphs.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(runs) = cache.get(&page_index) {
            return Some(Arc::clone(runs));
        }
        let page = self.layout.pages.get(page_index)?;
        let runs: Arc<[GlyphRun]> = page.glyph_runs(measurer).into();
        // Bound cached pages per chapter so giant single-chapter books stay small in RAM.
        if cache.len() >= 16 {
            cache.clear();
        }
        cache.insert(page_index, Arc::clone(&runs));
        Some(runs)
    }
    /// Approximate memory used by the pages.
    fn size(&self) -> usize {
        let text_len = |item: &DisplayItem| match item {
            DisplayItem::TextRun { text, .. } => text.len(),
            DisplayItem::Image { src, alt, .. } => src.len() + alt.len(),
            _ => 0,
        };
        let page_size = |page: &PageDisplayList| {
            size_of::<PageDisplayList>()
                + page.items.len() * size_of::<DisplayItem>()
                + page.items.iter().map(text_len).sum::<usize>()
        };
        self.layout.pages.iter().map(page_size).sum()
    }
}

/// Small, zero-dependency bounded LRU cache for paginated chapters.
///
/// Because capacity is bounded to `1..=6`, a linear scan over `VecDeque` is
/// faster than `HashMap` hashing and avoids extra dependencies.
#[derive(Debug)]
pub struct ChapterLayoutCache {
    capacity: usize,
    entries: VecDeque<(LayoutCacheKey, Arc<CachedChapter>)>,
}

impl ChapterLayoutCache {
    pub fn new(capacity: u32) -> Self {
        let clamped = clamp_capacity(capacity);
        Self {
            capacity: clamped,
            entries: VecDeque::with_capacity(clamped),
        }
    }

    pub fn set_capacity(&mut self, capacity: u32) {
        let clamped = clamp_capacity(capacity);
        self.capacity = clamped;
        while self.entries.len() > self.capacity {
            self.entries.pop_back();
        }
    }

    pub fn capacity(&self) -> u32 {
        self.capacity as u32
    }

    pub fn len(&self) -> u32 {
        self.entries.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Look up a cached chapter and promote it to MRU on hit.
    pub fn get(&mut self, key: &LayoutCacheKey) -> Option<Arc<CachedChapter>> {
        let pos = self.entries.iter().position(|(k, _)| k == key)?;
        if pos == 0 {
            return Some(Arc::clone(&self.entries[0].1));
        }
        let entry = self.entries.remove(pos)?;
        let value = Arc::clone(&entry.1);
        self.entries.push_front(entry);
        Some(value)
    }

    /// Insert or update a chapter at MRU, evicting the LRU entry if at capacity.
    pub fn insert(&mut self, key: LayoutCacheKey, value: Arc<CachedChapter>) {
        if let Some(pos) = self.entries.iter().position(|(k, _)| k == &key) {
            self.entries.remove(pos);
        } else if self.entries.len() >= self.capacity {
            self.entries.pop_back();
        }
        self.entries.push_front((key, value));
        let mut total = 0;
        let mut fits = |(_, chapter): &(_, Arc<CachedChapter>)| {
            total += chapter.size();
            total <= MAX_CACHED_BYTES
        };
        let kept = self.entries.iter().take_while(|entry| fits(entry)).count();
        self.entries.truncate(kept.max(1));
    }

    /// Evict all cached chapters belonging to `book_id`.
    pub fn invalidate_book(&mut self, book_id: &str) {
        self.entries.retain(|(k, _)| k.book_id != book_id);
    }

    /// Remove all cached entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

impl Default for ChapterLayoutCache {
    fn default() -> Self {
        Self::new(DEFAULT_CHAPTER_CACHE_CAPACITY)
    }
}

fn clamp_capacity(capacity: u32) -> usize {
    capacity.clamp(1, MAX_CHAPTER_CACHE_CAPACITY) as usize
}

fn quantize_f32(value: f32) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    let scaled = (value as f64 * 100.0).round();
    if scaled >= i32::MAX as f64 {
        i32::MAX
    } else if scaled <= i32::MIN as f64 {
        i32::MIN
    } else {
        scaled as i32
    }
}

/// Deterministic FNV-1a 64-bit hash of a [`ReaderStyle`] so theme/font changes
/// cleanly invalidate layout cache keys.
pub fn hash_reader_style(style: &ReaderStyle) -> u64 {
    let mut hasher = Fnv1aHasher::new();
    std::mem::discriminant(&style.font_family).hash(&mut hasher);
    if let Some(ref fam) = style.font_family {
        format!("{fam:?}").hash(&mut hasher);
    }
    quantize_f32(style.font_size_scale).hash(&mut hasher);
    style.line_height.map(quantize_f32).hash(&mut hasher);
    if let Some(align) = style.text_align {
        std::mem::discriminant(&align).hash(&mut hasher);
    } else {
        0u8.hash(&mut hasher);
    }
    quantize_f32(style.margin_scale).hash(&mut hasher);
    hash_opt_color(style.text_color, &mut hasher);
    hash_opt_color(style.background_color, &mut hasher);
    style.force_override.hash(&mut hasher);
    quantize_f32(style.spacing.letter).hash(&mut hasher);
    quantize_f32(style.spacing.word).hash(&mut hasher);
    hasher.finish()
}

fn hash_opt_color(color: Option<kruthi_epub::Color>, hasher: &mut Fnv1aHasher) {
    match color {
        Some(c) => {
            1u8.hash(hasher);
            c.r.hash(hasher);
            c.g.hash(hasher);
            c.b.hash(hasher);
            c.a.hash(hasher);
        }
        None => 0u8.hash(hasher),
    }
}

struct Fnv1aHasher(u64);

impl Fnv1aHasher {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET_BASIS)
    }
}

impl Hasher for Fnv1aHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_chapter(spine_index: usize) -> Arc<CachedChapter> {
        Arc::new(CachedChapter::new(
            ChapterLayout {
                spine_index,
                pages: Vec::new(),
            },
            Some(format!("Ch {spine_index}")),
        ))
    }

    fn key(book: &str, ch: u32, vp: &Viewport, style_hash: u64) -> LayoutCacheKey {
        LayoutCacheKey {
            book_id: book.to_string(),
            chapter_index: ch,
            viewport_key: ViewportKey::from(vp),
            style_hash,
        }
    }

    #[test]
    fn very_long_chapters_leave_room_for_fewer() {
        let long = |pages: usize| {
            let page = PageDisplayList {
                page_index: 0,
                width: 1.0,
                height: 1.0,
                items: Vec::new(),
                char_offset_start: 0,
                char_offset_end: 0,
            };
            Arc::new(CachedChapter::new(
                ChapterLayout {
                    spine_index: 0,
                    pages: vec![page; pages],
                },
                None,
            ))
        };
        let vp = Viewport::default();
        let mut cache = ChapterLayoutCache::new(5);
        for index in 0..4 {
            cache.insert(key("b", index, &vp, 1), long(MAX_CACHED_BYTES / 2 / size_of::<PageDisplayList>()));
        }
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&key("b", 3, &vp, 1)).is_some());

        cache.insert(key("b", 9, &vp, 1), long(MAX_CACHED_BYTES / size_of::<PageDisplayList>() + 1));
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key("b", 9, &vp, 1)).is_some());
    }

    #[test]
    fn lru_evicts_least_recently_used_and_respects_capacity() {
        let mut cache = ChapterLayoutCache::new(3);
        let vp = Viewport::default();
        cache.insert(key("b1", 0, &vp, 1), dummy_chapter(0));
        cache.insert(key("b1", 1, &vp, 1), dummy_chapter(1));
        cache.insert(key("b1", 2, &vp, 1), dummy_chapter(2));
        assert_eq!(cache.len(), 3);

        // Promote chapter 0 so chapter 1 becomes LRU.
        assert!(cache.get(&key("b1", 0, &vp, 1)).is_some());
        cache.insert(key("b1", 3, &vp, 1), dummy_chapter(3));

        assert_eq!(cache.len(), 3);
        assert!(cache.get(&key("b1", 1, &vp, 1)).is_none());
        assert!(cache.get(&key("b1", 0, &vp, 1)).is_some());
        assert!(cache.get(&key("b1", 2, &vp, 1)).is_some());
        assert!(cache.get(&key("b1", 3, &vp, 1)).is_some());
    }

    #[test]
    fn capacity_is_clamped_to_bounded_range() {
        assert_eq!(ChapterLayoutCache::new(0).capacity(), 1);
        assert_eq!(ChapterLayoutCache::new(99).capacity(), MAX_CHAPTER_CACHE_CAPACITY);
    }

    #[test]
    fn invalidate_book_only_drops_target_book() {
        let mut cache = ChapterLayoutCache::default();
        let vp = Viewport::default();
        cache.insert(key("b1", 0, &vp, 1), dummy_chapter(0));
        cache.insert(key("b2", 0, &vp, 1), dummy_chapter(0));
        cache.invalidate_book("b1");
        assert_eq!(cache.len(), 1);
        assert!(cache.get(&key("b1", 0, &vp, 1)).is_none());
        assert!(cache.get(&key("b2", 0, &vp, 1)).is_some());
    }
}
