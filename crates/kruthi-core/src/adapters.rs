//! Thin, lossless conversion adapters bridging `kruthi-epub`, `kruthi-layout`,
//! `kruthi-store`, `kruthi-ai`, and `kruthi-core` DTOs.

use kruthi_ai::{BuiltContext, HighlightContext, ReadingPosition, SearchHitContext};
use kruthi_epub::{Metadata, PageProgressionDirection, TocEntry};
use kruthi_layout::{
    ChapterLayout, DisplayItem, HighlightAnchor as LayoutHighlightAnchor, HitTestResult,
    Locator as LayoutLocator, PageDisplayList, TextQuoteSelector,
};
use kruthi_store::{
    HighlightAnchor as StoreHighlightAnchor, HighlightRecord, Locator as StoreLocator, SearchHit,
};

use crate::types::{
    BookMetadataDto, ChapterLayoutSummary, CoreHighlightAnchor, CoreLocator, DisplayItemDto,
    HitTestResultDto, PageDto, PageSummaryDto, SpoilerFreeContextDto, TocEntryDto,
};

pub fn usize_to_u32(val: usize) -> u32 {
    u32::try_from(val).unwrap_or(u32::MAX)
}

pub fn metadata_to_dto(
    book_id: &str,
    meta: &Metadata,
    chapter_count: usize,
    direction: PageProgressionDirection,
) -> BookMetadataDto {
    BookMetadataDto {
        book_id: book_id.to_string(),
        title: meta.title.clone(),
        authors: meta.authors.clone(),
        language: meta.language.clone(),
        identifier: meta.identifier.clone(),
        publisher: meta.publisher.clone(),
        description: meta.description.clone(),
        subjects: meta.subjects.clone(),
        date: meta.date.clone(),
        modified: meta.modified.clone(),
        rights: meta.rights.clone(),
        version: meta.version,
        page_progression_direction: direction,
        chapter_count: usize_to_u32(chapter_count),
        has_cover: meta.cover_href.is_some(),
        cover_href: meta.cover_href.clone(),
        cover_media_type: meta.cover_media_type.clone(),
    }
}

pub fn toc_entry_to_dto(entry: &TocEntry) -> TocEntryDto {
    TocEntryDto {
        title: entry.title.clone(),
        href: entry.href.clone(),
        fragment: entry.fragment.clone(),
        spine_index: entry.spine_index.map(usize_to_u32),
        children: entry.children.iter().map(toc_entry_to_dto).collect(),
    }
}

pub fn toc_to_dtos(entries: &[TocEntry]) -> Vec<TocEntryDto> {
    entries.iter().map(toc_entry_to_dto).collect()
}

pub fn display_item_to_dto(item: &DisplayItem) -> DisplayItemDto {
    match item {
        DisplayItem::TextRun {
            x,
            y,
            baseline,
            width,
            height,
            text,
            style,
            font_size_px,
            char_offset_start,
            char_offset_end,
            byte_offset_start,
            byte_offset_end,
            link_href,
        } => DisplayItemDto::TextRun {
            x: *x,
            y: *y,
            baseline: *baseline,
            width: *width,
            height: *height,
            text: text.clone(),
            style: style.clone(),
            font_size_px: *font_size_px,
            char_offset_start: usize_to_u32(*char_offset_start),
            char_offset_end: usize_to_u32(*char_offset_end),
            byte_offset_start: usize_to_u32(*byte_offset_start),
            byte_offset_end: usize_to_u32(*byte_offset_end),
            link_href: link_href.clone(),
        },
        DisplayItem::Rule {
            x,
            y,
            width,
            height,
            color,
            char_offset_start,
            char_offset_end,
        } => DisplayItemDto::Rule {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
            color: *color,
            char_offset_start: usize_to_u32(*char_offset_start),
            char_offset_end: usize_to_u32(*char_offset_end),
        },
        DisplayItem::Image {
            x,
            y,
            width,
            height,
            src,
            alt,
            char_offset_start,
            char_offset_end,
        } => DisplayItemDto::Image {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
            src: src.clone(),
            alt: alt.clone(),
            char_offset_start: usize_to_u32(*char_offset_start),
            char_offset_end: usize_to_u32(*char_offset_end),
        },
        DisplayItem::Rect {
            x,
            y,
            width,
            height,
            color,
            char_offset_start,
            char_offset_end,
        } => DisplayItemDto::Rect {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
            color: *color,
            char_offset_start: usize_to_u32(*char_offset_start),
            char_offset_end: usize_to_u32(*char_offset_end),
        },
    }
}

