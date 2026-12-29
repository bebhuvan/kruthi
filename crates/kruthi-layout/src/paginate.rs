//! Deterministic two-stage chapter pagination (`lower_blocks` -> `paginate_flow`).
//!
//! Handles all 15 `kruthi_epub::BlockKind` variants, vertical margin collapse,
//! explicit `break-before`/`break-after`, widow/orphan control, heading
//! `keep-with-next` (including chained headings), and `break-inside: avoid`.

use serde::{Deserialize, Serialize};
use kruthi_epub::{
    Block, BlockKind, BreakBehavior, ChapterDocument, Color, ComputedBlockStyle,
    ComputedInlineStyle, Inline, TextAlign,
};

use crate::display_list::{ChapterLayout, DisplayItem, PageDisplayList};
use crate::knuth_plass::{
    break_items_into, tokenize_inlines_with_fonts, BrokenLine, KnuthPlassConfig, KpItem, KpScratch,
    TextSliceRef, INF_PENALTY,
};
use crate::akshara::is_indic;
use crate::metrics::{FontMetrics, FontSpec, TextMeasurer, MAX_FONT_SIZE_PX};
use crate::shaping::ShapedRun;

/// Page geometry and reader typography preferences for deterministic pagination.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
    pub margin_top: f32,
    pub margin_bottom: f32,
    pub margin_left: f32,
    pub margin_right: f32,
    pub base_font_size: f32,
    pub line_height: f32,
    pub orphans: u8,
    pub widows: u8,
}

impl Default for Viewport {
    fn default() -> Self {
        Self {
            width: 600.0,
            height: 800.0,
            margin_top: 40.0,
            margin_bottom: 40.0,
            margin_left: 40.0,
            margin_right: 40.0,
            base_font_size: 16.0,
            line_height: 1.45,
            orphans: 2,
            widows: 2,
        }
    }
}

impl Viewport {
    /// Usable horizontal text width inside left/right margins (clamped to `>= 1.0`).
    #[inline]
    pub fn content_width(&self) -> f32 {
        let w = sanitize_pos(self.width, 600.0);
        let ml = sanitize_nonneg(self.margin_left, 0.0);
        let mr = sanitize_nonneg(self.margin_right, 0.0);
        (w - ml - mr).max(1.0)
    }

    /// Usable vertical content height inside top/bottom margins (clamped to `>= 1.0`).
    #[inline]
    pub fn content_height(&self) -> f32 {
        let h = sanitize_pos(self.height, 800.0);
        let mt = sanitize_nonneg(self.margin_top, 0.0);
        let mb = sanitize_nonneg(self.margin_bottom, 0.0);
        (h - mt - mb).max(1.0)
    }

    #[inline]
    fn safe_base_font_size(&self) -> f32 {
        sanitize_pos(self.base_font_size, 16.0).clamp(1.0, MAX_FONT_SIZE_PX)
    }

    #[inline]
    fn safe_line_height(&self) -> f32 {
        sanitize_pos(self.line_height, 1.45).clamp(1.0, 4.0)
    }

    #[inline]
    fn safe_margin_left(&self) -> f32 {
        sanitize_nonneg(self.margin_left, 0.0)
    }

    #[inline]
    fn safe_margin_top(&self) -> f32 {
        sanitize_nonneg(self.margin_top, 0.0)
    }
}

#[inline]
fn sanitize_pos(v: f32, fallback: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        fallback
    }
}

#[inline]
fn sanitize_nonneg(v: f32, fallback: f32) -> f32 {
    if v.is_finite() && v >= 0.0 {
        v
    } else {
        fallback
    }
}

/// Lay out and paginate `doc` into a deterministic [`ChapterLayout`] using default Knuth-Plass settings.
pub fn layout_chapter(
    doc: &ChapterDocument,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
) -> ChapterLayout {
    layout_chapter_with_config(doc, viewport, measurer, &KnuthPlassConfig::default())
}

/// Maximum block nesting depth lowered during pagination (defense-in-depth).
const MAX_BLOCK_DEPTH: usize = 128;

/// Lay out and paginate `doc` into a deterministic [`ChapterLayout`] with custom [`KnuthPlassConfig`].
pub fn layout_chapter_with_config(
    doc: &ChapterDocument,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
) -> ChapterLayout {
    let mut scratch = KpScratch::new();
    let mut arena = Stage1Arena::with_capacity(
        doc.blocks.len().saturating_mul(6).min(MAX_INITIAL_CAPACITY),
        (doc.plain_text.len() / 6)
            .max(doc.blocks.len().saturating_mul(16))
            .min(MAX_INITIAL_CAPACITY),
    );
    let root_ctx = BoxContext {
        x: viewport.safe_margin_left(),
        width: viewport.content_width(),
        bg: None,
        left_accent: None,
        depth: 0,
        is_in_cell: false,
    };

    let mut flow = Vec::with_capacity((doc.blocks.len() * 2).min(MAX_INITIAL_CAPACITY));
    lower_blocks(
        &doc.blocks,
        root_ctx,
        viewport,
        measurer,
        kp_config,
        &mut scratch,
        &mut arena,
        &mut flow,
    );

    paginate_flow(doc.spine_index, flow, &mut arena, viewport)
}

// ---------------------------------------------------------------------------
// Stage 1: Lower Block tree -> flat Vec<FlowItem> + Stage1Arena
// ---------------------------------------------------------------------------

/// Flat arena holding all typeset lines and display items for Stage 1,
/// eliminating per-paragraph `Vec<TypesetLine>` and `Vec<DisplayItem>` heap allocations.
struct Stage1Arena {
    lines: Vec<TypesetLine>,
    items: Vec<DisplayItem>,
}

impl Stage1Arena {
    fn with_capacity(lines_cap: usize, items_cap: usize) -> Self {
        Self {
            lines: Vec::with_capacity(lines_cap),
            items: Vec::with_capacity(items_cap),
        }
    }

