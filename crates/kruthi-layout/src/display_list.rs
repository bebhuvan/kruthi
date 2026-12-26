//! Renderer-agnostic display list, O(log P) offset-to-page lookup, hit-testing,
//! and highlight/selection rectangle computation.

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use kruthi_epub::{Color, ComputedInlineStyle};

use crate::metrics::{FontSpec, TextMeasurer};
use crate::shaping::{FontId, ShapedRun};

/// Axis-aligned rectangle in logical page coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Paginated layout for a single chapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterLayout {
    pub spine_index: usize,
    pub pages: Vec<PageDisplayList>,
}

impl ChapterLayout {
    /// Locate the 0-based page index containing `char_offset` in O(log P) time.
    ///
    /// Relies on the pagination invariant that `page.char_offset_end` is monotonically
    /// non-decreasing across all pages (empty/image-only pages carry `start == end == last_offset`).
    /// Returns `None` only when `self.pages` is empty.
    pub fn page_for_char_offset(&self, char_offset: usize) -> Option<usize> {
        if self.pages.is_empty() {
            return None;
        }
        let idx = self.pages.partition_point(|p| p.char_offset_end <= char_offset);
        if idx < self.pages.len() {
            Some(idx)
        } else {
            Some(self.pages.len() - 1)
        }
    }
}

impl ChapterLayout {
    /// Page with an image at this offset, after `skip` others. It can be on a page before
    /// the text with the same offset.
    pub fn page_for_image(&self, char_offset: usize, skip: usize) -> Option<usize> {
        let is_there = |item: &&DisplayItem| {
            matches!(item, DisplayItem::Image { char_offset_start, .. } if *char_offset_start == char_offset)
        };
        self.pages
            .iter()
            .enumerate()
            .flat_map(|(index, page)| page.items.iter().filter(is_there).map(move |_| index))
            .nth(skip)
            .or_else(|| self.page_for_char_offset(char_offset))
    }
}

impl ChapterLayout {
    /// The image that a page begins with: its offset and the number of other images before it
    /// at that offset, for [`Self::page_for_image`].
    pub fn image_at_top(&self, page: usize) -> Option<(usize, usize)> {
        let images = |page: &PageDisplayList, offset: usize| {
            let is_there = |i: &&DisplayItem| {
                matches!(i, DisplayItem::Image { char_offset_start, .. } if *char_offset_start == offset)
            };
            page.items.iter().filter(is_there).count()
        };
        let first = self.pages.get(page)?.items.iter().find_map(|item| match item {
            DisplayItem::Image { char_offset_start, .. } => Some(Some(*char_offset_start)),
            DisplayItem::TextRun { char_offset_start, char_offset_end, .. } => {
                (char_offset_end > char_offset_start).then_some(None)
            }
            _ => None,
        });
        let offset = first??;
        Some((offset, self.pages[..page].iter().map(|p| images(p, offset)).sum()))
    }
}

/// Positioned display list for a single page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageDisplayList {
    pub page_index: usize,
    pub width: f32,
    pub height: f32,
    pub items: Vec<DisplayItem>,
    pub char_offset_start: usize,
    pub char_offset_end: usize,
}

/// A single renderer-agnostic drawing primitive on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum DisplayItem {
    TextRun {
        x: f32,
        y: f32,
        baseline: f32,
        width: f32,
        height: f32,
        text: String,
        style: ComputedInlineStyle,
        font_size_px: f32,
        char_offset_start: usize,
        char_offset_end: usize,
        byte_offset_start: usize,
        byte_offset_end: usize,
        link_href: Option<Arc<str>>,
    },
    Rule {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Option<Color>,
        char_offset_start: usize,
        char_offset_end: usize,
    },
    Image {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        src: String,
        alt: String,
        char_offset_start: usize,
        char_offset_end: usize,
    },
    Rect {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        color: Color,
        char_offset_start: usize,
        char_offset_end: usize,
    },
}

/// Result of hit-testing a point `(x, y)` on a [`PageDisplayList`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HitTestResult {
    pub char_offset: usize,
    pub byte_offset: usize,
    pub link_href: Option<Arc<str>>,
    pub item_index: usize,
}

/// How far superscripts stand above the line, for a type size of 1.
const SUPERSCRIPT_RISE: f32 = 0.45;

/// How far subscripts hang below the line, for a type size of 1.
const SUBSCRIPT_DROP: f32 = 0.2;

