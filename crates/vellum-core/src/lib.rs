//! Vellum unified, FFI-ready e-book engine facade.
//!
//! `vellum-core` is the single public entry point for frontends (CLI, native
//! desktop/mobile FFI via UniFFI/C-ABI, or WASM). It orchestrates:
//! - `vellum-epub`: lazy EPUB 2 & 3 reading, Document IR, and CSS cascade
//! - `vellum-layout`: Knuth-Plass line breaking, pagination, display lists, and resilient anchors
//! - `vellum-store`: SQLite + FTS5 full-text search, library catalog, annotations, and HLC sync
//! - `vellum-ai`: multi-provider BYOK/local AI with spoiler-free reading-position boundaries

pub mod adapters;
pub mod cache;
pub mod engine;
pub mod error;
pub mod types;

pub use cache::{DEFAULT_CHAPTER_CACHE_CAPACITY, MAX_CHAPTER_CACHE_CAPACITY};
pub use engine::VellumEngine;
pub use error::VellumError;
pub use types::{
    AskBookOptions, BookMetadataDto, BookSummary, ChapterLayoutSummary, CoreHighlightAnchor,
    CoreLocator, DisplayItemDto, HitTestResultDto, IndexStatsDto, PageDto, PageSummaryDto,
    ResolvedHighlightDto, ResolvedLocatorDto, SpoilerFreeContextDto, TocEntryDto,
};

// Re-exports so consumers (including `vellum-cli` and FFI bindings) depend ONLY
// on `vellum-core` rather than reaching into internal workspace crates.
pub use vellum_ai::{
    ChatResponse, ModelInfo, ProviderConfig, ProviderKind, ReadingPosition, SpoilerPolicy,
    StreamEvent, TokenUsage,
};
pub use vellum_epub::{
    generate_sample_epub, generate_stress_epub, write_stress_epub, BookSource, Color, CoverImage,
    EpubVersion, FontFamily, FontStyle, FontWeight, PageProgressionDirection, ReaderStyle,
    StressConfig, TextAlign, STRESS_SENTINELS,
};
pub use vellum_layout::{
    MonospaceMeasurer, ProportionalMeasurer, Rect, ResolutionTier, TextMeasurer, Viewport,
};
pub use vellum_store::{
    BookRecord, HighlightRecord, MergeReport, NoteRecord, ReadingProgress, SearchHit, SyncOp,
};