    #[inline]
    fn take_item(&mut self, idx: usize) -> DisplayItem {
        std::mem::replace(
            &mut self.items[idx],
            DisplayItem::Rule {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
                color: None,
                char_offset_start: 0,
                char_offset_end: 0,
            },
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct BoxContext {
    x: f32,
    width: f32,
    bg: Option<Color>,
    left_accent: Option<(f32, Color)>,
    depth: usize,
    /// Inside a cell that is set beside others, where rows are not taken apart.
    is_in_cell: bool,
}

#[derive(Debug, Clone, Copy)]
struct BoxDecoration {
    bg_x: f32,
    bg_width: f32,
    bg_color: Option<Color>,
    pad_top: f32,
    pad_bottom: f32,
    left_accent: Option<(f32, Color)>,
}

#[derive(Debug, Clone, Copy)]
struct TypesetLine {
    height: f32,
    item_count: usize,
}

#[derive(Debug, Clone)]
enum FlowContent {
    Lines {
        line_start: u32,
        line_len: u32,
        item_start: u32,
        decoration: Option<BoxDecoration>,
        list_marker: Option<Box<DisplayItem>>,
    },
    Rule {
        x: f32,
        width: f32,
        thickness: f32,
        color: Option<Color>,
    },
    Image {
        x: f32,
        width: f32,
        height: f32,
        src: String,
        alt: String,
    },
    TableRow {
        height: f32,
        items: Vec<DisplayItem>,
        bottom_rule: Option<(f32, f32, f32)>,
    },
    Group {
        children: Vec<FlowItem>,
        /// Total height, kept because nested groups would be measured many times over.
        height: f32,
    },
    PageBreak,
}

#[derive(Debug, Clone)]
struct FlowItem {
    margin_top: f32,
    margin_bottom: f32,
    break_before: BreakBehavior,
    break_after: BreakBehavior,
    break_inside_avoid: bool,
    keep_with_next: bool,
    orphans: usize,
    widows: usize,
    char_offset_start: usize,
    char_offset_end: usize,
    content: FlowContent,
}

impl FlowItem {
    fn total_height(&self, arena: &Stage1Arena) -> f32 {
        match &self.content {
            FlowContent::Lines {
                line_start,
                line_len,
                decoration,
                ..
            } => {
                let start = *line_start as usize;
                let end = start + *line_len as usize;
                let h: f32 = arena.lines[start..end].iter().map(|l| l.height).sum();
                let pad = decoration.map(|d| d.pad_top + d.pad_bottom).unwrap_or(0.0);
                h + pad
            }
            FlowContent::Rule { thickness, .. } => *thickness,
            FlowContent::Image { height, .. } => *height,
            FlowContent::TableRow { height, .. } => *height,
            FlowContent::Group { height, .. } => *height,
            FlowContent::PageBreak => 0.0,
        }
    }

    fn min_initial_height(&self, arena: &Stage1Arena) -> f32 {
        match &self.content {
            FlowContent::Lines {
                line_start,
                line_len,
                decoration,
                ..
            } => {
                let len = *line_len as usize;
                if len == 0 {
                    return 0.0;
                }
                let start = *line_start as usize;
                let lines = &arena.lines[start..start + len];
                let count = if self.orphans > 0
                    && self.widows > 0
                    && len < self.orphans + self.widows
                {
                    len
                } else {
                    self.orphans.max(1).min(len)
                };
                let h: f32 = lines[..count].iter().map(|l| l.height).sum();
                let pad_top = decoration.map(|d| d.pad_top).unwrap_or(0.0);
                h + pad_top
            }
            FlowContent::Group { children, height } => {
                if self.break_inside_avoid {
                    *height
                } else {
                    children.first().map_or(0.0, |c| c.min_initial_height(arena))
                }
            }
            _ => self.total_height(arena),
        }
    }
}

fn group_total_height(children: &[FlowItem], arena: &Stage1Arena) -> f32 {
    let mut total = 0.0_f32;
    let mut prev_mb = 0.0_f32;
    for (idx, child) in children.iter().enumerate() {
        if idx > 0 {
            total += collapse_margins(prev_mb, child.margin_top);
        }
        total += child.total_height(arena);
        prev_mb = child.margin_bottom;
    }
    total
}

#[inline]
fn block_font_px(style: &ComputedBlockStyle, viewport: &Viewport) -> f32 {
    let base = viewport.safe_base_font_size();
    let em = if style.font_size_em.is_finite() && style.font_size_em > 0.0 {
        style.font_size_em
    } else {
        1.0
    };
    let px = em * base;
    if px.is_finite() {
        px.clamp(1.0, MAX_FONT_SIZE_PX)
    } else {
        base
    }
}

#[inline]
fn sanitize_finite(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

const MAX_SPACING_PX: f32 = 1_000_000.0;

#[inline]
fn em_to_nonneg_px(em: f32, font_px: f32, cap: f32) -> f32 {
    if !em.is_finite() || em <= 0.0 || !font_px.is_finite() || font_px <= 0.0 {
        return 0.0;
    }
    let safe_cap = if cap.is_finite() {
        cap.clamp(0.0, MAX_SPACING_PX)
    } else {
        MAX_SPACING_PX
    };
    let px = em * font_px;
    if px.is_finite() {
        px.min(safe_cap)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_text_indent_px(text_indent_em: f32, font_px: f32, box_width: f32) -> f32 {
    let raw = text_indent_em * font_px;
    if raw.is_finite() {
        raw.clamp(-box_width * 0.25, box_width * 0.5)
    } else {
        0.0
    }
}

#[inline]
fn effective_line_height(style: &ComputedBlockStyle, viewport: &Viewport) -> f32 {
    let style_lh = if style.line_height.is_finite() && style.line_height > 0.0 {
        style.line_height
    } else {
        1.45
    };
    (style_lh * (viewport.safe_line_height() / 1.45)).clamp(1.0, 4.0)
}

#[inline]
fn effective_orphans(style: &ComputedBlockStyle, viewport: &Viewport) -> usize {
    if style.orphans != 2 {
        style.orphans as usize
    } else {
        viewport.orphans as usize
    }
}

#[inline]
fn effective_widows(style: &ComputedBlockStyle, viewport: &Viewport) -> usize {
    if style.widows != 2 {
        style.widows as usize
    } else {
        viewport.widows as usize
    }
}

#[inline]
fn inset_context(ctx: BoxContext, block: &Block, font_px: f32, viewport: &Viewport) -> BoxContext {
    let min_w = (viewport.content_width() * 0.25).max(1.0);
    let max_inset = (ctx.width - min_w).max(0.0);
    let ml = sanitize_finite(block.style.margin_left_em);
    let pl = sanitize_nonneg(block.style.padding_left_em, 0.0);
    let mr = sanitize_finite(block.style.margin_right_em);
    let pr = sanitize_nonneg(block.style.padding_right_em, 0.0);
    let clamped_left = em_to_nonneg_px(ml + pl, font_px, max_inset);
    let clamped_right = em_to_nonneg_px(mr + pr, font_px, (max_inset - clamped_left).max(0.0));
    BoxContext {
        x: ctx.x + clamped_left,
        width: (ctx.width - clamped_left - clamped_right).max(1.0),
        bg: block.style.background_color.or(ctx.bg),
        left_accent: ctx.left_accent,
        depth: ctx.depth,
        is_in_cell: ctx.is_in_cell,
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_blocks(
    blocks: &[Block],
    ctx: BoxContext,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    if ctx.depth >= MAX_BLOCK_DEPTH {
        return;
    }
    let child_ctx = BoxContext {
        depth: ctx.depth + 1,
        ..ctx
    };
    for block in blocks {
        lower_block(block, child_ctx, viewport, measurer, kp_config, scratch, arena, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_block(
    block: &Block,
    ctx: BoxContext,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    if ctx.depth > MAX_BLOCK_DEPTH {
        return;
    }
    let font_px = block_font_px(&block.style, viewport);
    let v_cap = (viewport.content_height() * 4.0).max(4096.0);
    let margin_top = em_to_nonneg_px(block.style.margin_top_em, font_px, v_cap);
    let margin_bottom = em_to_nonneg_px(block.style.margin_bottom_em, font_px, v_cap);
    let pad_top = em_to_nonneg_px(block.style.padding_top_em, font_px, v_cap);
    let pad_bottom = em_to_nonneg_px(block.style.padding_bottom_em, font_px, v_cap);

    match &block.kind {
        BlockKind::ThematicBreak => {
            let rule_w = (ctx.width * 0.6).max(1.0);
            let rule_x = ctx.x + (ctx.width - rule_w) * 0.5;
            out.push(FlowItem {
                margin_top: margin_top.max(font_px * 0.5),
                margin_bottom: margin_bottom.max(font_px * 0.5),
                break_before: block.style.break_before,
                break_after: block.style.break_after,
                break_inside_avoid: true,
                keep_with_next: false,
                orphans: 1,
                widows: 1,
                char_offset_start: block.char_offset,
                char_offset_end: block.char_offset,
                content: FlowContent::Rule {
                    x: rule_x,
                    width: rule_w,
                    thickness: 1.0,
                    color: block.style.color.or(Some(Color::rgb(160, 160, 160))),
                },
            });
        }

        BlockKind::Image {
            src,
            alt,
            width,
            height,
        } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let (img_w, img_h) = fit_image_dimensions(
                *width,
                *height,
                inner.width,
                viewport.content_height(),
            );
            let img_x = match block.style.text_align {
                TextAlign::Right => inner.x + (inner.width - img_w).max(0.0),
                TextAlign::Left => inner.x,
                TextAlign::Center | TextAlign::Justify => {
                    inner.x + ((inner.width - img_w) * 0.5).max(0.0)
                }
            };
            out.push(FlowItem {
                margin_top,
                margin_bottom,
                break_before: block.style.break_before,
                break_after: block.style.break_after,
                break_inside_avoid: true,
                keep_with_next: false,
                orphans: 1,
                widows: 1,
                char_offset_start: block.char_offset,
                char_offset_end: block.char_offset,
                content: FlowContent::Image {
                    x: img_x,
                    width: img_w,
                    height: img_h,
                    src: src.clone(),
                    alt: alt.clone(),
                },
            });
        }

        BlockKind::Heading { .. } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let (line_start, line_len, item_start) = typeset_inlines(
                &block.inlines,
                &block.style,
                inner.x,
                inner.width,
                0.0,
                viewport,
                measurer,
                &KnuthPlassConfig { hyphenate: false, ..*kp_config },
                scratch,
                arena,
            );
            if line_len == 0 {
                if block.style.break_before == BreakBehavior::Always
                    || block.style.break_after == BreakBehavior::Always
                {
                    emit_page_break_marker(block, out);
                }
                return;
            }
            let decoration = make_decoration(inner, pad_top, pad_bottom);
            let line_count = (line_len as usize).max(1);
            out.push(FlowItem {
                margin_top,
                margin_bottom,
                break_before: block.style.break_before,
                break_after: block.style.break_after,
                break_inside_avoid: true,
                keep_with_next: block.style.break_after != BreakBehavior::Always,
                orphans: line_count,
                widows: line_count,
                char_offset_start: block.char_offset,
                char_offset_end: block.char_offset + block.char_len,
                content: FlowContent::Lines {
                    line_start,
                    line_len,
                    item_start,
                    decoration,
                    list_marker: None,
                },
            });
        }

        BlockKind::Paragraph | BlockKind::Figcaption | BlockKind::Preformatted => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let is_pre = matches!(block.kind, BlockKind::Preformatted);
            let pre_style_storage;
            let style_ref = if is_pre {
                pre_style_storage = ComputedBlockStyle {
                    text_align: TextAlign::Left,
                    text_indent_em: 0.0,
                    ..block.style.clone()
                };
                &pre_style_storage
            } else {
                &block.style
            };
            let first_indent = if is_pre {
                0.0
            } else {
                sanitize_text_indent_px(style_ref.text_indent_em, font_px, inner.width)
                    .max(-inner.x)
            };
            let (line_start, line_len, item_start) = typeset_inlines(
                &block.inlines,
                style_ref,
                inner.x,
                inner.width,
                first_indent,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
            );
            if line_len == 0 {
                if block.style.break_before == BreakBehavior::Always
                    || block.style.break_after == BreakBehavior::Always
                {
                    emit_page_break_marker(block, out);
                }
                return;
            }
            let decoration = make_decoration(inner, pad_top, pad_bottom);
            out.push(FlowItem {
                margin_top,
                margin_bottom,
                break_before: block.style.break_before,
                break_after: block.style.break_after,
                break_inside_avoid: block.style.break_inside_avoid,
                keep_with_next: block.style.break_after == BreakBehavior::Avoid,
                orphans: effective_orphans(&block.style, viewport),
                widows: effective_widows(&block.style, viewport),
                char_offset_start: block.char_offset,
                char_offset_end: block.char_offset + block.char_len,
                content: FlowContent::Lines {
                    line_start,
                    line_len,
                    item_start,
                    decoration,
                    list_marker: None,
                },
            });
        }

        BlockKind::Blockquote => {
            let mut inner = inset_context(ctx, block, font_px, viewport);
            let accent_x = (inner.x - font_px * 0.5).max(viewport.safe_margin_left());
            inner.left_accent = Some((accent_x, Color::rgb(140, 140, 140)));
            lower_nested_or_leaf(
                block,
                inner,
                margin_top,
                margin_bottom,
                pad_top,
                pad_bottom,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::Aside { is_footnote } => {
            let mut inner = inset_context(ctx, block, font_px, viewport);
            if *is_footnote && inner.left_accent.is_none() {
                let accent_x = (inner.x - font_px * 0.35).max(viewport.safe_margin_left());
                inner.left_accent = Some((accent_x, Color::rgb(170, 170, 170)));
            }
            lower_nested_or_leaf(
                block,
                inner,
                margin_top,
                margin_bottom,
                pad_top,
                pad_bottom,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::List { .. } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            lower_container_children(
                block,
                inner,
                margin_top,
                margin_bottom,
                block.style.break_inside_avoid,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::ListItem { marker } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let start_idx = out.len();
            lower_nested_or_leaf(
                block,
                inner,
                margin_top,
                margin_bottom,
                pad_top,
                pad_bottom,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
            if let Some(marker_text) = marker {
                if !marker_text.is_empty() && start_idx < out.len() {
                    attach_list_marker(
                        &mut out[start_idx],
                        marker_text,
                        inner.x,
                        font_px,
                        block,
                        viewport,
                        measurer,
                        arena,
                    );
                }
            }
        }

        BlockKind::Figure => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let start = out.len();
            lower_container_children(
                block,
                inner,
                margin_top,
                margin_bottom,
                block.style.break_inside_avoid,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
            // Keep an image and its caption on the same page instead of letting a full-height
            // image push the caption onto the next page as an orphan.
            if let Some(FlowItem {
                margin_top: mt,
                margin_bottom: mb,
                content: FlowContent::Group { height, children },
                ..
            }) = out.get_mut(start)
            {
                let page_h = viewport.content_height();
                let img_sum: f32 = children
                    .iter()
                    .filter_map(|c| match c.content {
                        FlowContent::Image { height: h, .. } => Some(h),
                        _ => None,
                    })
                    .sum();
                let rest = (*height - img_sum).max(0.0);
                if rest > 0.0 && img_sum > 0.0 && *mt + *height + *mb > page_h {
                    let room = (page_h - rest - *mt - *mb - 4.0).max(page_h * 0.45);
                    if room < img_sum {
                        let scale = room / img_sum;
                        for child in children.iter_mut() {
                            if let FlowContent::Image { x, width, height: h, .. } = &mut child.content {
                                let old_w = *width;
                                *width *= scale;
                                *h *= scale;
                                *x += (old_w - *width) * 0.5;
                            }
                        }
                        *height = group_total_height(children, arena);
                    }
                }
            }
        }

        BlockKind::Table => {
            let inner = inset_context(ctx, block, font_px, viewport);
            lower_table(
                block,
                inner,
                margin_top,
                margin_bottom,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::TableRow { .. } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            let num_cols = count_row_cols(block).max(1);
            lower_table_row(
                block,
                num_cols,
                inner,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::TableCell { .. } => {
            let inner = inset_context(ctx, block, font_px, viewport);
            lower_nested_or_leaf(
                block,
                inner,
                margin_top,
                margin_bottom,
                pad_top,
                pad_bottom,
                viewport,
                measurer,
                kp_config,
                scratch,
                arena,
                out,
            );
        }

        BlockKind::Container => {
            if block.children.is_empty() && block.inlines.is_empty() {
                if block.style.break_before == BreakBehavior::Always
                    || block.style.break_after == BreakBehavior::Always
                {
                    emit_page_break_marker(block, out);
                }
                return;
            }
            let inner = inset_context(ctx, block, font_px, viewport);
            if !block.children.is_empty() {
                lower_container_children(
                    block,
                    inner,
                    margin_top,
                    margin_bottom,
                    block.style.break_inside_avoid,
                    viewport,
                    measurer,
                    kp_config,
                    scratch,
                    arena,
                    out,
                );
            } else {
                lower_nested_or_leaf(
                    block,
                    inner,
                    margin_top,
                    margin_bottom,
                    pad_top,
                    pad_bottom,
                    viewport,
                    measurer,
                    kp_config,
                    scratch,
                    arena,
                    out,
                );
            }
        }
    }
}

fn emit_page_break_marker(block: &Block, out: &mut Vec<FlowItem>) {
    out.push(FlowItem {
        margin_top: 0.0,
        margin_bottom: 0.0,
        break_before: block.style.break_before,
        break_after: block.style.break_after,
        break_inside_avoid: true,
        keep_with_next: false,
        orphans: 1,
        widows: 1,
        char_offset_start: block.char_offset,
        char_offset_end: block.char_offset,
        content: FlowContent::PageBreak,
    });
}

fn make_decoration(ctx: BoxContext, pad_top: f32, pad_bottom: f32) -> Option<BoxDecoration> {
    if ctx.bg.is_none() && ctx.left_accent.is_none() && pad_top <= 0.0 && pad_bottom <= 0.0 {
        return None;
    }
    Some(BoxDecoration {
        bg_x: ctx.x,
        bg_width: ctx.width,
        bg_color: ctx.bg,
        pad_top,
        pad_bottom,
        left_accent: ctx.left_accent,
    })
}

#[allow(clippy::too_many_arguments)]
fn lower_nested_or_leaf(
    block: &Block,
    inner: BoxContext,
    margin_top: f32,
    margin_bottom: f32,
    pad_top: f32,
    pad_bottom: f32,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    if !block.children.is_empty() {
        lower_container_children(
            block,
            inner,
            margin_top,
            margin_bottom,
            block.style.break_inside_avoid,
            viewport,
            measurer,
            kp_config,
            scratch,
            arena,
            out,
        );
        return;
    }
    if block.inlines.is_empty() {
        if block.style.break_before == BreakBehavior::Always
            || block.style.break_after == BreakBehavior::Always
        {
            emit_page_break_marker(block, out);
        }
        return;
    }

    let font_px = block_font_px(&block.style, viewport);
    let first_indent = sanitize_text_indent_px(block.style.text_indent_em, font_px, inner.width)
        .max(-inner.x);
    let (line_start, line_len, item_start) = typeset_inlines(
        &block.inlines,
        &block.style,
        inner.x,
        inner.width,
        first_indent,
        viewport,
        measurer,
        kp_config,
        scratch,
        arena,
    );
    if line_len == 0 {
        return;
    }
    let decoration = make_decoration(inner, pad_top, pad_bottom);
    out.push(FlowItem {
        margin_top,
        margin_bottom,
        break_before: block.style.break_before,
        break_after: block.style.break_after,
        break_inside_avoid: block.style.break_inside_avoid,
        keep_with_next: block.style.break_after == BreakBehavior::Avoid,
        orphans: effective_orphans(&block.style, viewport),
        widows: effective_widows(&block.style, viewport),
        char_offset_start: block.char_offset,
        char_offset_end: block.char_offset + block.char_len,
        content: FlowContent::Lines {
            line_start,
            line_len,
            item_start,
            decoration,
            list_marker: None,
        },
    });
}

#[allow(clippy::too_many_arguments)]
fn lower_container_children(
    block: &Block,
    inner: BoxContext,
    margin_top: f32,
    margin_bottom: f32,
    wrap_as_group: bool,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    let mut children_flow = Vec::new();
    lower_blocks(
        &block.children,
        inner,
        viewport,
        measurer,
        kp_config,
        scratch,
        arena,
        &mut children_flow,
    );

    if children_flow.is_empty() {
        if block.style.break_before == BreakBehavior::Always
            || block.style.break_after == BreakBehavior::Always
        {
            emit_page_break_marker(block, out);
        }
        return;
    }

    if wrap_as_group {
        out.push(FlowItem {
            margin_top,
            margin_bottom,
            break_before: block.style.break_before,
            break_after: block.style.break_after,
            break_inside_avoid: true,
            keep_with_next: block.style.break_after == BreakBehavior::Avoid,
            orphans: 1,
            widows: 1,
            char_offset_start: block.char_offset,
            char_offset_end: block.char_offset + block.char_len,
            content: FlowContent::Group {
                height: group_total_height(&children_flow, arena),
                children: children_flow,
            },
        });
    } else {
        // Propagate outer margins and break behaviors to first/last child.
        if let Some(first) = children_flow.first_mut() {
            first.margin_top = collapse_margins(margin_top, first.margin_top);
            if block.style.break_before == BreakBehavior::Always {
                first.break_before = BreakBehavior::Always;
            }
        }
        if let Some(last) = children_flow.last_mut() {
            last.margin_bottom = collapse_margins(margin_bottom, last.margin_bottom);
            if block.style.break_after == BreakBehavior::Always {
                last.break_after = BreakBehavior::Always;
            } else if block.style.break_after == BreakBehavior::Avoid {
                last.keep_with_next = true;
            }
        }
        out.extend(children_flow);
    }
}

#[allow(clippy::too_many_arguments)]
fn attach_list_marker(
    first_item: &mut FlowItem,
    marker_text: &str,
    item_x: f32,
    font_px: f32,
    block: &Block,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    arena: &Stage1Arena,
) {
    match &mut first_item.content {
        FlowContent::Lines {
            line_start,
            line_len,
            list_marker,
            ..
        } => {
            if *line_len > 0 {
                let first_line = arena.lines[*line_start as usize];
                let style = ComputedInlineStyle::from_block(&block.style);
                let font = FontSpec::from_inline(&style, viewport.safe_base_font_size());
                let fm = measurer.font_metrics(&font);
                let marker_w = measurer.measure_str(marker_text, &font);
                let marker_x = (item_x - marker_w - 0.4 * font_px).max(viewport.safe_margin_left());
                let baseline_offset =
                    ((first_line.height - (fm.ascent + fm.descent)) * 0.5 + fm.ascent)
                        .clamp(fm.ascent.min(first_line.height), first_line.height);
                // Zero-length char/byte span so hit_test & offset invariants stay pristine.
                *list_marker = Some(Box::new(DisplayItem::TextRun {
                    x: marker_x,
                    y: 0.0,
                    baseline: baseline_offset,
                    width: marker_w,
                    height: first_line.height,
                    text: marker_text.to_string(),
                    style,
                    font_size_px: font.size_px,
                    char_offset_start: block.char_offset,
                    char_offset_end: block.char_offset,
                    byte_offset_start: block.byte_offset,
                    byte_offset_end: block.byte_offset,
                    link_href: None,
                }));
            }
        }
        FlowContent::Group { children, .. } => {
            if let Some(first_child) = children.first_mut() {
                attach_list_marker(
                    first_child,
                    marker_text,
                    item_x,
                    font_px,
                    block,
                    viewport,
                    measurer,
                    arena,
                );
            }
        }
        _ => {}
    }
}

fn count_row_cols(row: &Block) -> usize {
    row.children
        .iter()
        .map(|cell| match cell.kind {
            BlockKind::TableCell { colspan, .. } => colspan.max(1) as usize,
            _ => 1,
        })
        .sum()
}

#[allow(clippy::too_many_arguments)]
fn lower_table(
    table: &Block,
    inner: BoxContext,
    margin_top: f32,
    margin_bottom: f32,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    if inner.depth >= MAX_BLOCK_DEPTH {
        return;
    }
    let child_ctx = BoxContext {
        depth: inner.depth + 1,
        ..inner
    };

    let num_cols = table
        .children
        .iter()
        .map(count_row_cols)
        .max()
        .unwrap_or(1)
        .max(1);

    let start_len = out.len();
    for row in &table.children {
        if matches!(row.kind, BlockKind::TableRow { .. }) {
            lower_table_row(
                row, num_cols, child_ctx, viewport, measurer, kp_config, scratch, arena, out,
            );
        } else {
            lower_block(
                row, child_ctx, viewport, measurer, kp_config, scratch, arena, out,
            );
        }
    }

    if out.len() > start_len {
        out[start_len].margin_top = collapse_margins(margin_top, out[start_len].margin_top);
        if table.style.break_before == BreakBehavior::Always {
            out[start_len].break_before = BreakBehavior::Always;
        }
        if let Some(last) = out.last_mut() {
            last.margin_bottom = collapse_margins(margin_bottom, last.margin_bottom);
            if table.style.break_after == BreakBehavior::Always {
                last.break_after = BreakBehavior::Always;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_table_row(
    row: &Block,
    num_cols: usize,
    inner: BoxContext,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
    out: &mut Vec<FlowItem>,
) {
    if inner.depth >= MAX_BLOCK_DEPTH {
        return;
    }
    let col_w = (inner.width / num_cols as f32).max(1.0);
    let pad_x = 4.0_f32.min(col_w * 0.2);
    let pad_y = 3.0_f32;

    let mut row_items = Vec::new();
    let mut max_cell_h = 0.0_f32;
    let mut col_cursor = 0_usize;

    for cell in &row.children {
        let colspan = match cell.kind {
            BlockKind::TableCell { colspan, .. } => colspan.max(1) as usize,
            _ => 1,
        };
        let cell_x = inner.x + (col_cursor as f32 * col_w) + pad_x;
        let cell_w = (col_w * colspan as f32 - 2.0 * pad_x).max(1.0);
        col_cursor += colspan;

        let cell_ctx = BoxContext {
            x: cell_x,
            width: cell_w,
            bg: cell.style.background_color,
            left_accent: None,
            depth: inner.depth + 1,
            is_in_cell: true,
        };
        let cell_flow = lower_cell(cell, cell_ctx, viewport, measurer, kp_config, scratch, arena);

        // Render cell_flow vertically starting at y = pad_y.
        let mut cy = pad_y;
        let mut prev_mb = 0.0_f32;
        for (idx, item) in cell_flow.into_iter().enumerate() {
            if idx > 0 {
                cy += collapse_margins(prev_mb, item.margin_top);
            }
            let mb = item.margin_bottom;
            emit_flow_item_unpaginated(item, cy, arena, &mut row_items, &mut cy);
            prev_mb = mb;
        }
        max_cell_h = max_cell_h.max(cy - pad_y);
    }

    let row_height = (max_cell_h + 2.0 * pad_y).max(viewport.safe_base_font_size());
    if row_height > viewport.content_height() && !inner.is_in_cell {
        // No page can hold it, so its cells follow each other like other text.
        let start = out.len();
        for cell in &row.children {
            let cell_ctx = BoxContext {
                x: inner.x + pad_x,
                width: (inner.width - 2.0 * pad_x).max(1.0),
                bg: cell.style.background_color,
                left_accent: None,
                depth: inner.depth + 1,
                is_in_cell: false,
            };
            let mut flow = lower_cell(cell, cell_ctx, viewport, measurer, kp_config, scratch, arena);
            if let Some(first) = flow.first_mut() {
                first.margin_top = first.margin_top.max(viewport.safe_base_font_size() * 0.5);
            }
            out.append(&mut flow);
        }
        if let [first, ..] = &mut out[start..] {
            first.break_before = row.style.break_before;
        }
        if let [.., last] = &mut out[start..] {
            last.break_after = row.style.break_after;
        }
        return;
    }
    out.push(FlowItem {
        margin_top: 0.0,
        margin_bottom: 0.0,
        break_before: row.style.break_before,
        break_after: row.style.break_after,
        break_inside_avoid: true,
        keep_with_next: matches!(row.kind, BlockKind::TableRow { is_header: true }),
        orphans: 1,
        widows: 1,
        char_offset_start: row.char_offset,
        char_offset_end: row.char_offset + row.char_len,
        content: FlowContent::TableRow {
            height: row_height,
            items: row_items,
            bottom_rule: Some((inner.x, inner.width, 1.0)),
        },
    });
}

/// What is in a cell, from top to bottom.
fn lower_cell(
    cell: &Block,
    ctx: BoxContext,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
) -> Vec<FlowItem> {
    let mut cell_flow = Vec::new();
    if !cell.children.is_empty() {
        lower_blocks(
            &cell.children,
            ctx,
            viewport,
            measurer,
            kp_config,
            scratch,
            arena,
            &mut cell_flow,
        );
    } else if !cell.inlines.is_empty() {
        let (line_start, line_len, item_start) = typeset_inlines(
            &cell.inlines,
            &cell.style,
            ctx.x,
            ctx.width,
            0.0,
            viewport,
            measurer,
            kp_config,
            scratch,
            arena,
        );
        if line_len > 0 {
            cell_flow.push(FlowItem {
                margin_top: 0.0,
                margin_bottom: 0.0,
                break_before: BreakBehavior::Auto,
                break_after: BreakBehavior::Auto,
                break_inside_avoid: false,
                keep_with_next: false,
                orphans: 1,
                widows: 1,
                char_offset_start: cell.char_offset,
                char_offset_end: cell.char_offset + cell.char_len,
                content: FlowContent::Lines {
                    line_start,
                    line_len,
                    item_start,
                    decoration: None,
                    list_marker: None,
                },
            });
        }
    }
    cell_flow
}

fn emit_flow_item_unpaginated(
    item: FlowItem,
    start_y: f32,
    arena: &mut Stage1Arena,
    out_items: &mut Vec<DisplayItem>,
    cursor_y: &mut f32,
) {
    match item.content {
        FlowContent::Lines {
            line_start,
            line_len,
            item_start,
            decoration,
            mut list_marker,
        } => {
            let pad_top = decoration.map(|d| d.pad_top).unwrap_or(0.0);
            let pad_bottom = decoration.map(|d| d.pad_bottom).unwrap_or(0.0);
            let l_start = line_start as usize;
            let l_end = l_start + line_len as usize;
            let lines_h: f32 = arena.lines[l_start..l_end].iter().map(|l| l.height).sum();
            if let Some(dec) = decoration {
                emit_decoration(
                    dec,
                    start_y,
                    lines_h + pad_top + pad_bottom,
                    item.char_offset_start,
                    item.char_offset_end,
                    out_items,
                );
            }
            let mut y = start_y + pad_top;
            let mut item_cursor = item_start as usize;
            for li in l_start..l_end {
                if let Some(mut m) = list_marker.take() {
                    offset_display_item_y(&mut m, y);
                    out_items.push(*m);
                }
                let line = arena.lines[li];
                emit_arena_items(arena, &mut item_cursor, line.item_count, y, out_items);
                y += line.height;
            }
            *cursor_y = y + pad_bottom;
        }
        FlowContent::Rule {
            x,
            width,
            thickness,
            color,
        } => {
            out_items.push(DisplayItem::Rule {
                x,
                y: start_y,
                width,
                height: thickness,
                color,
                char_offset_start: item.char_offset_start,
                char_offset_end: item.char_offset_end,
            });
            *cursor_y = start_y + thickness;
        }
        FlowContent::Image {
            x,
            width,
            height,
            src,
            alt,
        } => {
            out_items.push(DisplayItem::Image {
                x,
                y: start_y,
                width,
                height,
                src,
                alt,
                char_offset_start: item.char_offset_start,
                char_offset_end: item.char_offset_end,
            });
            *cursor_y = start_y + height;
        }
        FlowContent::TableRow {
            height,
            items,
            bottom_rule,
        } => {
            for mut di in items {
                offset_display_item_y(&mut di, start_y);
                out_items.push(di);
            }
            if let Some((rx, rw, rt)) = bottom_rule {
                out_items.push(DisplayItem::Rule {
                    x: rx,
                    y: start_y + height - rt,
                    width: rw,
                    height: rt,
                    color: Some(Color::rgb(200, 200, 200)),
                    char_offset_start: item.char_offset_start,
                    char_offset_end: item.char_offset_end,
                });
            }
            *cursor_y = start_y + height;
        }
        FlowContent::Group { children, .. } => {
            let mut y = start_y;
            let mut prev_mb = 0.0_f32;
            for (idx, child) in children.into_iter().enumerate() {
                if idx > 0 {
                    y += collapse_margins(prev_mb, child.margin_top);
                }
                let mb = child.margin_bottom;
                emit_flow_item_unpaginated(child, y, arena, out_items, &mut y);
                prev_mb = mb;
            }
            *cursor_y = y;
        }
        FlowContent::PageBreak => {}
    }
}

fn fit_image_dimensions(
    width: Option<u32>,
    height: Option<u32>,
    max_w: f32,
    max_h: f32,
) -> (f32, f32) {
    let mw = max_w.max(1.0);
    let mh = max_h.max(1.0);
    match (width, height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => {
            let wf = w as f32;
            let hf = h as f32;
            let scale = (mw / wf).min(mh / hf).min(1.0);
            ((wf * scale).max(1.0), (hf * scale).max(1.0))
        }
        (Some(w), None) if w > 0 => {
            let wf = (w as f32).min(mw);
            let hf = (wf * 0.6).min(mh * 0.5).max(1.0);
            (wf.max(1.0), hf)
        }
        (None, Some(h)) if h > 0 => {
            let hf = (h as f32).min(mh);
            let wf = (hf * 1.5).min(mw).max(1.0);
            (wf, hf.max(1.0))
        }
        _ => {
            let wf = mw.clamp(1.0, 300.0);
            let hf = (wf * 0.6).min(mh * 0.5).max(1.0);
            (wf, hf)
        }
    }
}

/// Width and height of a picture in a line, in the `room` it has.
pub(crate) fn line_image_size(
    width: Option<u32>,
    height: Option<u32>,
    base_font_size: f32,
    room: (f32, f32),
) -> (f32, f32) {
    // A picture that is not known is as wide as a few letters.
    let is_unknown = width.is_none() && height.is_none();
    let guess = is_unknown.then_some((base_font_size * 4.0) as u32);
    fit_image_dimensions(width.or(guess), height, room.0, room.1)
}

/// The room for pictures inside a block, whose padding is on the page with them.
fn image_room(style: &ComputedBlockStyle, viewport: &Viewport) -> f32 {
    let padding = (style.padding_top_em + style.padding_bottom_em).max(0.0) * block_font_px(style, viewport);
    (viewport.content_height() - padding).max(viewport.content_height() * 0.25)
}

#[allow(clippy::too_many_arguments)]
fn typeset_inlines(
    inlines: &[Inline],
    block_style: &ComputedBlockStyle,
    base_x: f32,
    available_width: f32,
    first_line_indent: f32,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    kp_config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    arena: &mut Stage1Arena,
) -> (u32, u32, u32) {
    if inlines.is_empty() {
        return (0, 0, 0);
    }

    let base_font_size = viewport.safe_base_font_size();
    let avail = available_width.max(1.0);

    // Precompute FontSpec & FontMetrics once per inline into reusable scratch buffer
    // so both tokenization and line building share them without duplicate calls/clones.
    let mut inline_fonts = std::mem::take(&mut scratch.inline_fonts);
    inline_fonts.clear();
    inline_fonts.reserve(inlines.len());
    for inline in inlines {
        match inline {
            Inline::Text { style, .. } => {
                let spec = FontSpec::from_inline(style, base_font_size);
                let fm = measurer.font_metrics(&spec);
                inline_fonts.push(Some((spec, fm)));
            }
            _ => inline_fonts.push(None),
        }
    }

    let indic_height = if measurer.shapes() {
        indic_line_height(inlines, &inline_fonts, viewport, measurer)
    } else {
        0.0
    };
    let kp_config = &KnuthPlassConfig { max_image_height: image_room(block_style, viewport), ..*kp_config };
    // Kannada words are long and can be divided almost anywhere. When the right edge is
    // uneven anyway, let it be a little more so rather than divide a word on every line.
    let relaxed;
    let kp_config = if indic_height > 0.0 && block_style.text_align != TextAlign::Justify {
        relaxed = KnuthPlassConfig {
            emergency_stretch: kp_config.emergency_stretch.max(avail * RAGGED_SLACK),
            soft_hyphen_penalty: kp_config.soft_hyphen_penalty * 2.0,
            flagged_demerits: kp_config.flagged_demerits * 10.0,
            ..*kp_config
        };
        &relaxed
    } else {
        kp_config
    };

    let mut items = std::mem::take(&mut scratch.items);
    tokenize_inlines_with_fonts(
        inlines,
        &inline_fonts,
        block_style,
        avail,
        base_font_size,
        measurer,
        kp_config,
        &mut items,
    );
    if items.is_empty() {
        scratch.items = items;
        scratch.inline_fonts = inline_fonts;
        return (0, 0, 0);
    }

    // A first word that has no room after the indent starts further to the left.
    let first_word: f32 = items
        .iter()
        .map_while(|item| if let KpItem::Box { width, .. } = item { Some(*width) } else { None })
        .sum();
    let first_line_indent = first_line_indent.min((avail - first_word).max(0.0));

    let mut broken = std::mem::take(&mut scratch.lines);
    break_items_into(&items, avail, first_line_indent, kp_config, scratch, &mut broken);
    let block_font_px = block_font_px(block_style, viewport);
    let eff_lh = effective_line_height(block_style, viewport).max(indic_height);
    let base_line_height = (block_font_px * eff_lh).max(1.0);

    let line_start = arena.lines.len() as u32;
    let item_start = arena.items.len() as u32;
    let est_display_items = if block_style.text_align == TextAlign::Justify {
        items.len() / 2 + broken.len()
    } else {
        broken.len() * 2
    };
    arena.items.reserve(est_display_items);
    arena.lines.reserve(broken.len());

    for (line_idx, line) in broken.iter().enumerate() {
        let typeset = build_typeset_line(
            line_idx,
            line,
            &items,
            inlines,
            &inline_fonts,
            block_style,
            base_x,
            avail,
            first_line_indent,
            base_font_size,
            eff_lh,
            base_line_height,
            viewport,
            measurer,
            &mut arena.items,
        );
        arena.lines.push(typeset);
    }

    let line_len = (arena.lines.len() as u32) - line_start;
    scratch.items = items;
    scratch.lines = broken;
    scratch.inline_fonts = inline_fonts;
    (line_start, line_len, item_start)
}

/// Part of the line width by which uneven lines of Kannada may differ without penalty.
const RAGGED_SLACK: f32 = 0.08;

/// Line height, as a multiple of the font size, that the fonts recommend for the Indic text
/// in `inlines`, or 0 if there is none. Its signs above and below the letters would touch
/// the next line at a line height made for Latin. Follows the reader's line height setting.
fn indic_line_height(
    inlines: &[Inline],
    inline_fonts: &[Option<(FontSpec, FontMetrics)>],
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
) -> f32 {
    let mut height = 0.0_f32;
    for (inline, font) in inlines.iter().zip(inline_fonts) {
        if let (Inline::Text { text, .. }, Some((spec, _))) = (inline, font) {
            if text.is_ascii() {
                continue;
            }
            // One letter of each script, as each can have its own font.
            let mut seen = 0_u32;
            for ch in text.chars().filter(|&ch| is_indic(ch)) {
                let script = 1 << ((ch as u32 - 0x0900) >> 7);
                // Dandas are shared by all scripts.
                if seen & script == 0 && !matches!(ch, '\u{0964}' | '\u{0965}') {
                    seen |= script;
                    let font_lh = measurer.line_height_em(ch, spec).map_or(0.0, |lh| lh.max(1.65));
                    height = height.max(font_lh);
                }
            }
        }
    }
    (height * (viewport.safe_line_height() / 1.45)).clamp(0.0, 4.0)
}

/// How much wider the first and last box of a line are than line breaking assumed.
///
/// It measured parts of a word as they are inside the word. When the line divides the word,
/// the part is drawn alone, where its first or last letter can have a different shape.
struct EdgeWidths {
    first: f32,
    last: f32,
    /// Room between the last letter and an added hyphen.
    hyphen_gap: f32,
}

impl EdgeWidths {
    fn new(
        line: &BrokenLine,
        items: &[KpItem],
        inlines: &[Inline],
        inline_fonts: &[Option<(FontSpec, FontMetrics)>],
        measurer: &dyn TextMeasurer,
    ) -> Self {
        let mut edges = Self { first: 0.0, last: 0.0, hyphen_gap: 0.0 };
        if !measurer.shapes() || line.start_item >= line.end_item {
            return edges;
        }
        let is_break = |idx: usize| {
            matches!(items.get(idx), Some(KpItem::Penalty { penalty, .. }) if *penalty > -INF_PENALTY)
        };
        let starts_inside = line.start_item > 0 && is_break(line.start_item - 1);
        let ends_inside = is_break(line.end_item);
        let line_items = &items[line.start_item..line.end_item];
        // Boxes of one inline with nothing but unused breaks between them are drawn together.
        let difference = |part: &mut dyn Iterator<Item = &KpItem>| {
            let mut slice: Option<TextSliceRef> = None;
            let mut width = 0.0;
            let mut boxes = 0;
            for item in part {
                match *item {
                    KpItem::Box { width: w, slice: s, is_image: false } => {
                        let whole = slice.get_or_insert(s);
                        if whole.inline_idx != s.inline_idx {
                            break;
                        }
                        whole.byte_start = whole.byte_start.min(s.byte_start);
                        whole.byte_end = whole.byte_end.max(s.byte_end);
                        width += w;
                        boxes += 1;
                    }
                    KpItem::Penalty { .. } => {}
                    _ => break,
                }
            }
            let Some(s) = slice else { return (0.0, 0, 0.0) };
            match (&inlines[s.inline_idx as usize], &inline_fonts[s.inline_idx as usize]) {
                (Inline::Text { text, .. }, Some((font, _))) => {
                    let part = &text[s.byte_start as usize..s.byte_end as usize];
                    let run = ShapedRun::new(part, font, measurer);
                    (run.width - width, boxes, run.hyphen_gap())
                }
                _ => (0.0, 0, 0.0),
            }
        };
        let mut only_one_word = false;
        if starts_inside {
            let boxes;
            (edges.first, boxes, edges.hyphen_gap) = difference(&mut line_items.iter());
            only_one_word = boxes == line_items.iter().filter(|i| matches!(i, KpItem::Box { .. })).count();
        }
        if ends_inside && !only_one_word {
            (edges.last, _, edges.hyphen_gap) = difference(&mut line_items.iter().rev());
        }
        if line.ends_with_soft_hyphen.is_none() || !ends_inside {
            edges.hyphen_gap = 0.0;
        }
        edges
    }
}

/// How the spaces of a line change to make it fit.
struct SpaceFit {
    /// Change for each unit of stretch, shrink or width, depending on `kind`.
    ratio: f32,
    kind: SpaceChange,
    /// Total change.
    added: f32,
}

enum SpaceChange {
    None,
    Stretch,
    Shrink,
    /// The line has no shrink but is slightly too wide.
    Width,
}

impl SpaceFit {
    fn new(line_items: &[KpItem], room: f32, justify: bool) -> Self {
        let none = Self { ratio: 0.0, kind: SpaceChange::None, added: 0.0 };
        if room.abs() < 1e-4 || (!justify && room > 0.0) {
            return none;
        }
        let (mut widths, mut stretch, mut shrink) = (0.0_f32, 0.0_f32, 0.0_f32);
        for item in line_items {
            if let KpItem::Glue { width, stretch: y, shrink: z, .. } = *item {
                widths += width;
                stretch += y;
                shrink += z;
            }
        }
        let (kind, total) = if room > 0.0 {
            (SpaceChange::Stretch, stretch)
        } else if shrink > 0.0 {
            (SpaceChange::Shrink, shrink)
        } else {
            (SpaceChange::Width, widths)
        };
        if total <= 0.0 {
            return none;
        }
        // Spaces never become narrower than nothing.
        let added = room.max(-widths);
        let ratio = added / total;
        let too_narrow = |item: &KpItem| {
            matches!(*item, KpItem::Glue { width, shrink, .. } if width + ratio * shrink < 0.0)
        };
        if matches!(kind, SpaceChange::Shrink) && line_items.iter().any(too_narrow) {
            return Self { ratio: added / widths, kind: SpaceChange::Width, added };
        }
        Self { ratio, kind, added }
    }

    fn width(&self, width: f32, stretch: f32, shrink: f32) -> f32 {
        let part = match self.kind {
            SpaceChange::None => 0.0,
            SpaceChange::Stretch => stretch,
            SpaceChange::Shrink => shrink,
            SpaceChange::Width => width,
        };
        (width + self.ratio * part).max(0.0)
    }
}

#[allow(clippy::too_many_arguments)]
fn build_typeset_line(
    line_idx: usize,
    line: &BrokenLine,
    items: &[KpItem],
    inlines: &[Inline],
    inline_fonts: &[Option<(FontSpec, FontMetrics)>],
    block_style: &ComputedBlockStyle,
    base_x: f32,
    available_width: f32,
    first_line_indent: f32,
    base_font_size: f32,
    eff_lh: f32,
    base_line_height: f32,
    viewport: &Viewport,
    measurer: &dyn TextMeasurer,
    out_items: &mut Vec<DisplayItem>,
) -> TypesetLine {
    let indent = if line_idx == 0 { first_line_indent } else { 0.0 };
    let line_avail = (available_width - indent).max(1.0);
    let is_justified = block_style.text_align == TextAlign::Justify;
    let stretches = is_justified && !line.is_forced_or_last;
    // The last line is not stretched, but may have to be shrunk to fit.
    let justify = stretches || is_justified && line.adjustment_ratio < 0.0;

    // First pass: determine max line height & baseline metrics across fragments on this line.
    let mut line_height = base_line_height;
    let mut max_ascent = base_line_height * 0.72;
    let mut max_descent = base_line_height * 0.18;

    if let ([_], Some((spec, fm))) = (inlines, &inline_fonts[0]) {
        let lh = spec.size_px * eff_lh;
        if lh > line_height {
            line_height = lh;
        }
        if fm.ascent > max_ascent {
            max_ascent = fm.ascent;
        }
        if fm.descent > max_descent {
            max_descent = fm.descent;
        }
    } else {
        for item in &items[line.start_item..line.end_item] {
            if let KpItem::Box { width: box_width, slice, is_image } = *item {
                if is_image {
                    if let Inline::Image { width, height, .. } = &inlines[slice.inline_idx as usize]
                    {
                        let room = (box_width, image_room(block_style, viewport));
                        let (_, img_h) = line_image_size(*width, *height, base_font_size, room);
                        if img_h > line_height {
                            line_height = img_h;
                        }
                    }
                } else if let Some((spec, fm)) = &inline_fonts[slice.inline_idx as usize] {
                    let lh = spec.size_px * eff_lh;
                    if lh > line_height {
                        line_height = lh;
                    }
                    if fm.ascent > max_ascent {
                        max_ascent = fm.ascent;
                    }
                    if fm.descent > max_descent {
                        max_descent = fm.descent;
                    }
                }
            }
        }
    }

    let baseline_offset = ((line_height - (max_ascent + max_descent)) * 0.5 + max_ascent)
        .clamp(max_ascent.min(line_height), line_height);

    let line_items = &items[line.start_item..line.end_item];
    let edges = EdgeWidths::new(line, items, inlines, inline_fonts, measurer);
    // Line breaking estimated the room before the hyphen.
    let hyphen_width = line.ends_with_soft_hyphen.map_or(0.0, |(inline_idx, width, _)| {
        let font = inline_fonts.get(inline_idx as usize).and_then(Option::as_ref);
        font.filter(|_| measurer.shapes()).map_or(width, |(_, fm)| fm.hyphen_width)
    });
    let estimated = line.ends_with_soft_hyphen.map_or(0.0, |(_, width, _)| width);
    let natural_width = line.natural_width + edges.first + edges.last + edges.hyphen_gap
        + hyphen_width
        - estimated;
    let spaces = SpaceFit::new(line_items, line_avail - natural_width, stretches);

    // When shaping with real fonts, `ShapedRun::fit` scales spaces inside a single
    // TextRun to reach its exact width. Merge justified words into line-level runs
    // whenever every glue on the line is a real, positive-width space, cutting per-word
    // TextRun memory and draw calls ~10x for both English and Kannada prose.
    let merge_justified = justify
        && measurer.shapes()
        && edges.first.abs() < 0.001
        && edges.last.abs() < 0.001
        && line_items.iter().all(|item| match *item {
            KpItem::Glue { width, source, .. } => source.is_some() && width > 0.001,
            _ => true,
        });
    let merge_spaces = !justify || merge_justified;

    // Compute starting x based on alignment.
    let rendered_width = natural_width + spaces.added;
    let start_x = match block_style.text_align {
        TextAlign::Left | TextAlign::Justify => base_x + indent,
        TextAlign::Right => base_x + indent + (line_avail - rendered_width).max(0.0),
        TextAlign::Center => base_x + indent + ((line_avail - rendered_width) * 0.5).max(0.0),
    };

    let mut cursor_x = start_x;
    let line_item_start = out_items.len();

    for (item_idx, item) in line_items.iter().enumerate() {
        match *item {
            KpItem::Box {
                width,
                slice,
                is_image,
            } => {
                let mut width = width;
                if item_idx == 0 {
                    width += edges.first;
                }
                if item_idx + 1 == line_items.len() {
                    width += edges.last;
                }
                if is_image {
                    if let Inline::Image {
                        src,
                        alt,
                        width: iw,
                        height: ih,
                        char_offset,
                        ..
                    } = &inlines[slice.inline_idx as usize]
                    {
                        let room = (width, image_room(block_style, viewport));
                        let (_, img_h) = line_image_size(*iw, *ih, base_font_size, room);
                        let y_off = (line_height - img_h).max(0.0) * 0.5;
                        out_items.push(DisplayItem::Image {
                            x: cursor_x,
                            y: y_off,
                            width,
                            height: img_h,
                            src: src.clone(),
                            alt: alt.clone(),
                            char_offset_start: *char_offset,
                            char_offset_end: *char_offset,
                        });
                    }
                    cursor_x += width;
                } else if let Inline::Text {
                    text,
                    style,
                    link,
                    byte_offset,
                    ..
                } = &inlines[slice.inline_idx as usize]
                {
                    let seg = &text[slice.byte_start as usize..slice.byte_end as usize];
                    let font_size_px = inline_fonts[slice.inline_idx as usize]
                        .as_ref()
                        .map_or(base_font_size, |(s, _)| s.size_px);
                    let seg_char_start = slice.char_offset;
                    let seg_char_end = slice.char_offset + slice.char_len as usize;
                    let seg_byte_start = *byte_offset + slice.byte_start as usize;
                    let seg_byte_end = *byte_offset + slice.byte_end as usize;

                    // Parts of one word form one run, so that it is drawn whole. A soft hyphen
                    // between them is kept in the text, where fonts draw nothing for it.
                    let mut gap = "";
                    let can_merge = if out_items.len() > line_item_start {
                        if let Some(DisplayItem::TextRun {
                            x: px,
                            width: pw,
                            style: pstyle,
                            font_size_px: psize,
                            char_offset_end: pce,
                            byte_offset_end: pbe,
                            link_href: plink,
                            ..
                        }) = out_items.last()
                        {
                            if measurer.shapes() && *pbe < seg_byte_start {
                                let from = pbe.checked_sub(*byte_offset);
                                gap = from
                                    .and_then(|from| text.get(from..slice.byte_start as usize))
                                    .filter(|gap| gap.chars().all(|ch| ch == '\u{00AD}'))
                                    .unwrap_or("");
                            }
                            (cursor_x - (*px + *pw)).abs() < 0.05
                                && *pce + gap.chars().count() == seg_char_start
                                && *pbe + gap.len() == seg_byte_start
                                && (*psize - font_size_px).abs() < 0.01
                                && pstyle == style
                                && plink == link
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    if can_merge {
                        if let Some(DisplayItem::TextRun {
                            width: pw,
                            text: ptext,
                            char_offset_end: pce,
                            byte_offset_end: pbe,
                            ..
                        }) = out_items.last_mut()
                        {
                            let from = slice.byte_start as usize - gap.len();
                            ptext.push_str(&text[from..slice.byte_end as usize]);
                            *pw += width;
                            *pce = seg_char_end;
                            *pbe = seg_byte_end;
                        }
                    } else {
                        let run_text = if merge_spaces {
                            let mut s = String::with_capacity(seg.len().max(80));
                            s.push_str(seg);
                            s
                        } else {
                            seg.to_string()
                        };
                        out_items.push(DisplayItem::TextRun {
                            x: cursor_x,
                            y: 0.0,
                            baseline: baseline_offset,
                            width,
                            height: line_height,
                            text: run_text,
                            style: style.clone(),
                            font_size_px,
                            char_offset_start: seg_char_start,
                            char_offset_end: seg_char_end,
                            byte_offset_start: seg_byte_start,
                            byte_offset_end: seg_byte_end,
                            link_href: link.clone(),
                        });
                    }
                    cursor_x += width;
                }
            }
            KpItem::Glue {
                width,
                stretch,
                shrink,
                source,
            } => {
                let actual_glue_w = spaces.width(width, stretch, shrink);

                // Merge the space character directly into the preceding contiguous TextRun
                // whenever spaces can be reconstructed by `ShapedRun::fit`, keeping display
                // lists compact and plain_text slices exact.
                if merge_spaces && out_items.len() > line_item_start {
                    if let Some(slice) = source {
                        if let Inline::Text {
                            text,
                            style,
                            link,
                            byte_offset,
                            ..
                        } = &inlines[slice.inline_idx as usize]
                        {
                            let seg = &text[slice.byte_start as usize..slice.byte_end as usize];
                            let font_size_px = inline_fonts[slice.inline_idx as usize]
                                .as_ref()
                                .map_or(base_font_size, |(s, _)| s.size_px);
                            let seg_char_start = slice.char_offset;
                            let seg_char_end = slice.char_offset + slice.char_len as usize;
                            let seg_byte_start = *byte_offset + slice.byte_start as usize;
                            let seg_byte_end = *byte_offset + slice.byte_end as usize;

                            if let Some(DisplayItem::TextRun {
                                x: px,
                                width: pw,
                                text: ptext,
                                style: pstyle,
                                font_size_px: psize,
                                char_offset_end: pce,
                                byte_offset_end: pbe,
                                link_href: plink,
                                ..
                            }) = out_items.last_mut()
                            {
                                if (cursor_x - (*px + *pw)).abs() < 0.05
                                    && *pce == seg_char_start
                                    && *pbe == seg_byte_start
                                    && (*psize - font_size_px).abs() < 0.01
                                    && pstyle == style
                                    && plink == link
                                {
                                    ptext.push_str(seg);
                                    *pw += actual_glue_w;
                                    *pce = seg_char_end;
                                    *pbe = seg_byte_end;
                                }
                            }
                        }
                    }
                }

                cursor_x += actual_glue_w;
            }
            KpItem::Penalty { .. } => {}
        }
    }

    // If the line ended at a soft hyphen, emit a visible trailing '-' with zero-length offset span.
    if let Some((inline_idx, _, char_offset)) = line.ends_with_soft_hyphen {
        let (style, font_size_px, byte_off) = match inlines.get(inline_idx as usize) {
            Some(Inline::Text {
                style, byte_offset, ..
            }) => {
                let sz = inline_fonts
                    .get(inline_idx as usize)
                    .and_then(|f| f.as_ref())
                    .map_or(base_font_size, |(s, _)| s.size_px);
                (style.clone(), sz, *byte_offset)
            }
            _ => (
                ComputedInlineStyle::from_block(block_style),
                base_font_size,
                0,
            ),
        };
        out_items.push(DisplayItem::TextRun {
            x: cursor_x + edges.hyphen_gap,
            y: 0.0,
            baseline: baseline_offset,
            width: hyphen_width,
            height: line_height,
            text: "-".to_string(),
            style,
            font_size_px,
            char_offset_start: char_offset,
            char_offset_end: char_offset,
            byte_offset_start: byte_off,
            byte_offset_end: byte_off,
            link_href: None,
        });
    }

    TypesetLine {
        height: line_height,
        item_count: out_items.len() - line_item_start,
    }
}

// ---------------------------------------------------------------------------
// Stage 2: Paginate Vec<FlowItem> -> ChapterLayout
// ---------------------------------------------------------------------------

#[inline]
fn collapse_margins(a: f32, b: f32) -> f32 {
    if a >= 0.0 && b >= 0.0 {
        a.max(b)
    } else if a <= 0.0 && b <= 0.0 {
        a.min(b)
    } else {
        a + b
    }
}

const PAGE_ITEMS_INIT_CAP: usize = 320;

/// Longest run of headings kept together with the text below them.
const MAX_KEEP_WITH_NEXT: usize = 64;

/// Most entries to reserve in advance. Longer chapters grow as they need.
const MAX_INITIAL_CAPACITY: usize = 65_536;

struct PaginatorState {
    viewport: Viewport,
    content_height: f32,
    margin_top: f32,
    pages: Vec<PageDisplayList>,
    current_items: Vec<DisplayItem>,
    cursor_y: f32,
    pending_margin_bottom: f32,
    page_has_content: bool,
    pending_break_after: bool,
    last_char_offset: usize,
    page_min_char: usize,
    page_max_char: usize,
    page_has_text_span: bool,
}

impl PaginatorState {
    fn new(viewport: Viewport) -> Self {
        Self {
            viewport,
            content_height: viewport.content_height(),
            margin_top: viewport.safe_margin_top(),
            pages: Vec::with_capacity(32),
            current_items: Vec::with_capacity(PAGE_ITEMS_INIT_CAP),
            cursor_y: 0.0,
            pending_margin_bottom: 0.0,
            page_has_content: false,
            pending_break_after: false,
            last_char_offset: 0,
            page_min_char: usize::MAX,
            page_max_char: 0,
            page_has_text_span: false,
        }
    }

    #[inline]
    fn record_item_span(&mut self, item: &DisplayItem) {
        if let DisplayItem::TextRun {
            char_offset_start,
            char_offset_end,
            ..
        } = *item
        {
            if char_offset_end > char_offset_start {
                if char_offset_start < self.page_min_char {
                    self.page_min_char = char_offset_start;
                }
                if char_offset_end > self.page_max_char {
                    self.page_max_char = char_offset_end;
                }
                self.page_has_text_span = true;
            }
        }
    }

    #[inline]
    fn push_display_item(&mut self, item: DisplayItem) {
        self.record_item_span(&item);
        self.current_items.push(item);
    }

    #[inline]
    fn emit_arena_line_items(
        &mut self,
        arena: &mut Stage1Arena,
        item_cursor: &mut usize,
        count: usize,
        line_y: f32,
    ) {
        let start = *item_cursor;
        let end = start + count;
        *item_cursor = end;
        for idx in start..end {
            let mut di = arena.take_item(idx);
            offset_display_item_y(&mut di, line_y);
            self.push_display_item(di);
        }
    }

    fn flush_page(&mut self) {
        if !self.page_has_content && self.current_items.is_empty() {
            return;
        }

        let (page_start, page_end) = if self.page_has_text_span {
            self.last_char_offset = self.page_max_char;
            (self.page_min_char, self.page_max_char)
        } else {
            (self.last_char_offset, self.last_char_offset)
        };

        let page_index = self.pages.len();
        // An exact-size copy: the spare room for a busy page would otherwise dominate
        // the memory used by finished pages.
        let mut items = Vec::with_capacity(self.current_items.len());
        items.append(&mut self.current_items);
        self.pages.push(PageDisplayList {
            page_index,
            width: sanitize_pos(self.viewport.width, 600.0),
            height: sanitize_pos(self.viewport.height, 800.0),
            items,
            char_offset_start: page_start,
            char_offset_end: page_end,
        });

        self.cursor_y = 0.0;
        self.pending_margin_bottom = 0.0;
        self.page_has_content = false;
        self.page_min_char = usize::MAX;
        self.page_max_char = 0;
        self.page_has_text_span = false;
    }

    fn top_margin_for(&self, item_margin_top: f32) -> f32 {
        if self.page_has_content {
            collapse_margins(self.pending_margin_bottom, item_margin_top)
        } else {
            0.0
        }
    }

    fn paginate_slice(&mut self, items: Vec<FlowItem>, arena: &mut Stage1Arena) {
        let mut iter = items.into_iter();
        while let Some(item) = iter.next() {
            // Explicit page break before this item.
            if (self.pending_break_after || item.break_before == BreakBehavior::Always)
                && self.page_has_content
            {
                self.flush_page();
            }
            self.pending_break_after = false;

            if matches!(item.content, FlowContent::PageBreak) {
                if self.page_has_content {
                    self.flush_page();
                } else {
                    self.pending_break_after = item.break_after == BreakBehavior::Always;
                }
                continue;
            }

            // Heading keep-with-next (including chained headings like h1 + h2 + p).
            if item.keep_with_next && self.page_has_content {
                let limit = self.content_height;
                let needed = keep_with_next_height(&item, iter.as_slice(), limit, arena);
                let end = self.cursor_y + self.top_margin_for(item.margin_top) + needed;
                // A chain taller than a page has to be split somewhere anyway.
                if needed <= limit && end > limit {
                    self.flush_page();
                }
            }

            let break_after_always = item.break_after == BreakBehavior::Always;
            self.place_item(item, arena);

            if break_after_always {
                self.pending_break_after = true;
            }
        }
    }

    fn place_item(&mut self, item: FlowItem, arena: &mut Stage1Arena) {
        let top_m = self.top_margin_for(item.margin_top);

        // Handle break-inside: avoid items (lazy total_height computation).
        if item.break_inside_avoid {
            let total_h = item.total_height(arena);
            if self.cursor_y + top_m + total_h <= self.content_height {
                self.emit_whole_item(item, top_m, arena);
                return;
            }
            if self.page_has_content && total_h <= self.content_height {
                self.flush_page();
                self.emit_whole_item(item, 0.0, arena);
                return;
            }
            // Item is taller than content_height or already on an empty page.
            match item.content {
                FlowContent::Group { children, .. } => {
                    self.paginate_slice(children, arena);
                    return;
                }
                FlowContent::Lines { .. } => {
                    // Fall through to multi-line splitting below.
                }
                _ => {
                    // Truly indivisible (Image, Rule, single oversized TableRow).
                    if self.page_has_content {
                        self.flush_page();
                    }
                    self.emit_whole_item(item, 0.0, arena);
                    return;
                }
            }
        }

        match item.content {
            FlowContent::Group { children, .. } => {
                self.paginate_slice(children, arena);
            }
            FlowContent::Lines {
                line_start,
                line_len,
                item_start,
                decoration,
                list_marker,
            } => {
                self.place_lines(
                    line_start,
                    line_len,
                    item_start,
                    decoration,
                    list_marker,
                    item.margin_top,
                    item.margin_bottom,
                    item.orphans,
                    item.widows,
                    item.char_offset_start,
                    item.char_offset_end,
                    arena,
                );
            }
            FlowContent::Rule { .. }
            | FlowContent::Image { .. }
            | FlowContent::TableRow { .. } => {
                let total_h = item.total_height(arena);
                if self.page_has_content && self.cursor_y + top_m + total_h > self.content_height {
                    self.flush_page();
                    self.emit_whole_item(item, 0.0, arena);
                } else {
                    self.emit_whole_item(item, top_m, arena);
                }
            }
            FlowContent::PageBreak => {}
        }
    }

    fn emit_whole_item(&mut self, item: FlowItem, top_m: f32, arena: &mut Stage1Arena) {
        self.cursor_y += top_m;
        let abs_y = self.margin_top + self.cursor_y;
        let mb = item.margin_bottom;
        let mut end_abs_y = abs_y;
        let prev_len = self.current_items.len();
        emit_flow_item_unpaginated(item, abs_y, arena, &mut self.current_items, &mut end_abs_y);
        for idx in prev_len..self.current_items.len() {
            if let DisplayItem::TextRun {
                char_offset_start,
                char_offset_end,
                ..
            } = self.current_items[idx]
            {
                if char_offset_end > char_offset_start {
                    if char_offset_start < self.page_min_char {
                        self.page_min_char = char_offset_start;
                    }
                    if char_offset_end > self.page_max_char {
                        self.page_max_char = char_offset_end;
                    }
                    self.page_has_text_span = true;
                }
            }
        }
        self.cursor_y = end_abs_y - self.margin_top;
        self.pending_margin_bottom = mb;
        self.page_has_content = true;
    }

    #[allow(clippy::too_many_arguments)]
    fn place_lines(
        &mut self,
        line_start: u32,
        line_len: u32,
        item_start: u32,
        decoration: Option<BoxDecoration>,
        mut list_marker: Option<Box<DisplayItem>>,
        margin_top: f32,
        margin_bottom: f32,
        orphans: usize,
        widows: usize,
        char_offset_start: usize,
        char_offset_end: usize,
        arena: &mut Stage1Arena,
    ) {
        let total_lines = line_len as usize;
        if total_lines == 0 {
            return;
        }
        let base_line = line_start as usize;
        let pad_top = decoration.map(|d| d.pad_top).unwrap_or(0.0);
        let pad_bottom = decoration.map(|d| d.pad_bottom).unwrap_or(0.0);

        let mut line_cursor = 0_usize;
        let mut item_cursor = item_start as usize;
        let mut is_first_slice = true;

        while line_cursor < total_lines {
            let rem_start = base_line + line_cursor;
            let rem_end = base_line + total_lines;
            let remaining = total_lines - line_cursor;
            let top_m = if is_first_slice {
                self.top_margin_for(margin_top)
            } else {
                0.0
            };
            let slice_pad_top = if is_first_slice { pad_top } else { 0.0 };
            let avail_h = self.content_height - (self.cursor_y + top_m + slice_pad_top);

            // Count max lines fitting in avail_h.
            let mut k_fit = 0_usize;
            let mut acc_h = 0.0_f32;
            for l in &arena.lines[rem_start..rem_end] {
                if acc_h + l.height <= avail_h + 1e-3 {
                    acc_h += l.height;
                    k_fit += 1;
                } else {
                    break;
                }
            }

            // Check if all remaining lines (plus bottom padding) fit.
            if k_fit == remaining && acc_h + pad_bottom <= avail_h + 1e-3 {
                self.cursor_y += top_m;
                let abs_start_y = self.margin_top + self.cursor_y;
                if let Some(dec) = decoration {
                    emit_decoration(
                        dec,
                        abs_start_y,
                        slice_pad_top + acc_h + pad_bottom,
                        char_offset_start,
                        char_offset_end,
                        &mut self.current_items,
                    );
                }
                let mut y = abs_start_y + slice_pad_top;
                for li in rem_start..rem_end {
                    if let Some(mut m) = list_marker.take() {
                        offset_display_item_y(&mut m, y);
                        self.push_display_item(*m);
                    }
                    let l = arena.lines[li];
                    self.emit_arena_line_items(arena, &mut item_cursor, l.item_count, y);
                    y += l.height;
                }
                self.cursor_y = (y + pad_bottom) - self.margin_top;
                self.pending_margin_bottom = margin_bottom;
                self.page_has_content = true;
                break;
            }

            // None fit on current page.
            if k_fit == 0 {
                if self.page_has_content {
                    self.flush_page();
                    continue;
                }
                // Progress guarantee on empty page: emit 1 line unconditionally.
                let l = arena.lines[rem_start];
                line_cursor += 1;
                let lh = l.height;
                let abs_start_y = self.margin_top + self.cursor_y;
                if let Some(dec) = decoration {
                    emit_decoration(
                        dec,
                        abs_start_y,
                        slice_pad_top + lh,
                        char_offset_start,
                        char_offset_end,
                        &mut self.current_items,
                    );
                }
                let y = abs_start_y + slice_pad_top;
                if let Some(mut m) = list_marker.take() {
                    offset_display_item_y(&mut m, y);
                    self.push_display_item(*m);
                }
                self.emit_arena_line_items(arena, &mut item_cursor, l.item_count, y);
                self.cursor_y = (y + lh) - self.margin_top;
                self.page_has_content = true;
                is_first_slice = false;
                if line_cursor < total_lines {
                    self.flush_page();
                } else {
                    self.pending_margin_bottom = margin_bottom;
                }
                continue;
            }

            // Partial fit: apply orphan and widow control.
            let mut take = k_fit.min(remaining);

            // If k_fit == remaining (only pad_bottom overflowed), leave 1 line or flush.
            if take == remaining {
                take = remaining.saturating_sub(1).max(1);
            }

            // Orphan rule on first slice of paragraph.
            if is_first_slice && orphans > 0 && (remaining <= orphans || take < orphans) {
                let min_orphan_h: f32 = arena.lines[rem_start..rem_start + orphans.min(remaining)]
                    .iter()
                    .map(|l| l.height)
                    .sum();
                if self.page_has_content && slice_pad_top + min_orphan_h <= self.content_height {
                    self.flush_page();
                    continue;
                }
            }

            // Widow rule: avoid leaving fewer than `widows` lines for the next page.
            if widows > 0 && remaining > widows && remaining - take < widows {
                let adjusted = remaining - widows;
                let min_here = if is_first_slice { orphans.max(1) } else { 1 };
                if adjusted >= min_here {
                    take = adjusted;
                } else if is_first_slice && self.page_has_content {
                    let whole_h: f32 = arena.lines[rem_start..rem_end]
                        .iter()
                        .map(|l| l.height)
                        .sum();
                    let min_orphan_h: f32 =
                        arena.lines[rem_start..rem_start + orphans.min(remaining)]
                            .iter()
                            .map(|l| l.height)
                            .sum();
                    if slice_pad_top + whole_h + pad_bottom <= self.content_height
                        || min_orphan_h <= self.content_height
                    {
                        self.flush_page();
                        continue;
                    }
                }
            }

            take = take.max(1);
            let slice_h: f32 = arena.lines[rem_start..rem_start + take]
                .iter()
                .map(|l| l.height)
                .sum();
            self.cursor_y += top_m;
            let abs_start_y = self.margin_top + self.cursor_y;
            if let Some(dec) = decoration {
                emit_decoration(
                    dec,
                    abs_start_y,
                    slice_pad_top + slice_h,
                    char_offset_start,
                    char_offset_end,
                    &mut self.current_items,
                );
            }
            let mut y = abs_start_y + slice_pad_top;
            for li in rem_start..rem_start + take {
                if let Some(mut m) = list_marker.take() {
                    offset_display_item_y(&mut m, y);
                    self.push_display_item(*m);
                }
                let l = arena.lines[li];
                self.emit_arena_line_items(arena, &mut item_cursor, l.item_count, y);
                y += l.height;
            }
            line_cursor += take;
            self.cursor_y = y - self.margin_top;
            self.page_has_content = true;
            is_first_slice = false;

            if line_cursor < total_lines {
                self.flush_page();
            } else {
                self.pending_margin_bottom = margin_bottom;
            }
        }
    }
}

/// Height of an item and those it must stay with, without the margin above. Stops
/// counting once that exceeds `limit`.
fn keep_with_next_height(
    first: &FlowItem,
    rest: &[FlowItem],
    limit: f32,
    arena: &Stage1Arena,
) -> f32 {
    let mut needed = first.total_height(arena);
    let mut prev_mb = first.margin_bottom;

    for next in rest.iter().take(MAX_KEEP_WITH_NEXT) {
        if needed > limit {
            break;
        }
        if next.break_before == BreakBehavior::Always || matches!(next.content, FlowContent::PageBreak)
        {
            break;
        }
        needed += collapse_margins(prev_mb, next.margin_top);
        if next.keep_with_next {
            needed += next.total_height(arena);
            prev_mb = next.margin_bottom;
        } else {
            needed += next.min_initial_height(arena);
            break;
        }
    }
    needed
}

fn emit_decoration(
    dec: BoxDecoration,
    y: f32,
    height: f32,
    char_start: usize,
    char_end: usize,
    out: &mut Vec<DisplayItem>,
) {
    if let Some(color) = dec.bg_color {
        out.push(DisplayItem::Rect {
            x: dec.bg_x,
            y,
            width: dec.bg_width,
            height: height.max(0.0),
            color,
            char_offset_start: char_start,
            char_offset_end: char_end,
        });
    }
    if let Some((accent_x, accent_color)) = dec.left_accent {
        out.push(DisplayItem::Rule {
            x: accent_x,
            y,
            width: 2.0,
            height: height.max(0.0),
            color: Some(accent_color),
            char_offset_start: char_start,
            char_offset_end: char_end,
        });
    }
}

fn emit_arena_items(
    arena: &mut Stage1Arena,
    item_cursor: &mut usize,
    count: usize,
    line_y: f32,
    out: &mut Vec<DisplayItem>,
) {
    let start = *item_cursor;
    let end = start + count;
    *item_cursor = end;
    for idx in start..end {
        let mut item = arena.take_item(idx);
        offset_display_item_y(&mut item, line_y);
        out.push(item);
    }
}

fn offset_display_item_y(item: &mut DisplayItem, dy: f32) {
    match item {
        DisplayItem::TextRun { y, baseline, .. } => {
            *y += dy;
            *baseline += dy;
        }
        DisplayItem::Rule { y, .. }
        | DisplayItem::Image { y, .. }
        | DisplayItem::Rect { y, .. } => {
            *y += dy;
        }
    }
}

fn paginate_flow(
    spine_index: usize,
    flow: Vec<FlowItem>,
    arena: &mut Stage1Arena,
    viewport: &Viewport,
) -> ChapterLayout {
    let mut state = PaginatorState::new(*viewport);
    state.paginate_slice(flow, arena);
    state.flush_page();

    ChapterLayout {
        spine_index,
        pages: state.pages,
    }
}