/// Glyphs of one font and size.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlyphRun {
    /// The [`DisplayItem::TextRun`] these glyphs belong to.
    pub item_index: u32,
    pub font: FontId,
    pub font_size_px: f32,
    pub glyphs: Vec<PositionedGlyph>,
}

/// A glyph with its origin in page coordinates, where `y` points down.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PositionedGlyph {
    pub glyph_id: u32,
    pub x: f32,
    pub y: f32,
}

impl PageDisplayList {
    /// Hit-test logical page coordinates `(x, y)` against text runs on this page.
    ///
    /// Ignores zero-length decorative runs (such as list markers or synthesized soft hyphens)
    /// and resolves the exact UTF-8 character under `(x, y)`. With real fonts, a point on
    /// joined letters resolves to the first of them.
    pub fn hit_test(&self, x: f32, y: f32, measurer: &dyn TextMeasurer) -> Option<HitTestResult> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }

        for (item_index, item) in self.items.iter().enumerate() {
            let DisplayItem::TextRun {
                x: rx,
                y: ry,
                width,
                height,
                text,
                style,
                font_size_px,
                char_offset_start,
                char_offset_end,
                byte_offset_start,
                link_href,
                ..
            } = item
            else {
                continue;
            };

            if *char_offset_end <= *char_offset_start || text.is_empty() {
                continue;
            }
            if x < *rx || x > *rx + *width || y < *ry || y > *ry + *height {
                continue;
            }

            let font = FontSpec::new(
                style.font_family.clone(),
                *font_size_px,
                style.font_weight,
                style.font_style,
            ).spaced(style.spacing);
            if measurer.shapes() {
                let run = ShapedRun::new(text, &font, measurer).fit(*width);
                let hit = run.byte_at(x - *rx);
                return Some(HitTestResult {
                    char_offset: *char_offset_start + text[..hit].chars().count(),
                    byte_offset: *byte_offset_start + hit,
                    link_href: link_href.clone(),
                    item_index,
                });
            }
            let measured_total = measurer.measure_str(text, &font);
            let mut rel_x = (x - *rx).clamp(0.0, *width);
            if *width > 0.0 && measured_total > 0.0 && (measured_total - *width).abs() > 0.01 {
                rel_x *= measured_total / *width;
            }

            let mut acc = 0.0_f32;
            let mut hit_char_idx = 0_usize;
            let mut hit_byte_idx = 0_usize;

            for (char_idx, (byte_idx, ch)) in text.char_indices().enumerate() {
                let cw = measurer.measure_char(ch, &font);
                hit_char_idx = char_idx;
                hit_byte_idx = byte_idx;
                if rel_x < acc + cw {
                    break;
                }
                acc += cw;
            }

            let max_local_char = (*char_offset_end - *char_offset_start).saturating_sub(1);
            let clamped_char = hit_char_idx.min(max_local_char);

            return Some(HitTestResult {
                char_offset: *char_offset_start + clamped_char,
                byte_offset: *byte_offset_start + hit_byte_idx,
                link_href: link_href.clone(),
                item_index,
            });
        }

        None
    }

    /// The character nearest to a point, for a passage that is marked by dragging past the
    /// ends of lines. `None` only if there is no text on the page.
    pub fn nearest_char(&self, x: f32, y: f32, measurer: &dyn TextMeasurer) -> Option<usize> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let outside = |v: f32, from: f32, length: f32| (from - v).max(v - from - length).max(0.0);
        let mut nearest: Option<((f32, f32), Rect)> = None;
        for item in &self.items {
            let DisplayItem::TextRun {
                x: rx,
                y: ry,
                width,
                height,
                text,
                char_offset_start,
                char_offset_end,
                ..
            } = item
            else {
                continue;
            };
            if *char_offset_end <= *char_offset_start || text.is_empty() {
                continue;
            }
            // The line comes first, then the place in it.
            let distance = (outside(y, *ry, *height), outside(x, *rx, *width));
            if nearest.as_ref().is_none_or(|(known, _)| distance < *known) {
                nearest = Some((distance, Rect { x: *rx, y: *ry, width: *width, height: *height }));
            }
        }
        let (_, r) = nearest?;
        let x = x.clamp(r.x, r.x + r.width);
        let y = y.clamp(r.y, r.y + r.height);
        self.hit_test(x, y, measurer).map(|hit| hit.char_offset)
    }

    /// Glyphs to draw for the text on this page, in the order of [`Self::items`].
    ///
    /// Empty if `measurer` has no fonts. It must be the one the page was laid out with.
    /// Colours, underlines and the like are in the item each run comes from.
    pub fn glyph_runs(&self, measurer: &dyn TextMeasurer) -> Vec<GlyphRun> {
        let mut out: Vec<GlyphRun> = Vec::new();
        if !measurer.shapes() {
            return out;
        }
        for (item_index, item) in self.items.iter().enumerate() {
            let DisplayItem::TextRun {
                x,
                baseline,
                width,
                text,
                style,
                font_size_px,
                ..
            } = item
            else {
                continue;
            };
            let font = FontSpec::new(
                style.font_family.clone(),
                *font_size_px,
                style.font_weight,
                style.font_style,
            ).spaced(style.spacing);
            let run = ShapedRun::new(text, &font, measurer).fit(*width);
            let first = out.len();
            let rise = match (style.superscript, style.subscript) {
                (true, _) => SUPERSCRIPT_RISE * run.size_px,
                (_, true) => -SUBSCRIPT_DROP * run.size_px,
                _ => 0.0,
            };
            for part in &run.parts {
                for glyph in part.word.iter().flat_map(|w| &w.glyphs) {
                    let positioned = PositionedGlyph {
                        glyph_id: glyph.glyph_id,
                        x: *x + part.x + glyph.x * run.size_px,
                        y: *baseline - rise - glyph.y * run.size_px,
                    };
                    match out[first..].last_mut() {
                        Some(last) if last.font == glyph.font => last.glyphs.push(positioned),
                        _ => out.push(GlyphRun {
                            item_index: item_index as u32,
                            font: glyph.font,
                            font_size_px: run.size_px,
                            glyphs: vec![positioned],
                        }),
                    }
                }
            }
        }
        out
    }

    /// Compute highlight/selection rectangles for the half-open character range
    /// `[start_char..end_char)` on this page.
    ///
    /// Returns an empty `Vec` if `start_char == end_char`. Reversed ranges
    /// (`start_char > end_char`) are normalized automatically. Consecutive rectangles
    /// on the same visual line are coalesced cleanly. With real fonts, joined letters are
    /// always covered whole.
    pub fn selection_rects(
        &self,
        start_char: usize,
        end_char: usize,
        measurer: &dyn TextMeasurer,
    ) -> Vec<Rect> {
        if start_char == end_char {
            return Vec::new();
        }
        let (sel_start, sel_end) = if start_char <= end_char {
            (start_char, end_char)
        } else {
            (end_char, start_char)
        };

        let mut raw_rects = Vec::new();

        for item in &self.items {
            let DisplayItem::TextRun {
                x: rx,
                y: ry,
                width,
                height,
                text,
                style,
                font_size_px,
                char_offset_start,
                char_offset_end,
                ..
            } = item
            else {
                continue;
            };

            if *char_offset_end <= *char_offset_start || text.is_empty() {
                continue;
            }

            let ov_start = sel_start.max(*char_offset_start);
            let ov_end = sel_end.min(*char_offset_end);
            if ov_start >= ov_end {
                continue;
            }

            // Fast path: whole run is selected — zero measurer calls.
            if ov_start == *char_offset_start && ov_end == *char_offset_end {
                raw_rects.push(Rect {
                    x: *rx,
                    y: *ry,
                    width: *width,
                    height: *height,
                });
                continue;
            }

            // Partial run selection: map local char indices to UTF-8 byte offsets safely.
            let local_start = ov_start - *char_offset_start;
            let local_end = ov_end - *char_offset_start;
            let b0 = char_idx_to_byte_idx(text, local_start);
            let b1 = char_idx_to_byte_idx(text, local_end);

            let font = FontSpec::new(
                style.font_family.clone(),
                *font_size_px,
                style.font_weight,
                style.font_style,
            ).spaced(style.spacing);
            if measurer.shapes() {
                let run = ShapedRun::new(text, &font, measurer).fit(*width);
                if let Some((x0, x1)) = run.extent(b0..b1) {
                    raw_rects.push(Rect {
                        x: *rx + x0,
                        y: *ry,
                        width: x1 - x0,
                        height: *height,
                    });
                }
                continue;
            }
            let measured_total = measurer.measure_str(text, &font);
            let scale = if measured_total > 0.0 && (*width - measured_total).abs() > 0.01 {
                *width / measured_total
            } else {
                1.0
            };

            let w0 = measurer.measure_str(&text[..b0], &font) * scale;
            let w1 = measurer.measure_str(&text[..b1], &font) * scale;
            raw_rects.push(Rect {
                x: *rx + w0,
                y: *ry,
                width: (w1 - w0).max(0.0),
                height: *height,
            });
        }

        coalesce_same_line_rects(raw_rects)
    }
}

