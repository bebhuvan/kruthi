//! Vellum Knuth-Plass line breaking, deterministic pagination, display lists, and resilient locators.

pub mod display_list;
pub mod knuth_plass;
pub mod locator;
pub mod metrics;
pub mod paginate;

pub use display_list::{ChapterLayout, DisplayItem, HitTestResult, PageDisplayList, Rect};
pub use knuth_plass::{
    break_items, break_paragraph, compute_total_demerits, greedy_break_items, tokenize_inlines,
    BrokenLine, KnuthPlassConfig, KpItem, KpScratch, PenaltyKind, TextSliceRef, INF_PENALTY,
    INF_STRETCH,
};
pub use locator::{
    generate_cfi, parse_cfi, resolve_anchor, resolve_cfi, resolve_parsed_cfi, AnchorResolution,
    CfiError, CfiStep, HighlightAnchor, Locator, ParsedCfi, ResolutionTier, TextQuoteSelector,
    DEFAULT_QUOTE_CONTEXT_CHARS,
};
pub use metrics::{
    FontMetrics, FontSpec, MonospaceMeasurer, ProportionalMeasurer, TextMeasurer, MAX_FONT_SIZE_PX,
};
pub use paginate::{layout_chapter, layout_chapter_with_config, Viewport};
