//! Kruthi Knuth-Plass line breaking, deterministic pagination, display lists, and resilient locators.

mod akshara;
pub mod display_list;
pub mod knuth_plass;
pub mod locator;
pub mod metrics;
pub mod paginate;
mod shaped_tokens;
pub mod shaping;

pub use akshara::letters;
pub use display_list::{
    ChapterLayout, DisplayItem, GlyphRun, HitTestResult, PageDisplayList, PositionedGlyph, Rect,
};
pub use knuth_plass::{
    break_items, break_paragraph, compute_total_demerits, greedy_break_items, tokenize_inlines,
    BrokenLine, KnuthPlassConfig, KpItem, KpScratch, PenaltyKind, TextSliceRef, INF_PENALTY,
    INF_STRETCH,
};
pub use locator::{
    generate_cfi, parse_cfi, resolve_anchor, resolve_cfi, resolve_parsed_cfi, AnchorResolution,
    CfiError, CfiStep, HighlightAnchor, Locator, ParsedCfi, ResolutionTier, TextQuoteSelector,
    CONTEXT_CHARS, DEFAULT_QUOTE_CONTEXT_CHARS,
};
pub use metrics::{
    FontMetrics, FontSpec, MonospaceMeasurer, ProportionalMeasurer, TextMeasurer, MAX_FONT_SIZE_PX,
};
pub use paginate::{layout_chapter, layout_chapter_with_config, Viewport};
pub use shaping::{
    set_line, Caret, FontError, FontFace, FontId, FontSet, HyphenPoint, SetLine, ShapedGlyph,
    ShapedWord,
};
