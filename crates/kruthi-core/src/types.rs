//! Owned, FFI-ready Data Transfer Objects (DTOs) for [`crate::KruthiEngine`].
//!
//! All types in this module are owned, derive `Debug + Clone + PartialEq + Serialize + Deserialize`,
//! and use fixed-width integers (`u32`, `u64`, `i64`, `f32`, `f64`) with zero `usize` fields.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use kruthi_ai::{ReadingPosition, DEFAULT_MAX_CONTEXT_CHARS};
use kruthi_epub::{Color, ComputedInlineStyle, EpubVersion, PageProgressionDirection};
use kruthi_layout::{Rect, ResolutionTier};

/// Owned book metadata projection suitable for FFI and JSON serialization.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookMetadataDto {
    pub book_id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub identifier: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub subjects: Vec<String>,
    pub date: Option<String>,
    pub modified: Option<String>,
    pub rights: Option<String>,
    pub version: Option<EpubVersion>,
    pub page_progression_direction: PageProgressionDirection,
    pub chapter_count: u32,
    pub has_cover: bool,
    pub cover_href: Option<String>,
    pub cover_media_type: Option<String>,
}

/// Owned table-of-contents entry using fixed-width `u32` spine indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntryDto {
    pub title: String,
    pub href: String,
    pub fragment: Option<String>,
    pub spine_index: Option<u32>,
    pub children: Vec<TocEntryDto>,
}

impl TocEntryDto {
    /// Total recursive count of TOC entries including this node and all descendants.
    pub fn total_count(&self) -> u32 {
        let children_count: u32 = self.children.iter().map(Self::total_count).sum();
        1u32.saturating_add(children_count)
    }
}

/// Summary returned immediately upon lazily opening a book (< 20 ms).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BookSummary {
    pub book_id: String,
    pub metadata: BookMetadataDto,
    pub toc: Vec<TocEntryDto>,
    pub chapter_count: u32,
    /// The book had been deleted, and adding it again brought back its highlights.
    #[serde(default)]
    pub restored: bool,
    /// This device had another edition. Its highlights carry over.
    #[serde(default)]
    pub edition_changed: bool,
    /// The book can be searched. If not, it needs [`crate::KruthiEngine::index_book`].
    #[serde(default)]
    pub indexed: bool,
    /// Defects in the file that were worked around, for display or diagnostics.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// Canonical, format-agnostic reading position using fixed-width `u32` offsets.
///
/// Equality and ordering compare strictly on `(chapter_index, char_offset)` so
/// spoiler boundaries and reading progress comparisons are deterministic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreLocator {
    pub chapter_index: u32,
    pub char_offset: u32,
    pub cfi: Option<String>,
    pub href: Option<String>,
    /// For a picture at `char_offset`: the number of others before it at the same offset.
    /// The text there can be on a later page.
    #[serde(default)]
    pub picture: Option<u32>,
}

impl CoreLocator {
    pub fn new(chapter_index: u32, char_offset: u32) -> Self {
        Self {
            chapter_index,
            char_offset,
            cfi: None,
            href: None,
            picture: None,
        }
    }

    pub fn with_cfi(mut self, cfi: impl Into<String>) -> Self {
        self.cfi = Some(cfi.into());
        self
    }

    pub fn with_picture(mut self, picture: Option<u32>) -> Self {
        self.picture = picture;
        self
    }

    pub fn with_href(mut self, href: impl Into<String>) -> Self {
        self.href = Some(href.into());
        self
    }
}

impl PartialEq for CoreLocator {
    fn eq(&self, other: &Self) -> bool {
        self.chapter_index == other.chapter_index && self.char_offset == other.char_offset
    }
}

impl Eq for CoreLocator {}

impl PartialOrd for CoreLocator {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CoreLocator {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.chapter_index, self.char_offset).cmp(&(other.chapter_index, other.char_offset))
    }
}

impl Hash for CoreLocator {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.chapter_index.hash(state);
        self.char_offset.hash(state);
    }
}

/// Resilient highlight anchor DTO combining locators and text-quote context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoreHighlightAnchor {
    pub start: CoreLocator,
    pub end: CoreLocator,
    pub prefix: String,
    pub exact: String,
    pub suffix: String,
}

/// Lightweight per-page summary returned by chapter pagination.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageSummaryDto {
    pub page_index: u32,
    pub item_count: u32,
    pub char_offset_start: u32,
    pub char_offset_end: u32,
    pub text_preview: String,
}

/// Summary of a paginated chapter returned by `paginate_chapter`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterLayoutSummary {
    pub chapter_index: u32,
    pub chapter_title: Option<String>,
    pub page_count: u32,
    pub pages: Vec<PageSummaryDto>,
}

/// Owned, FFI-ready drawing primitive on a paginated page (fixed-width `u32` offsets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DisplayItemDto {
    TextRun {
        x: f32,
        y: f32,
        baseline: f32,
        width: f32,
        height: f32,
        text: String,
        style: ComputedInlineStyle,
        font_size_px: f32,
        char_offset_start: u32,
        char_offset_end: u32,
        byte_offset_start: u32,
        byte_offset_end: u32,
        link_href: Option<Arc<str>>,
    },
    Rule {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Option<Color>,
        char_offset_start: u32,
        char_offset_end: u32,
    },
    Image {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        src: String,
        alt: String,
        char_offset_start: u32,
        char_offset_end: u32,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        char_offset_start: u32,
        char_offset_end: u32,
    },
}

