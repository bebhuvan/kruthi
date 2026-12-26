//! Kruthi unified, FFI-ready e-book engine facade.
//!
//! `kruthi-core` is the single public entry point for frontends (CLI, native
//! desktop/mobile FFI via UniFFI/C-ABI, or WASM). It orchestrates:
//! - `kruthi-epub`: lazy EPUB 2 & 3 reading, Document IR, and CSS cascade
//! - `kruthi-layout`: Knuth-Plass line breaking, pagination, display lists, and resilient anchors
//! - `kruthi-store`: SQLite + FTS5 full-text search, library catalog, annotations, and HLC sync
//! - `kruthi-ai`: multi-provider BYOK/local AI with spoiler-free reading-position boundaries

pub mod adapters;
mod anchoring;
pub mod cache;
pub mod engine;
pub mod error;
mod opening;
pub mod types;

pub use cache::{DEFAULT_CHAPTER_CACHE_CAPACITY, MAX_CHAPTER_CACHE_CAPACITY};
pub use engine::KruthiEngine;
pub use error::KruthiError;
pub use types::{
    AskBookOptions, BookMetadataDto, BookSummary, ChapterLayoutSummary, CoreHighlightAnchor,
    CoreLocator, DisplayItemDto, HitTestResultDto, IndexStatsDto, LinkTargetDto, NoteTextDto, PageDto,
    PageSummaryDto, PlaceDto,
    ResolvedHighlightDto, ResolvedLocatorDto, SpoilerFreeContextDto, TocEntryDto,
};

// Re-exports so consumers (including `kruthi-cli` and FFI bindings) depend ONLY
// on `kruthi-core` rather than reaching into internal workspace crates.
pub use kruthi_ai::{
    ChatResponse, ModelInfo, ProviderConfig, ProviderKind, ReadingPosition, SpoilerPolicy,
    StreamEvent, TokenUsage,
};
pub use kruthi_epub::{
    generate_sample_epub, generate_stress_epub, write_stress_epub, BookSource, Color, CoverImage,
    EpubVersion, FontFamily, FontStyle, FontWeight, PageProgressionDirection, ReaderStyle, Spacing,
    StressConfig, TextAlign, STRESS_SENTINELS,
};
pub use kruthi_layout::{
    letters, set_line, FontError, FontFace, FontId, FontSet, FontSpec, GlyphRun, MonospaceMeasurer,
    PositionedGlyph, ProportionalMeasurer, Rect, ResolutionTier, SetLine, TextMeasurer, Viewport,
};
pub use kruthi_store::{
    is_dictionary, BookCard, BookRecord, Dictionaries, DictionaryInfo, HighlightRecord, Locator, Meaning,
    MergeReport, NoteRecord, ReadingProgress, SearchHit, Shelf, SyncOp, WordEntry,
};