pub fn page_to_dto(page: &PageDisplayList) -> PageDto {
    PageDto {
        page_index: usize_to_u32(page.page_index),
        width: page.width,
        height: page.height,
        char_offset_start: usize_to_u32(page.char_offset_start),
        char_offset_end: usize_to_u32(page.char_offset_end),
        items: page.items.iter().map(display_item_to_dto).collect(),
        picture: None,
    }
}

pub fn page_text_preview(page: &PageDisplayList, max_chars: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for item in &page.items {
        if let DisplayItem::TextRun { text, .. } = item {
            if text.is_empty() {
                continue;
            }
            if !out.is_empty() && !out.ends_with(' ') && !text.starts_with(' ') {
                out.push(' ');
                count += 1;
            }
            for ch in text.chars() {
                if count >= max_chars {
                    return out;
                }
                let normalized = if ch.is_whitespace() { ' ' } else { ch };
                if normalized == ' ' && out.ends_with(' ') {
                    continue;
                }
                out.push(normalized);
                count += 1;
            }
        }
    }
    out.trim().to_string()
}

pub fn chapter_layout_to_summary(
    layout: &ChapterLayout,
    chapter_title: Option<String>,
) -> ChapterLayoutSummary {
    let pages = layout
        .pages
        .iter()
        .map(|p| PageSummaryDto {
            page_index: usize_to_u32(p.page_index),
            item_count: usize_to_u32(p.items.len()),
            char_offset_start: usize_to_u32(p.char_offset_start),
            char_offset_end: usize_to_u32(p.char_offset_end),
            text_preview: page_text_preview(p, 80),
        })
        .collect();
    ChapterLayoutSummary {
        chapter_index: usize_to_u32(layout.spine_index),
        chapter_title,
        page_count: usize_to_u32(layout.pages.len()),
        pages,
    }
}

pub fn hit_test_to_dto(hit: &HitTestResult) -> HitTestResultDto {
    HitTestResultDto {
        char_offset: usize_to_u32(hit.char_offset),
        byte_offset: usize_to_u32(hit.byte_offset),
        link_href: hit.link_href.clone(),
        item_index: usize_to_u32(hit.item_index),
    }
}

impl From<&LayoutLocator> for CoreLocator {
    fn from(loc: &LayoutLocator) -> Self {
        Self {
            chapter_index: usize_to_u32(loc.chapter_index),
            char_offset: usize_to_u32(loc.char_offset),
            cfi: loc.cfi.clone(),
            href: loc.href.clone(),
            picture: None,
        }
    }
}

impl From<&CoreLocator> for LayoutLocator {
    fn from(loc: &CoreLocator) -> Self {
        Self {
            chapter_index: loc.chapter_index as usize,
            char_offset: loc.char_offset as usize,
            cfi: loc.cfi.clone(),
            href: loc.href.clone(),
        }
    }
}

/// Before the number of a picture where the library keeps the CFI of a place. Versions of
/// Kruthi that do not know it use the offset instead, as for any CFI they cannot follow.
const PICTURE: &str = "picture:";

/// [`CoreLocator::picture`] of a stored place.
pub fn stored_picture(loc: &StoreLocator) -> Option<u32> {
    loc.cfi.as_deref()?.strip_prefix(PICTURE)?.parse().ok()
}

impl From<&CoreLocator> for StoreLocator {
    fn from(loc: &CoreLocator) -> Self {
        let picture = loc.picture.map(|n| format!("{PICTURE}{n}"));
        StoreLocator::new(loc.chapter_index, loc.char_offset, picture.or_else(|| loc.cfi.clone()))
    }
}

impl From<&StoreLocator> for CoreLocator {
    fn from(loc: &StoreLocator) -> Self {
        Self {
            chapter_index: loc.chapter_index,
            char_offset: loc.char_offset,
            cfi: loc.cfi.clone().filter(|cfi| !cfi.starts_with(PICTURE)),
            href: None,
            picture: stored_picture(loc),
        }
    }
}