/// Owned, FFI-ready page display list returned by `get_page`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageDto {
    pub page_index: u32,
    pub width: f32,
    pub height: f32,
    pub char_offset_start: u32,
    pub char_offset_end: u32,
    pub items: Vec<DisplayItemDto>,
    /// If the page begins with a picture: its offset and [`CoreLocator::picture`].
    pub picture: Option<(u32, u32)>,
}

/// Owned, FFI-ready result of hit-testing `(x, y)` on a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitTestResultDto {
    pub char_offset: u32,
    pub byte_offset: u32,
    /// Address of the link, which can be unsafe to open.
    /// [`crate::KruthiEngine::follow_link`] tells where it leads.
    pub link_href: Option<Arc<str>>,
    pub item_index: u32,
}

/// Result of resolving a [`CoreLocator`] against a paginated chapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedLocatorDto {
    pub chapter_index: u32,
    pub char_offset: u32,
    pub page_index: u32,
    pub cfi: Option<String>,
    pub href: Option<String>,
}

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LinkTargetDto {
    /// A web page, mail address or phone number, to be opened by another app.
    External { url: String },
    /// A place in the book.
    Place {
        place: PlaceDto,
        /// The footnote or endnote there, to be shown without leaving the page.
        note: Option<NoteTextDto>,
    },
    /// Nothing that can be opened: a file that is not a chapter, or an unsafe address.
    Missing { href: String },
}

/// A place in an open book, under the viewport it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaceDto {
    pub chapter_index: u32,
    pub char_offset: u32,
    pub page_index: u32,
    /// As in [`CoreLocator::picture`].
    pub picture: Option<u32>,
    /// False if the chapter does not have the exact place, so this is its start.
    pub is_exact: bool,
}

/// Text of a footnote or endnote in the book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteTextDto {
    /// The text of the link, such as `1` or `*`.
    pub label: String,
    /// The note without its number and the link back. Paragraphs are separated by `\n`.
    pub text: String,
    /// Whether the end was left out because the note is very long.
    pub is_truncated: bool,
}

/// Result of resolving a persisted highlight anchor against an open book.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResolvedHighlightDto {
    pub highlight_id: String,
    pub chapter_index: u32,
    pub resolved: bool,
    pub start_char: Option<u32>,
    pub end_char: Option<u32>,
    /// As in [`CoreLocator::picture`], for a bookmark on a page without words.
    pub picture: Option<u32>,
    pub tier: Option<ResolutionTier>,
    pub confidence: Option<f32>,
    pub page_index: Option<u32>,
    pub rects: Vec<Rect>,
}

/// Statistics returned by streaming full-text indexing of a book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStatsDto {
    pub book_id: String,
    /// Chapter files indexed. A file listed several times in the reading order counts once.
    pub chapters_indexed: u32,
    /// Chapters that could not be read and are therefore missing from search.
    #[serde(default)]
    pub skipped_chapters: Vec<u32>,
    pub chunks_indexed: u32,
    pub word_count: u64,
}

/// Options controlling spoiler-free context assembly and AI queries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskBookOptions {
    /// Model ID to send to the provider (if empty, falls back to `ProviderConfig::default_model`).
    pub model: String,
    /// Maximum context budget in Unicode characters.
    pub max_context_chars: u32,
    /// Explicit opt-in to disable spoiler filtering. Defaults to `false` (strict spoiler-free).
    pub allow_spoilers: bool,
    /// Optional explicit reading cursor override; when `None`, uses persisted reading progress
    /// (or fails closed at `(0, 0)` if none is stored).
    pub reading_locator: Option<CoreLocator>,
    /// Optional FTS5 search query for passage retrieval; in `ask_book*`, defaults to the question.
    pub search_query: Option<String>,
    /// Maximum number of FTS5 search hits to include in context.
    pub max_search_hits: u32,
    /// Optional completion token cap.
    pub max_tokens: Option<u32>,
    /// Optional sampling temperature.
    pub temperature: Option<f32>,
}

impl Default for AskBookOptions {
    fn default() -> Self {
        Self {
            model: String::new(),
            max_context_chars: u32::try_from(DEFAULT_MAX_CONTEXT_CHARS).unwrap_or(24_000),
            allow_spoilers: false,
            reading_locator: None,
            search_query: None,
            max_search_hits: 5,
            max_tokens: None,
            temperature: None,
        }
    }
}

/// Owned, FFI-ready projection of spoiler-free AI context assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoilerFreeContextDto {
    pub system_prompt: String,
    pub context_text: String,
    pub included_chapters: u32,
    pub included_hits: u32,
    pub included_highlights: u32,
    pub effective_boundary: Option<ReadingPosition>,
    pub excluded_future_chapters: u32,
    pub excluded_future_hits: u32,
    pub excluded_future_highlights: u32,
    pub truncated_chars: u32,
}