#[inline]
fn char_idx_to_byte_idx(s: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    if s.is_ascii() {
        return char_idx.min(s.len());
    }
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn coalesce_same_line_rects(rects: Vec<Rect>) -> Vec<Rect> {
    let mut merged: Vec<Rect> = Vec::with_capacity(rects.len());
    for rect in rects {
        if let Some(prev) = merged.last_mut() {
            let same_line = (prev.y - rect.y).abs() < 1.0 && (prev.height - rect.height).abs() < 2.0;
            let gap = rect.x - (prev.x + prev.width);
            if same_line && rect.x >= prev.x && gap <= prev.height * 2.0 {
                let right = (prev.x + prev.width).max(rect.x + rect.width);
                prev.width = right - prev.x;
                continue;
            }
        }
        merged.push(rect);
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::ProportionalMeasurer;

    #[test]
    fn page_for_char_offset_handles_empty_and_image_pages() {
        let empty = ChapterLayout {
            spine_index: 0,
            pages: vec![],
        };
        assert_eq!(empty.page_for_char_offset(0), None);

        let layout = ChapterLayout {
            spine_index: 0,
            pages: vec![
                PageDisplayList {
                    page_index: 0,
                    width: 600.0,
                    height: 800.0,
                    items: vec![],
                    char_offset_start: 0,
                    char_offset_end: 0, // cover image page
                },
                PageDisplayList {
                    page_index: 1,
                    width: 600.0,
                    height: 800.0,
                    items: vec![],
                    char_offset_start: 0,
                    char_offset_end: 500,
                },
                PageDisplayList {
                    page_index: 2,
                    width: 600.0,
                    height: 800.0,
                    items: vec![],
                    char_offset_start: 500,
                    char_offset_end: 500, // mid-chapter image page
                },
                PageDisplayList {
                    page_index: 3,
                    width: 600.0,
                    height: 800.0,
                    items: vec![],
                    char_offset_start: 500,
                    char_offset_end: 1000,
                },
            ],
        };

        assert_eq!(layout.page_for_char_offset(0), Some(1));
        assert_eq!(layout.page_for_char_offset(499), Some(1));
        assert_eq!(layout.page_for_char_offset(500), Some(3));
        assert_eq!(layout.page_for_char_offset(999), Some(3));
        assert_eq!(layout.page_for_char_offset(5000), Some(3));
    }

    #[test]
    fn hit_test_and_selection_rects_multibyte_utf8() {
        let measurer = ProportionalMeasurer;
        let style = ComputedInlineStyle::default();
        let text = "café 日本語 📖";
        let font = FontSpec::from_inline(&style, 16.0);
        let width = measurer.measure_str(text, &font);
        let char_len = text.chars().count();

        let page = PageDisplayList {
            page_index: 0,
            width: 600.0,
            height: 800.0,
            items: vec![DisplayItem::TextRun {
                x: 40.0,
                y: 50.0,
                baseline: 63.0,
                width,
                height: 22.0,
                text: text.to_string(),
                style: style.clone(),
                font_size_px: 16.0,
                char_offset_start: 100,
                char_offset_end: 100 + char_len,
                byte_offset_start: 120,
                byte_offset_end: 120 + text.len(),
                link_href: Some("#sec1".into()),
            }],
            char_offset_start: 100,
            char_offset_end: 100 + char_len,
        };

        // Hit the emoji at the end
        let prefix_before_emoji = "café 日本語 ";
        let emoji_x = 40.0 + measurer.measure_str(prefix_before_emoji, &font) + 4.0;
        let hit = page.hit_test(emoji_x, 60.0, &measurer).expect("should hit emoji");
        assert_eq!(hit.char_offset, 100 + prefix_before_emoji.chars().count());
        assert_eq!(hit.byte_offset, 120 + prefix_before_emoji.len());
        assert_eq!(hit.link_href.as_deref(), Some("#sec1"));

        // Reversed range normalizes cleanly
        let rects_fwd = page.selection_rects(102, 107, &measurer);
        let rects_rev = page.selection_rects(107, 102, &measurer);
        assert_eq!(rects_fwd, rects_rev);
        assert_eq!(rects_fwd.len(), 1);
        assert!(rects_fwd[0].width > 0.0);

        // Empty range
        assert!(page.selection_rects(105, 105, &measurer).is_empty());
    }
}