impl From<&CoreLocator> for ReadingPosition {
    fn from(loc: &CoreLocator) -> Self {
        ReadingPosition::new(loc.chapter_index, loc.char_offset)
    }
}

pub fn store_locator_to_reading_position(loc: &StoreLocator) -> ReadingPosition {
    ReadingPosition::new(loc.chapter_index, loc.char_offset)
}

pub fn layout_anchor_to_store(anchor: &LayoutHighlightAnchor) -> StoreHighlightAnchor {
    StoreHighlightAnchor {
        start: StoreLocator::new(
            usize_to_u32(anchor.start.chapter_index),
            usize_to_u32(anchor.start.char_offset),
            anchor.start.cfi.clone(),
        ),
        end: StoreLocator::new(
            usize_to_u32(anchor.end.chapter_index),
            usize_to_u32(anchor.end.char_offset),
            anchor.end.cfi.clone(),
        ),
        prefix: anchor.quote.prefix.clone(),
        exact: anchor.quote.exact.clone(),
        suffix: anchor.quote.suffix.clone(),
    }
}

pub fn store_anchor_to_layout(anchor: &StoreHighlightAnchor) -> LayoutHighlightAnchor {
    LayoutHighlightAnchor {
        start: LayoutLocator {
            chapter_index: anchor.start.chapter_index as usize,
            char_offset: anchor.start.char_offset as usize,
            cfi: anchor.start.cfi.clone(),
            href: None,
        },
        end: LayoutLocator {
            chapter_index: anchor.end.chapter_index as usize,
            char_offset: anchor.end.char_offset as usize,
            cfi: anchor.end.cfi.clone(),
            href: None,
        },
        quote: TextQuoteSelector {
            prefix: anchor.prefix.clone(),
            exact: anchor.exact.clone(),
            suffix: anchor.suffix.clone(),
        },
    }
}

impl From<&StoreHighlightAnchor> for CoreHighlightAnchor {
    fn from(anchor: &StoreHighlightAnchor) -> Self {
        Self {
            start: CoreLocator::from(&anchor.start),
            end: CoreLocator::from(&anchor.end),
            prefix: anchor.prefix.clone(),
            exact: anchor.exact.clone(),
            suffix: anchor.suffix.clone(),
        }
    }
}

impl From<&CoreHighlightAnchor> for StoreHighlightAnchor {
    fn from(anchor: &CoreHighlightAnchor) -> Self {
        Self {
            start: StoreLocator::from(&anchor.start),
            end: StoreLocator::from(&anchor.end),
            prefix: anchor.prefix.clone(),
            exact: anchor.exact.clone(),
            suffix: anchor.suffix.clone(),
        }
    }
}

pub fn search_hit_to_ai(hit: SearchHit) -> SearchHitContext {
    SearchHitContext {
        chapter_index: hit.chapter_index,
        // CRITICAL: Always pass Some(char_offset) so kruthi-ai's fail-closed
        // spoiler filter permits in-chapter hits strictly before the cursor.
        char_offset: Some(hit.char_offset),
        title: if hit.title.is_empty() {
            None
        } else {
            Some(hit.title)
        },
        snippet: hit.snippet,
    }
}

pub fn highlight_to_ai(hl: &HighlightRecord, note: Option<String>) -> HighlightContext {
    HighlightContext {
        start: store_locator_to_reading_position(&hl.anchor.start),
        end: store_locator_to_reading_position(&hl.anchor.end),
        quoted_text: hl.anchor.exact.clone(),
        note,
    }
}

pub fn built_context_to_dto(ctx: &BuiltContext) -> SpoilerFreeContextDto {
    SpoilerFreeContextDto {
        system_prompt: ctx.system_prompt.clone(),
        context_text: ctx.context_text.clone(),
        included_chapters: usize_to_u32(ctx.included_chapters.len()),
        included_hits: usize_to_u32(ctx.included_hits.len()),
        included_highlights: usize_to_u32(ctx.included_highlights.len()),
        effective_boundary: ctx.effective_boundary,
        excluded_future_chapters: usize_to_u32(ctx.excluded_future_chapters),
        excluded_future_hits: usize_to_u32(ctx.excluded_future_hits),
        excluded_future_highlights: usize_to_u32(ctx.excluded_future_highlights),
        truncated_chars: usize_to_u32(ctx.truncated_chars),
    }
}
