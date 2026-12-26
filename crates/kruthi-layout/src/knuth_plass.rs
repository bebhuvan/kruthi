//! True Knuth-Plass optimal paragraph line breaking with 3-tier fallback.
//!
//! Uses a flat, zero-per-word-allocation [`KpItem`] stream referencing slices of
//! `Block::inlines`, O(1) prefix-sum line measurements, TeX fitness classes and
//! demerits, and a reusable [`KpScratch`] arena across all paragraphs in a chapter.

use kruthi_epub::{ComputedBlockStyle, Inline, TextAlign, WhiteSpace};

use crate::akshara::aksharas;
use crate::paginate::line_image_size;
use crate::metrics::{is_wide_char, FontMetrics, FontSpec, TextMeasurer, MAX_FONT_SIZE_PX};
use crate::shaped_tokens::{drop_last_break, ShapedTokenizer};

/// Infinite penalty constant (TeX `\infty = 10000`).
pub const INF_PENALTY: f32 = 10_000.0;

/// Infinite stretch constant for finishing glue before forced breaks and paragraph end.
pub const INF_STRETCH: f32 = 1_000_000.0;

/// Average number of possible line starts to consider for each place to break. Ordinary
/// text needs far fewer. Beyond this, lines are filled one after the other.
const MAX_STEPS_PER_ITEM: usize = 256;

/// Tuning parameters for the Knuth-Plass optimal line breaker (TeX defaults).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KnuthPlassConfig {
    /// Maximum adjustment ratio `r` accepted on Pass 1 (default `2.0`).
    pub tolerance: f32,
    /// Extra stretch added to every line on Pass 2 if Pass 1 finds no feasible path.
    pub emergency_stretch: f32,
    /// Base line penalty `l` in `(l + b)^2` (TeX default `10.0`).
    pub line_penalty: f32,
    /// Extra demerits for two consecutive flagged (hyphenated) breaks (TeX default `3000.0`).
    pub flagged_demerits: f32,
    /// Extra demerits when adjacent lines differ by > 1 fitness class (TeX default `3000.0`).
    pub fitness_demerits: f32,
    /// Penalty for breaking at a soft hyphen `\u{00AD}` (default `50.0`).
    pub soft_hyphen_penalty: f32,
    /// Penalty for breaking after an explicit hyphen `-`, en-dash `–`, or em-dash `—` (default `50.0`).
    pub explicit_hyphen_penalty: f32,
    /// Divide long Kannada words between syllables (default `true`). Needs a measurer with
    /// real fonts. A divided word counts as broken at a soft hyphen.
    pub hyphenate: bool,
    /// Most room for a picture in a line (default: no limit).
    pub max_image_height: f32,
}

impl Default for KnuthPlassConfig {
    fn default() -> Self {
        Self {
            tolerance: 2.0,
            emergency_stretch: 0.0,
            line_penalty: 10.0,
            flagged_demerits: 3000.0,
            fitness_demerits: 3000.0,
            soft_hyphen_penalty: 50.0,
            explicit_hyphen_penalty: 50.0,
            hyphenate: true,
            max_image_height: f32::INFINITY,
        }
    }
}

/// Zero-allocation reference to a UTF-8 slice inside a `Block`'s `inlines` slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSliceRef {
    /// Index into `Block::inlines`.
    pub inline_idx: u32,
    /// Starting UTF-8 byte offset inside `Inline::Text::text`.
    pub byte_start: u32,
    /// Ending UTF-8 byte offset inside `Inline::Text::text`.
    pub byte_end: u32,
    /// Exact starting Unicode scalar (`char`) offset in `ChapterDocument::plain_text`.
    pub char_offset: usize,
    /// Number of Unicode scalars in this slice.
    pub char_len: u32,
}

/// Semantic kind of a Knuth-Plass [`KpItem::Penalty`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PenaltyKind {
    /// Soft hyphen `\u{00AD}`: invisible unless broken, in which case render a `'-'`.
    SoftHyphen,
    /// Break opportunity after an explicit `'-'`, `'–'`, or `'—'` already in the preceding Box.
    ExplicitHyphen,
    /// Zero-width break opportunity (e.g. CJK ideographs or emergency char-split).
    ZeroWidth,
    /// Hard line break (`<br>` or `'\n'` in `Pre`/`PreWrap`).
    ForcedBreak,
    /// End-of-paragraph sentinel.
    EndOfParagraph,
}

/// A single item in the Knuth-Plass Box / Glue / Penalty stream.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum KpItem {
    Box {
        width: f32,
        slice: TextSliceRef,
        /// `true` if `slice.inline_idx` points to an `Inline::Image`.
        is_image: bool,
    },
    Glue {
        width: f32,
        stretch: f32,
        shrink: f32,
        /// Source span when this glue came from an actual space character in `Inline::Text`.
        source: Option<TextSliceRef>,
    },
    Penalty {
        width: f32,
        penalty: f32,
        flagged: bool,
        kind: PenaltyKind,
        /// Char offset of the break character (e.g. `\n` or `\u{00AD}`).
        char_offset: usize,
        /// Inline index used for styling a synthesized soft hyphen.
        inline_idx: u32,
    },
}

/// A single broken line produced by Knuth-Plass or greedy fallback.
#[derive(Debug, Clone, PartialEq)]
pub struct BrokenLine {
    /// Range `[start_item..end_item]` into the `KpItem` slice (visible content only).
    pub start_item: usize,
    pub end_item: usize,
    /// Glue adjustment ratio `r` for this line (`0.0` for forced/last lines).
    pub adjustment_ratio: f32,
    /// Natural width of visible items on this line (plus trailing soft-hyphen width if broken there).
    pub natural_width: f32,
    /// Target available width for this line (accounts for `first_line_indent` on line 0).
    pub target_width: f32,
    /// If broken at a `SoftHyphen`, `(inline_idx, hyphen_width, char_offset)` to render a trailing `'-'`.
    pub ends_with_soft_hyphen: Option<(u32, f32, usize)>,
    /// `true` if this line ended at a forced break (`<br>`, `\n`) or paragraph end.
    pub is_forced_or_last: bool,
}

/// Hot active-list entry stored inline in `KpScratch::active` (32 bytes).
#[derive(Debug, Clone, Copy)]
struct ActiveEntry {
    after_w: f32,
    after_y: f32,
    after_z: f32,
    total_demerits: f32,
    after_idx: u32,
    node_idx: u32,
    line: u32,
    /// Bits `0..2`: TeX fitness class (`0..=3`); bit `2`: `flagged` boolean.
    fitness_flagged: u8,
}

impl ActiveEntry {
    #[inline]
    fn new(
        after: [f32; 3],
        total_demerits: f32,
        after_idx: u32,
        node_idx: u32,
        line: u32,
        fitness: u8,
        flagged: bool,
    ) -> Self {
        Self {
            after_w: after[0],
            after_y: after[1],
            after_z: after[2],
            total_demerits,
            after_idx,
            node_idx,
            line,
            fitness_flagged: (fitness & 0x03) | ((flagged as u8) << 2),
        }
    }

    #[inline]
    fn fitness(self) -> u8 {
        self.fitness_flagged & 0x03
    }

    #[inline]
    fn flagged(self) -> bool {
        (self.fitness_flagged & 0x04) != 0
    }
}

/// Cold backtracking node stored in `KpScratch::nodes` (16 bytes).
#[derive(Debug, Clone, Copy)]
struct BacktrackNode {
    break_idx: u32,
    after_idx: u32,
    prev_node: u32,
    adjustment_ratio: f32,
}

/// Reusable scratch buffers for zero-allocation-per-paragraph Knuth-Plass DP.
#[derive(Debug, Default)]
pub struct KpScratch {
    pub items: Vec<KpItem>,
    prefix: Vec<[f32; 3]>,
    nodes: Vec<BacktrackNode>,
    active: Vec<ActiveEntry>,
    chain: Vec<u32>,
    pub(crate) lines: Vec<BrokenLine>,
    pub(crate) inline_fonts: Vec<Option<(FontSpec, FontMetrics)>>,
}

impl KpScratch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.prefix.clear();
        self.nodes.clear();
        self.active.clear();
        self.chain.clear();
        self.lines.clear();
        self.inline_fonts.clear();
    }
}

#[inline]
fn sanitize_width(available_width: f32) -> f32 {
    if available_width.is_finite() {
        available_width.max(1.0)
    } else {
        600.0
    }
}

#[inline]
fn sanitize_font_size(base_font_size: f32) -> f32 {
    if base_font_size.is_finite() {
        base_font_size.clamp(1.0, MAX_FONT_SIZE_PX)
    } else {
        16.0
    }
}

#[inline]
fn sanitize_indent(first_line_indent: f32) -> f32 {
    if first_line_indent.is_finite() {
        first_line_indent
    } else {
        0.0
    }
}

/// Tokenize a block's `inlines` into `out_items` for Knuth-Plass line breaking.
#[allow(clippy::too_many_arguments)]
pub fn tokenize_inlines(
    inlines: &[Inline],
    block_style: &ComputedBlockStyle,
    available_width: f32,
    base_font_size: f32,
    measurer: &dyn TextMeasurer,
    config: &KnuthPlassConfig,
    out_items: &mut Vec<KpItem>,
) {
    tokenize_inlines_inner(
        inlines,
        None,
        block_style,
        available_width,
        base_font_size,
        measurer,
        config,
        out_items,
    );
}

/// Internal variant that reuses precomputed per-inline `(FontSpec, FontMetrics)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tokenize_inlines_with_fonts(
    inlines: &[Inline],
    inline_fonts: &[Option<(FontSpec, FontMetrics)>],
    block_style: &ComputedBlockStyle,
    available_width: f32,
    base_font_size: f32,
    measurer: &dyn TextMeasurer,
    config: &KnuthPlassConfig,
    out_items: &mut Vec<KpItem>,
) {
    tokenize_inlines_inner(
        inlines,
        Some(inline_fonts),
        block_style,
        available_width,
        base_font_size,
        measurer,
        config,
        out_items,
    );
}

#[allow(clippy::too_many_arguments)]
fn tokenize_inlines_inner(
    inlines: &[Inline],
    inline_fonts: Option<&[Option<(FontSpec, FontMetrics)>]>,
    block_style: &ComputedBlockStyle,
    available_width: f32,
    base_font_size: f32,
    measurer: &dyn TextMeasurer,
    config: &KnuthPlassConfig,
    out_items: &mut Vec<KpItem>,
) {
    out_items.clear();
    if inlines.is_empty() {
        return;
    }

    let max_box_width = sanitize_width(available_width);
    let safe_base_font_size = sanitize_font_size(base_font_size);
    let ragged = block_style.text_align != TextAlign::Justify;
    let white_space = block_style.white_space;

    // Tracks cumulative width of adjacent unbroken Boxes so consecutive inline spans
    // (like `foo<span>bar</span>`) stay glued unless their combined width exceeds max_box_width.
    let mut unbroken_width = 0.0_f32;
    let mut has_any_content = false;

    for (idx, inline) in inlines.iter().enumerate() {
        let inline_idx = idx as u32;
        match inline {
            Inline::LineBreak { char_offset, .. } => {
                out_items.push(KpItem::Glue {
                    width: 0.0,
                    stretch: INF_STRETCH,
                    shrink: 0.0,
                    source: None,
                });
                out_items.push(KpItem::Penalty {
                    width: 0.0,
                    penalty: -INF_PENALTY,
                    flagged: false,
                    kind: PenaltyKind::ForcedBreak,
                    char_offset: *char_offset,
                    inline_idx,
                });
                unbroken_width = 0.0;
                has_any_content = true;
            }
            Inline::Image {
                width,
                height,
                char_offset,
                ..
            } => {
                let room = (max_box_width, config.max_image_height);
                let (img_w, _) = line_image_size(*width, *height, safe_base_font_size, room);
                if unbroken_width > 0.0 && unbroken_width + img_w > max_box_width {
                    out_items.push(KpItem::Penalty {
                        width: 0.0,
                        penalty: 50.0,
                        flagged: false,
                        kind: PenaltyKind::ZeroWidth,
                        char_offset: *char_offset,
                        inline_idx,
                    });
                    unbroken_width = 0.0;
                }
                out_items.push(KpItem::Box {
                    width: img_w,
                    slice: TextSliceRef {
                        inline_idx,
                        byte_start: 0,
                        byte_end: 0,
                        char_offset: *char_offset,
                        char_len: 0,
                    },
                    is_image: true,
                });
                unbroken_width += img_w;
                has_any_content = true;
            }
            Inline::Text {
                text,
                style,
                char_offset,
                ..
            } => {
                if text.is_empty() {
                    continue;
                }
                let owned_font;
                let (font, fm) = if let Some(Some((spec, metrics))) =
                    inline_fonts.and_then(|fonts| fonts.get(idx))
                {
                    (spec, *metrics)
                } else {
                    owned_font = FontSpec::from_inline(style, safe_base_font_size);
                    let m = measurer.font_metrics(&owned_font);
                    (&owned_font, m)
                };
                let space_w = fm.space_width;
                let space_stretch = if ragged {
                    space_w * 1.5
                } else {
                    space_w * 0.5
                };
                // Ragged lines are drawn with ordinary spaces, so they must fit without shrinking.
                let space_shrink = if ragged { 0.0 } else { space_w / 3.0 };

                if measurer.shapes() {
                    ShapedTokenizer {
                        text,
                        inline_idx,
                        font,
                        font_metrics: fm,
                        space_stretch,
                        space_shrink,
                        white_space,
                        max_box_width,
                        measurer,
                        config,
                        out: &mut *out_items,
                        unbroken_width: &mut unbroken_width,
                        space_after: None,
                    }
                    .run(*char_offset);
                    has_any_content = true;
                    continue;
                }

                match white_space {
                    WhiteSpace::Pre => {
                        tokenize_pre_text(
                            text,
                            inline_idx,
                            *char_offset,
                            font,
                            max_box_width,
                            measurer,
                            out_items,
                            &mut unbroken_width,
                        );
                        has_any_content = true;
                    }
                    WhiteSpace::NoWrap => {
                        push_box_or_split(
                            text,
                            0,
                            text.len(),
                            *char_offset,
                            text.chars().count(),
                            inline_idx,
                            font,
                            max_box_width,
                            measurer,
                            out_items,
                            &mut unbroken_width,
                        );
                        has_any_content = true;
                    }
                    WhiteSpace::Normal | WhiteSpace::PreWrap => {
                        let preserve_spaces = white_space == WhiteSpace::PreWrap;
                        tokenize_normal_text(
                            text,
                            inline_idx,
                            *char_offset,
                            font,
                            fm.hyphen_width,
                            space_w,
                            space_stretch,
                            space_shrink,
                            preserve_spaces,
                            max_box_width,
                            measurer,
                            config,
                            out_items,
                            &mut unbroken_width,
                        );
                        has_any_content = true;
                    }
                }
            }
        }
    }

    if !has_any_content {
        out_items.clear();
        return;
    }

    // Remove trailing discardable space glue before end-of-paragraph sentinel.
    while matches!(
        out_items.last(),
        Some(KpItem::Glue { stretch, .. }) if *stretch < INF_STRETCH * 0.5
    ) {
        out_items.pop();
    }
    if measurer.shapes() {
        drop_last_break(out_items);
    }

    // Classic Knuth-Plass end-of-paragraph finishing sequence.
    let end_char = match out_items.last() {
        Some(KpItem::Box { slice, .. }) => slice.char_offset + slice.char_len as usize,
        Some(KpItem::Penalty { char_offset, .. }) => *char_offset,
        _ => 0,
    };
    out_items.push(KpItem::Glue {
        width: 0.0,
        stretch: INF_STRETCH,
        shrink: 0.0,
        source: None,
    });
    out_items.push(KpItem::Penalty {
        width: 0.0,
        penalty: -INF_PENALTY,
        flagged: false,
        kind: PenaltyKind::EndOfParagraph,
        char_offset: end_char,
        inline_idx: 0,
    });
}

#[allow(clippy::too_many_arguments)]
fn tokenize_pre_text(
    text: &str,
    inline_idx: u32,
    base_char_offset: usize,
    font: &FontSpec,
    max_box_width: f32,
    measurer: &dyn TextMeasurer,
    out_items: &mut Vec<KpItem>,
    unbroken_width: &mut f32,
) {
    let mut seg_byte_start = 0_usize;
    let mut seg_char_start = base_char_offset;
    let mut seg_char_len = 0_usize;
    let mut cur_char = base_char_offset;

    for (byte_idx, ch) in text.char_indices() {
        if ch == '\n' {
            if byte_idx > seg_byte_start {
                push_box_or_split(
                    text,
                    seg_byte_start,
                    byte_idx,
                    seg_char_start,
                    seg_char_len,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
            }
            out_items.push(KpItem::Glue {
                width: 0.0,
                stretch: INF_STRETCH,
                shrink: 0.0,
                source: None,
            });
            out_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: -INF_PENALTY,
                flagged: false,
                kind: PenaltyKind::ForcedBreak,
                char_offset: cur_char,
                inline_idx,
            });
            *unbroken_width = 0.0;
            seg_byte_start = byte_idx + 1;
            cur_char += 1;
            seg_char_start = cur_char;
            seg_char_len = 0;
        } else {
            cur_char += 1;
            seg_char_len += 1;
        }
    }

    if seg_byte_start < text.len() {
        push_box_or_split(
            text,
            seg_byte_start,
            text.len(),
            seg_char_start,
            seg_char_len,
            inline_idx,
            font,
            max_box_width,
            measurer,
            out_items,
            unbroken_width,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn tokenize_normal_text(
    text: &str,
    inline_idx: u32,
    base_char_offset: usize,
    font: &FontSpec,
    hyphen_width: f32,
    space_w: f32,
    space_stretch: f32,
    space_shrink: f32,
    preserve_spaces: bool,
    max_box_width: f32,
    measurer: &dyn TextMeasurer,
    config: &KnuthPlassConfig,
    out_items: &mut Vec<KpItem>,
    unbroken_width: &mut f32,
) {
    // Fast ASCII path (avoids UTF-8 decoding for 99%+ of prose).
    if text.is_ascii() {
        let bytes = text.as_bytes();
        let len = bytes.len();
        let mut word_start = 0_usize;

        if let Some((table, scale)) = measurer.ascii_width_table(font) {
            let mut word_em = 0.0_f32;
            let tab_w = table[b'\t' as usize] * scale;

            for i in 0..len {
                let b = bytes[i];
                if b == b' ' || b == b'\t' {
                    if i > word_start {
                        push_measured_box_or_split(
                            text,
                            word_start,
                            i,
                            base_char_offset + word_start,
                            i - word_start,
                            word_em * scale,
                            inline_idx,
                            font,
                            max_box_width,
                            measurer,
                            out_items,
                            unbroken_width,
                        );
                        word_em = 0.0;
                    }
                    let slice = TextSliceRef {
                        inline_idx,
                        byte_start: i as u32,
                        byte_end: (i + 1) as u32,
                        char_offset: base_char_offset + i,
                        char_len: 1,
                    };
                    let w = if b == b'\t' { tab_w } else { space_w };
                    if preserve_spaces && !matches!(out_items.last(), Some(KpItem::Box { .. })) {
                        out_items.push(KpItem::Box {
                            width: w,
                            slice,
                            is_image: false,
                        });
                        *unbroken_width += w;
                    } else {
                        out_items.push(KpItem::Glue {
                            width: w,
                            stretch: space_stretch,
                            shrink: space_shrink,
                            source: Some(slice),
                        });
                        *unbroken_width = 0.0;
                    }
                    word_start = i + 1;
                } else if b == b'\n' {
                    if i > word_start {
                        push_measured_box_or_split(
                            text,
                            word_start,
                            i,
                            base_char_offset + word_start,
                            i - word_start,
                            word_em * scale,
                            inline_idx,
                            font,
                            max_box_width,
                            measurer,
                            out_items,
                            unbroken_width,
                        );
                        word_em = 0.0;
                    }
                    out_items.push(KpItem::Glue {
                        width: 0.0,
                        stretch: INF_STRETCH,
                        shrink: 0.0,
                        source: None,
                    });
                    out_items.push(KpItem::Penalty {
                        width: 0.0,
                        penalty: -INF_PENALTY,
                        flagged: false,
                        kind: PenaltyKind::ForcedBreak,
                        char_offset: base_char_offset + i,
                        inline_idx,
                    });
                    *unbroken_width = 0.0;
                    word_start = i + 1;
                } else if b == b'-' {
                    word_em += table[b'-' as usize];
                    let end = i + 1;
                    push_measured_box_or_split(
                        text,
                        word_start,
                        end,
                        base_char_offset + word_start,
                        end - word_start,
                        word_em * scale,
                        inline_idx,
                        font,
                        max_box_width,
                        measurer,
                        out_items,
                        unbroken_width,
                    );
                    word_em = 0.0;
                    word_start = end;
                    if end < len && !bytes[end].is_ascii_whitespace() {
                        out_items.push(KpItem::Penalty {
                            width: 0.0,
                            penalty: config.explicit_hyphen_penalty,
                            flagged: true,
                            kind: PenaltyKind::ExplicitHyphen,
                            char_offset: base_char_offset + end,
                            inline_idx,
                        });
                        *unbroken_width = 0.0;
                    }
                } else {
                    word_em += table[b as usize];
                }
            }
            if word_start < len {
                push_measured_box_or_split(
                    text,
                    word_start,
                    len,
                    base_char_offset + word_start,
                    len - word_start,
                    word_em * scale,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
            }
            return;
        }

        for i in 0..len {
            let b = bytes[i];
            if b == b' ' || b == b'\t' {
                if i > word_start {
                    push_box_or_split(
                        text,
                        word_start,
                        i,
                        base_char_offset + word_start,
                        i - word_start,
                        inline_idx,
                        font,
                        max_box_width,
                        measurer,
                        out_items,
                        unbroken_width,
                    );
                }
                let slice = TextSliceRef {
                    inline_idx,
                    byte_start: i as u32,
                    byte_end: (i + 1) as u32,
                    char_offset: base_char_offset + i,
                    char_len: 1,
                };
                let w = if b == b'\t' {
                    measurer.measure_char('\t', font)
                } else {
                    space_w
                };
                if preserve_spaces && !matches!(out_items.last(), Some(KpItem::Box { .. })) {
                    out_items.push(KpItem::Box {
                        width: w,
                        slice,
                        is_image: false,
                    });
                    *unbroken_width += w;
                } else {
                    out_items.push(KpItem::Glue {
                        width: w,
                        stretch: space_stretch,
                        shrink: space_shrink,
                        source: Some(slice),
                    });
                    *unbroken_width = 0.0;
                }
                word_start = i + 1;
            } else if b == b'\n' {
                if i > word_start {
                    push_box_or_split(
                        text,
                        word_start,
                        i,
                        base_char_offset + word_start,
                        i - word_start,
                        inline_idx,
                        font,
                        max_box_width,
                        measurer,
                        out_items,
                        unbroken_width,
                    );
                }
                out_items.push(KpItem::Glue {
                    width: 0.0,
                    stretch: INF_STRETCH,
                    shrink: 0.0,
                    source: None,
                });
                out_items.push(KpItem::Penalty {
                    width: 0.0,
                    penalty: -INF_PENALTY,
                    flagged: false,
                    kind: PenaltyKind::ForcedBreak,
                    char_offset: base_char_offset + i,
                    inline_idx,
                });
                *unbroken_width = 0.0;
                word_start = i + 1;
            } else if b == b'-' {
                let end = i + 1;
                push_box_or_split(
                    text,
                    word_start,
                    end,
                    base_char_offset + word_start,
                    end - word_start,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
                word_start = end;
                if end < len && !bytes[end].is_ascii_whitespace() {
                    out_items.push(KpItem::Penalty {
                        width: 0.0,
                        penalty: config.explicit_hyphen_penalty,
                        flagged: true,
                        kind: PenaltyKind::ExplicitHyphen,
                        char_offset: base_char_offset + end,
                        inline_idx,
                    });
                    *unbroken_width = 0.0;
                }
            }
        }
        if word_start < len {
            push_box_or_split(
                text,
                word_start,
                len,
                base_char_offset + word_start,
                len - word_start,
                inline_idx,
                font,
                max_box_width,
                measurer,
                out_items,
                unbroken_width,
            );
        }
        return;
    }

    let mut word_byte_start = 0_usize;
    let mut word_char_start = base_char_offset;
    let mut word_char_len = 0_usize;
    let mut cur_char = base_char_offset;

    let mut iter = text.char_indices().peekable();
    while let Some((byte_idx, ch)) = iter.next() {
        let ch_len = ch.len_utf8();
        if ch == ' ' || ch == '\t' {
            if word_char_len > 0 {
                push_box_or_split(
                    text,
                    word_byte_start,
                    byte_idx,
                    word_char_start,
                    word_char_len,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
                word_char_len = 0;
            }
            let slice = TextSliceRef {
                inline_idx,
                byte_start: byte_idx as u32,
                byte_end: (byte_idx + ch_len) as u32,
                char_offset: cur_char,
                char_len: 1,
            };
            let w = if ch == '\t' {
                measurer.measure_char('\t', font)
            } else {
                space_w
            };
            if preserve_spaces && !matches!(out_items.last(), Some(KpItem::Box { .. })) {
                // Preserve leading or consecutive spaces in PreWrap as non-discardable Box.
                out_items.push(KpItem::Box {
                    width: w,
                    slice,
                    is_image: false,
                });
                *unbroken_width += w;
            } else {
                out_items.push(KpItem::Glue {
                    width: w,
                    stretch: space_stretch,
                    shrink: space_shrink,
                    source: Some(slice),
                });
                *unbroken_width = 0.0;
            }
            cur_char += 1;
            word_byte_start = byte_idx + ch_len;
            word_char_start = cur_char;
        } else if ch == '\n' {
            if word_char_len > 0 {
                push_box_or_split(
                    text,
                    word_byte_start,
                    byte_idx,
                    word_char_start,
                    word_char_len,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
                word_char_len = 0;
            }
            out_items.push(KpItem::Glue {
                width: 0.0,
                stretch: INF_STRETCH,
                shrink: 0.0,
                source: None,
            });
            out_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: -INF_PENALTY,
                flagged: false,
                kind: PenaltyKind::ForcedBreak,
                char_offset: cur_char,
                inline_idx,
            });
            *unbroken_width = 0.0;
            cur_char += 1;
            word_byte_start = byte_idx + ch_len;
            word_char_start = cur_char;
        } else if ch == '\u{00AD}' {
            // Soft hyphen: flush preceding fragment (excluding \u{00AD}) and emit flagged Penalty.
            if word_char_len > 0 {
                push_box_or_split(
                    text,
                    word_byte_start,
                    byte_idx,
                    word_char_start,
                    word_char_len,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
                word_char_len = 0;
            }
            out_items.push(KpItem::Penalty {
                width: hyphen_width,
                penalty: config.soft_hyphen_penalty,
                flagged: true,
                kind: PenaltyKind::SoftHyphen,
                char_offset: cur_char,
                inline_idx,
            });
            *unbroken_width = 0.0;
            cur_char += 1;
            word_byte_start = byte_idx + ch_len;
            word_char_start = cur_char;
        } else if ch == '-' || ch == '\u{2013}' || ch == '\u{2014}' {
            // Include the dash in the current word box, flush it, and emit an explicit-hyphen break opportunity.
            word_char_len += 1;
            let end_byte = byte_idx + ch_len;
            push_box_or_split(
                text,
                word_byte_start,
                end_byte,
                word_char_start,
                word_char_len,
                inline_idx,
                font,
                max_box_width,
                measurer,
                out_items,
                unbroken_width,
            );
            word_char_len = 0;
            cur_char += 1;
            word_byte_start = end_byte;
            word_char_start = cur_char;

            if let Some(&(_, next_ch)) = iter.peek() {
                if !next_ch.is_whitespace() {
                    out_items.push(KpItem::Penalty {
                        width: 0.0,
                        penalty: config.explicit_hyphen_penalty,
                        flagged: true,
                        kind: PenaltyKind::ExplicitHyphen,
                        char_offset: cur_char,
                        inline_idx,
                    });
                    *unbroken_width = 0.0;
                }
            }
        } else if is_wide_char(ch) {
            // Flush any preceding narrow run, emit wide char as its own box with zero-width break opportunity.
            if word_char_len > 0 {
                push_box_or_split(
                    text,
                    word_byte_start,
                    byte_idx,
                    word_char_start,
                    word_char_len,
                    inline_idx,
                    font,
                    max_box_width,
                    measurer,
                    out_items,
                    unbroken_width,
                );
                out_items.push(KpItem::Penalty {
                    width: 0.0,
                    penalty: 0.0,
                    flagged: false,
                    kind: PenaltyKind::ZeroWidth,
                    char_offset: cur_char,
                    inline_idx,
                });
                *unbroken_width = 0.0;
                word_char_len = 0;
            }
            let end_byte = byte_idx + ch_len;
            let cw = measurer.measure_char(ch, font);
            out_items.push(KpItem::Box {
                width: cw,
                slice: TextSliceRef {
                    inline_idx,
                    byte_start: byte_idx as u32,
                    byte_end: end_byte as u32,
                    char_offset: cur_char,
                    char_len: 1,
                },
                is_image: false,
            });
            *unbroken_width += cw;
            cur_char += 1;
            word_byte_start = end_byte;
            word_char_start = cur_char;

            if let Some(&(_, next_ch)) = iter.peek() {
                if !next_ch.is_whitespace() {
                    out_items.push(KpItem::Penalty {
                        width: 0.0,
                        penalty: 0.0,
                        flagged: false,
                        kind: PenaltyKind::ZeroWidth,
                        char_offset: cur_char,
                        inline_idx,
                    });
                    *unbroken_width = 0.0;
                }
            }
        } else {
            word_char_len += 1;
            cur_char += 1;
        }
    }

    if word_char_len > 0 {
        push_box_or_split(
            text,
            word_byte_start,
            text.len(),
            word_char_start,
            word_char_len,
            inline_idx,
            font,
            max_box_width,
            measurer,
            out_items,
            unbroken_width,
        );
    }
}

/// Push a pre-measured text slice as a `KpItem::Box`, falling back to char-splitting
/// only when `w > max_box_width`.
#[allow(clippy::too_many_arguments)]
#[inline]
fn push_measured_box_or_split(
    full_text: &str,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_len: usize,
    w: f32,
    inline_idx: u32,
    font: &FontSpec,
    max_box_width: f32,
    measurer: &dyn TextMeasurer,
    out_items: &mut Vec<KpItem>,
    unbroken_width: &mut f32,
) {
    if byte_start >= byte_end || char_len == 0 {
        return;
    }
    if w <= max_box_width {
        if *unbroken_width > 0.0 && *unbroken_width + w > max_box_width {
            out_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: 500.0,
                flagged: false,
                kind: PenaltyKind::ZeroWidth,
                char_offset: char_start,
                inline_idx,
            });
            *unbroken_width = 0.0;
        }
        out_items.push(KpItem::Box {
            width: w,
            slice: TextSliceRef {
                inline_idx,
                byte_start: byte_start as u32,
                byte_end: byte_end as u32,
                char_offset: char_start,
                char_len: char_len as u32,
            },
            is_image: false,
        });
        *unbroken_width += w;
        return;
    }
    push_box_or_split(
        full_text,
        byte_start,
        byte_end,
        char_start,
        char_len,
        inline_idx,
        font,
        max_box_width,
        measurer,
        out_items,
        unbroken_width,
    );
}

/// Push a text slice as a `KpItem::Box`, splitting between aksharas via `fit_prefix`
/// if it exceeds `max_box_width` (or inserting an emergency break if an adjacent run overflows).
#[allow(clippy::too_many_arguments)]
fn push_box_or_split(
    full_text: &str,
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_len: usize,
    inline_idx: u32,
    font: &FontSpec,
    max_box_width: f32,
    measurer: &dyn TextMeasurer,
    out_items: &mut Vec<KpItem>,
    unbroken_width: &mut f32,
) {
    if byte_start >= byte_end || char_len == 0 {
        return;
    }
    let slice_str = &full_text[byte_start..byte_end];
    let w = measurer.measure_str(slice_str, font);

    if w <= max_box_width {
        if *unbroken_width > 0.0 && *unbroken_width + w > max_box_width {
            out_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: 500.0,
                flagged: false,
                kind: PenaltyKind::ZeroWidth,
                char_offset: char_start,
                inline_idx,
            });
            *unbroken_width = 0.0;
        }
        out_items.push(KpItem::Box {
            width: w,
            slice: TextSliceRef {
                inline_idx,
                byte_start: byte_start as u32,
                byte_end: byte_end as u32,
                char_offset: char_start,
                char_len: char_len as u32,
            },
            is_image: false,
        });
        *unbroken_width += w;
        return;
    }

    // Oversized unbreakable token: split at character boundaries with high-penalty break points.
    if *unbroken_width > 0.0 {
        out_items.push(KpItem::Penalty {
            width: 0.0,
            penalty: 500.0,
            flagged: false,
            kind: PenaltyKind::ZeroWidth,
            char_offset: char_start,
            inline_idx,
        });
        *unbroken_width = 0.0;
    }

    let mut cur_byte = byte_start;
    let mut cur_char = char_start;
    let mut first = true;
    while cur_byte < byte_end {
        if !first {
            out_items.push(KpItem::Penalty {
                width: 0.0,
                penalty: 500.0,
                flagged: false,
                kind: PenaltyKind::ZeroWidth,
                char_offset: cur_char,
                inline_idx,
            });
        }
        first = false;
        let rem = &full_text[cur_byte..byte_end];
        let (fit_bytes, fit_chars, fit_w) = measurer.fit_prefix(rem, font, max_box_width);
        // Progress guarantee even if fit_bytes somehow returned 0
        let (step_bytes, step_chars, step_w) = if fit_bytes == 0 {
            let ch = rem.chars().next().unwrap();
            (ch.len_utf8(), 1, measurer.measure_char(ch, font))
        } else {
            match akshara_cut(rem, fit_bytes) {
                Some(cut) => {
                    let part = &rem[..cut];
                    (cut, part.chars().count(), measurer.measure_str(part, font))
                }
                None => (fit_bytes, fit_chars, fit_w),
            }
        };
        out_items.push(KpItem::Box {
            width: step_w,
            slice: TextSliceRef {
                inline_idx,
                byte_start: cur_byte as u32,
                byte_end: (cur_byte + step_bytes) as u32,
                char_offset: cur_char,
                char_len: step_chars as u32,
            },
            is_image: false,
        });
        cur_byte += step_bytes;
        cur_char += step_chars;
        *unbroken_width = step_w;
    }
}

/// Longer aksharas are not real, and may be divided.
const MAX_AKSHARA_BYTES: usize = 64;

/// If cutting `text` at `fit` bytes would divide an akshara, where to cut instead: at its
/// start, or at its end if it is the first.
fn akshara_cut(text: &str, fit: usize) -> Option<usize> {
    if fit >= text.len() {
        return None;
    }
    let (start, akshara) = aksharas(text).take_while(|&(b, _)| b <= fit).last()?;
    if start == fit {
        None
    } else if start > 0 {
        Some(start)
    } else {
        Some(akshara.len()).filter(|&end| end != fit && end <= MAX_AKSHARA_BYTES)
    }
}

/// Break a pre-tokenized [`KpItem`] slice using tiered Knuth-Plass DP:
/// 1. Pass 1: Strict Knuth-Plass (`config.tolerance`, `config.emergency_stretch`).
/// 2. Pass 2a: Moderate emergency stretch (`max(3.0)`, `max(avail * 0.08)`).
/// 3. Pass 2b: Wide emergency stretch (`max(6.0)`, `max(avail * 0.25)`).
/// 4. Pass 3: O(N) greedy first-fit fallback (guaranteed to succeed).
pub fn break_items(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
    config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
) -> Vec<BrokenLine> {
    let mut lines = Vec::new();
    break_items_into(items, available_width, first_line_indent, config, scratch, &mut lines);
    lines
}

/// Same as [`break_items`], reusing `out_lines` to avoid per-paragraph `Vec<BrokenLine>` allocation.
pub fn break_items_into(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
    config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
    out_lines: &mut Vec<BrokenLine>,
) {
    out_lines.clear();
    if items.is_empty() {
        return;
    }

    let avail = sanitize_width(available_width);
    let indent = sanitize_indent(first_line_indent);
    build_prefix_sums(items, &mut scratch.prefix);

    // Pass 1: strict Knuth-Plass.
    if run_kp_dp(
        items,
        avail,
        indent,
        config.tolerance,
        config.emergency_stretch,
        config,
        &scratch.prefix,
        &mut scratch.nodes,
        &mut scratch.active,
        &mut scratch.chain,
        out_lines,
    ) {
        return;
    }

    // Pass 2a: moderate emergency stretch (keeps active set tight on justified prose).
    let emerg_tol_a = config.tolerance.max(3.0);
    let emerg_stretch_a = config.emergency_stretch.max(avail * 0.08);
    if (emerg_tol_a > config.tolerance || emerg_stretch_a > config.emergency_stretch)
        && run_kp_dp(
            items,
            avail,
            indent,
            emerg_tol_a,
            emerg_stretch_a,
            config,
            &scratch.prefix,
            &mut scratch.nodes,
            &mut scratch.active,
            &mut scratch.chain,
            out_lines,
        )
    {
        return;
    }

    // Pass 2b: wide emergency stretch pass.
    let emerg_tol_b = config.tolerance.max(6.0);
    let emerg_stretch_b = config.emergency_stretch.max(avail * 0.25);
    if run_kp_dp(
        items,
        avail,
        indent,
        emerg_tol_b,
        emerg_stretch_b,
        config,
        &scratch.prefix,
        &mut scratch.nodes,
        &mut scratch.active,
        &mut scratch.chain,
        out_lines,
    ) {
        return;
    }

    // Pass 3: guaranteed O(N) greedy fallback.
    greedy_break_items_into(items, avail, indent, out_lines);
}

/// Convenience helper that tokenizes `inlines` and runs [`break_items`] using `scratch`.
#[allow(clippy::too_many_arguments)]
pub fn break_paragraph(
    inlines: &[Inline],
    block_style: &ComputedBlockStyle,
    available_width: f32,
    first_line_indent: f32,
    base_font_size: f32,
    measurer: &dyn TextMeasurer,
    config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
) -> Vec<BrokenLine> {
    let avail = sanitize_width(available_width);
    let indent = sanitize_indent(first_line_indent);
    let safe_base_font_size = sanitize_font_size(base_font_size);
    let mut items = std::mem::take(&mut scratch.items);
    tokenize_inlines(
        inlines,
        block_style,
        avail,
        safe_base_font_size,
        measurer,
        config,
        &mut items,
    );
    let lines = break_items(&items, avail, indent, config, scratch);
    scratch.items = items;
    lines
}

fn build_prefix_sums(items: &[KpItem], prefix: &mut Vec<[f32; 3]>) {
    let n = items.len();
    prefix.clear();
    prefix.reserve(n + 1);

    let mut w = 0.0_f32;
    let mut y = 0.0_f32;
    let mut z = 0.0_f32;
    prefix.push([0.0, 0.0, 0.0]);

    for item in items {
        match *item {
            KpItem::Box { width, .. } => {
                w += width;
            }
            KpItem::Glue {
                width,
                stretch,
                shrink,
                ..
            } => {
                w += width;
                y += stretch;
                z += shrink;
            }
            // No line crosses a forced break. Starting again keeps the sums small, or the
            // huge stretch before each break would drown out that of ordinary spaces.
            KpItem::Penalty { penalty, .. } if penalty <= -INF_PENALTY => {
                (w, y, z) = (0.0, 0.0, 0.0);
            }
            KpItem::Penalty { .. } => {}
        }
        prefix.push([w, y, z]);
    }
}

#[inline]
fn after_break_index(items: &[KpItem], start: usize) -> usize {
    let mut k = start;
    while k < items.len() {
        match items[k] {
            // Never skip finishing glue (stretch >= INF_STRETCH * 0.5) so empty forced-break lines work.
            KpItem::Glue { stretch, .. } if stretch < INF_STRETCH * 0.5 => k += 1,
            KpItem::Penalty { penalty, .. } if penalty > -INF_PENALTY => k += 1,
            _ => break,
        }
    }
    k
}

#[inline]
fn target_width_for_line(line: u32, available_width: f32, first_line_indent: f32) -> f32 {
    if line == 0 {
        (available_width - first_line_indent).max(1.0)
    } else {
        available_width.max(1.0)
    }
}

#[inline]
fn fitness_class(r: f32) -> u8 {
    if r < -0.5 {
        0
    } else if r <= 0.5 {
        1
    } else if r <= 1.0 {
        2
    } else {
        3
    }
}

#[allow(clippy::too_many_arguments)]
fn run_kp_dp(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
    tolerance: f32,
    emergency_stretch: f32,
    config: &KnuthPlassConfig,
    prefix: &[[f32; 3]],
    nodes: &mut Vec<BacktrackNode>,
    active: &mut Vec<ActiveEntry>,
    chain: &mut Vec<u32>,
    out_lines: &mut Vec<BrokenLine>,
) -> bool {
    nodes.clear();
    active.clear();

    let root_after = after_break_index(items, 0);
    nodes.push(BacktrackNode {
        break_idx: 0,
        after_idx: root_after as u32,
        prev_node: u32::MAX,
        adjustment_ratio: 0.0,
    });
    active.push(ActiveEntry::new(
        prefix[root_after],
        0.0,
        root_after as u32,
        0,
        0,
        1,
        false,
    ));

    let first_target_w = (available_width - first_line_indent).max(1.0);
    let rest_target_w = available_width.max(1.0);
    let line_pen = config.line_penalty;
    let line_pen_sq = line_pen * line_pen;

    let n = items.len();
    let mut steps_left = n.saturating_mul(MAX_STEPS_PER_ITEM).saturating_add(200_000);
    for j in 0..n {
        if active.is_empty() {
            return false;
        }

        let (is_legal, pen_w, pen_val, pen_flagged, is_forced) = match items[j] {
            KpItem::Box { .. } => (false, 0.0, 0.0, false, false),
            KpItem::Glue { .. } => {
                let legal = j > 0 && matches!(items[j - 1], KpItem::Box { .. });
                (legal, 0.0, 0.0, false, false)
            }
            KpItem::Penalty {
                width,
                penalty,
                flagged,
                ..
            } => {
                let legal = penalty < INF_PENALTY;
                (legal, width, penalty, flagged, penalty <= -INF_PENALTY)
            }
        };

        if !is_legal {
            continue;
        }

        // Hoist j-invariants out of the inner active-set loop.
        let [sum_w_j, sum_y_j, sum_z_j] = prefix[j];
        let cur_w = sum_w_j + pen_w;
        let pen_nonneg = pen_val >= 0.0;
        let pen_term = if pen_nonneg {
            pen_val * pen_val
        } else if pen_val > -INF_PENALTY {
            -(pen_val * pen_val)
        } else {
            0.0
        };
        let base_min_dem = line_pen_sq + pen_term;

        // Best candidate for each of the 4 TeX fitness classes:
        // (total_demerits, prev_node_idx, adjustment_ratio, line).
        let mut best: [(f32, u32, f32, u32); 4] = [(f32::INFINITY, u32::MAX, 0.0, 0); 4];
        let mut any_best = false;

        let mut write_idx = 0_usize;
        let active_len = active.len();
        // Text made of countless places to break could take quadratic time.
        let Some(left) = steps_left.checked_sub(active_len) else {
            return false;
        };
        steps_left = left;
        let j_u32 = j as u32;
        for read_idx in 0..active_len {
            let a = active[read_idx];

            if j_u32 < a.after_idx {
                active[write_idx] = a;
                write_idx += 1;
                continue;
            }

            let actual_w = cur_w - a.after_w;
            let target_w = if a.line == 0 {
                first_target_w
            } else {
                rest_target_w
            };
            let diff = target_w - actual_w;

            let r = if diff > 0.0 {
                let stretch = sum_y_j - a.after_y;
                if stretch >= INF_STRETCH * 0.5 {
                    0.0
                } else {
                    let denom = stretch + emergency_stretch;
                    if diff > tolerance * denom {
                        if !is_forced && a.line > 0 {
                            let rem = active_len - read_idx;
                            active.copy_within(read_idx.., write_idx);
                            write_idx += rem;
                            break;
                        }
                        if !is_forced {
                            active[write_idx] = a;
                            write_idx += 1;
                        }
                        continue;
                    }
                    if denom > 0.0 {
                        diff / denom
                    } else {
                        f32::INFINITY
                    }
                }
            } else if diff < 0.0 {
                let shrink = sum_z_j - a.after_z;
                if -diff > shrink {
                    // r < -1.0: deactivate node and skip.
                    continue;
                }
                if shrink > 0.0 {
                    diff / shrink
                } else {
                    f32::NEG_INFINITY
                }
            } else {
                0.0
            };

            if !is_forced {
                active[write_idx] = a;
                write_idx += 1;
            }

            if (-1.0..=tolerance).contains(&r) {
                let c = fitness_class(r);
                let slot = &mut best[c as usize];
                if pen_nonneg && a.total_demerits + base_min_dem >= slot.0 {
                    continue;
                }

                let ar = r.abs();
                let badness = (100.0 * ar * ar * ar).min(INF_PENALTY);
                let lp_b = line_pen + badness;
                let mut demerits = lp_b * lp_b + pen_term;

                if a.flagged() && pen_flagged {
                    demerits += config.flagged_demerits;
                }

                if (c as i8 - a.fitness() as i8).abs() > 1 {
                    demerits += config.fitness_demerits;
                }

                let total = a.total_demerits + demerits;
                if total < slot.0 {
                    *slot = (total, a.node_idx, r, a.line + 1);
                    any_best = true;
                }
            }
        }
        active.truncate(write_idx);

        if !any_best {
            continue;
        }

        // Insert up to 4 winning nodes (one per fitness class) at break `j`.
        let next_after = after_break_index(items, j + 1);
        let next_prefix = prefix[next_after];

        for (c, (total_demerits, prev_node, r, line)) in best.into_iter().enumerate() {
            if prev_node != u32::MAX {
                let new_idx = nodes.len() as u32;
                nodes.push(BacktrackNode {
                    break_idx: j_u32,
                    after_idx: next_after as u32,
                    prev_node,
                    adjustment_ratio: r,
                });
                active.push(ActiveEntry::new(
                    next_prefix,
                    total_demerits,
                    next_after as u32,
                    new_idx,
                    line,
                    c as u8,
                    pen_flagged,
                ));
            }
        }
    }

    if active.is_empty() {
        return false;
    }

    // Pick the active node at paragraph end with minimum total demerits.
    let mut best_node = active[0].node_idx;
    let mut best_d = active[0].total_demerits;
    for a in &active[1..] {
        if a.total_demerits < best_d {
            best_d = a.total_demerits;
            best_node = a.node_idx;
        }
    }

    // Backtrack from best_node to root (node 0).
    chain.clear();
    let mut cur = best_node;
    while cur != 0 && cur != u32::MAX {
        chain.push(cur);
        cur = nodes[cur as usize].prev_node;
    }
    chain.reverse();

    out_lines.clear();
    out_lines.reserve(chain.len());
    let mut prev_after = root_after;

    for (line_num, &node_idx) in chain.iter().enumerate() {
        let node = nodes[node_idx as usize];
        let brk = node.break_idx as usize;

        let (ends_with_soft_hyphen, is_forced_or_last, pen_w) = match items[brk] {
            KpItem::Penalty {
                kind: PenaltyKind::SoftHyphen,
                inline_idx,
                width,
                char_offset,
                ..
            } => (Some((inline_idx, width, char_offset)), false, width),
            KpItem::Penalty {
                kind: PenaltyKind::ForcedBreak | PenaltyKind::EndOfParagraph,
                ..
            } => (None, true, 0.0),
            _ => (None, false, 0.0),
        };

        // Trim trailing finishing glue or non-content glue right before the break index.
        let mut end_item = brk;
        while end_item > prev_after {
            if matches!(items[end_item - 1], KpItem::Glue { .. }) {
                end_item -= 1;
            } else {
                break;
            }
        }

        let natural_width = if end_item >= prev_after {
            (prefix[end_item][0] - prefix[prev_after][0]) + pen_w
        } else {
            pen_w
        };
        let target_w = target_width_for_line(line_num as u32, available_width, first_line_indent);
        let adj_r = if is_forced_or_last {
            node.adjustment_ratio.min(0.0)
        } else {
            node.adjustment_ratio
        };

        out_lines.push(BrokenLine {
            start_item: prev_after,
            end_item,
            adjustment_ratio: adj_r,
            natural_width,
            target_width: target_w,
            ends_with_soft_hyphen,
            is_forced_or_last,
        });
        prev_after = node.after_idx as usize;
    }

    true
}

/// O(N) greedy first-fit line breaker.
///
/// Used both as Pass 3 fallback when Knuth-Plass cannot find a feasible path
/// and directly in tests to compare Knuth-Plass demerits against greedy packing.
pub fn greedy_break_items(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
) -> Vec<BrokenLine> {
    let mut lines = Vec::new();
    greedy_break_items_into(items, available_width, first_line_indent, &mut lines);
    lines
}

fn greedy_break_items_into(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
    out_lines: &mut Vec<BrokenLine>,
) {
    out_lines.clear();
    if items.is_empty() {
        return;
    }

    let avail = sanitize_width(available_width);
    let indent = sanitize_indent(first_line_indent);
    let n = items.len();
    let mut start = after_break_index(items, 0);

    while start < n {
        let line_idx = out_lines.len() as u32;
        let target_w = target_width_for_line(line_idx, avail, indent);

        let mut cur_w = 0.0_f32;
        let mut cur_stretch = 0.0_f32;
        let mut cur_shrink = 0.0_f32;
        let mut last_legal_break: Option<(usize, f32, f32, f32)> = None;
        let mut forced_break: Option<(usize, f32)> = None;
        let mut has_box = false;

        let mut j = start;
        while j < n {
            match items[j] {
                KpItem::Box { width, .. } => {
                    if has_box && cur_w + width > target_w && last_legal_break.is_some() {
                        break;
                    }
                    cur_w += width;
                    has_box = true;
                }
                KpItem::Glue {
                    width,
                    stretch,
                    shrink,
                    ..
                } => {
                    if j > start && matches!(items[j - 1], KpItem::Box { .. }) {
                        last_legal_break = Some((j, cur_w, cur_stretch, cur_shrink));
                    }
                    if stretch < INF_STRETCH * 0.5 {
                        cur_w += width;
                        cur_stretch += stretch;
                        cur_shrink += shrink;
                    }
                }
                KpItem::Penalty {
                    width,
                    penalty,
                    ..
                } => {
                    if penalty <= -INF_PENALTY {
                        forced_break = Some((j, cur_w));
                        break;
                    }
                    if penalty < INF_PENALTY
                        && (has_box || cur_w + width <= target_w)
                        && (cur_w + width <= target_w || last_legal_break.is_none())
                    {
                        last_legal_break = Some((j, cur_w + width, cur_stretch, cur_shrink));
                    }
                }
            }
            j += 1;
        }

        let (brk, nat_w, stretch, shrink, is_forced) = if let Some((fb, w)) = forced_break {
            (fb, w, 0.0, 0.0, true)
        } else if let Some((lb, w, st, sh)) = last_legal_break {
            (lb, w, st, sh, false)
        } else {
            // Emergency progress: break at j (at least 1 item past start).
            let end = j.max(start + 1).min(n);
            (end - 1, cur_w, cur_stretch, cur_shrink, end == n)
        };

        let ends_with_soft_hyphen = match items[brk] {
            KpItem::Penalty {
                kind: PenaltyKind::SoftHyphen,
                inline_idx,
                width,
                char_offset,
                ..
            } => Some((inline_idx, width, char_offset)),
            _ => None,
        };

        let mut end_item = brk;
        while end_item > start && matches!(items[end_item - 1], KpItem::Glue { .. }) {
            end_item -= 1;
        }
        // If we broke on a Box itself (emergency), include that Box.
        if matches!(items[brk], KpItem::Box { .. }) {
            end_item = (brk + 1).min(n);
        }

        let adj_r = if is_forced {
            0.0
        } else {
            let diff = target_w - nat_w;
            if diff > 0.0 && stretch > 0.0 {
                (diff / stretch).min(6.0)
            } else if diff < 0.0 && shrink > 0.0 {
                (diff / shrink).max(-1.0)
            } else {
                0.0
            }
        };

        out_lines.push(BrokenLine {
            start_item: start,
            end_item,
            adjustment_ratio: adj_r,
            natural_width: nat_w,
            target_width: target_w,
            ends_with_soft_hyphen,
            is_forced_or_last: is_forced,
        });

        let next_start = after_break_index(items, brk + 1);
        if next_start <= start {
            break;
        }
        start = next_start;
    }
}

/// Compute total TeX demerits of a broken line sequence (useful for verifying optimality).
pub fn compute_total_demerits(
    items: &[KpItem],
    lines: &[BrokenLine],
    config: &KnuthPlassConfig,
) -> f32 {
    let mut total = 0.0_f32;
    let mut prev_fitness: u8 = 1;
    let mut prev_flagged = false;

    for line in lines {
        let r = if line.is_forced_or_last {
            0.0
        } else {
            line.adjustment_ratio
        };
        let badness = if r < -1.0 {
            INF_PENALTY
        } else {
            (100.0 * r.abs().powi(3)).min(INF_PENALTY)
        };
        let lp_b = config.line_penalty + badness;
        let (pen_val, flagged) = if line.end_item < items.len() {
            match items[line.end_item] {
                KpItem::Penalty {
                    penalty, flagged, ..
                } => (penalty, flagged),
                _ => (0.0, false),
            }
        } else {
            (0.0, false)
        };

        let mut d = if pen_val >= 0.0 {
            lp_b * lp_b + pen_val * pen_val
        } else if pen_val > -INF_PENALTY {
            lp_b * lp_b - pen_val * pen_val
        } else {
            lp_b * lp_b
        };
        if prev_flagged && flagged {
            d += config.flagged_demerits;
        }
        let c = fitness_class(r);
        if (c as i8 - prev_fitness as i8).abs() > 1 {
            d += config.fitness_demerits;
        }
        total += d;
        prev_fitness = c;
        prev_flagged = flagged;
    }

    total
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::ProportionalMeasurer;
    use kruthi_epub::ComputedInlineStyle;

    fn make_text_inline(text: &str) -> Vec<Inline> {
        vec![Inline::Text {
            text: text.to_string(),
            style: ComputedInlineStyle::default(),
            link: None,
            char_offset: 0,
            byte_offset: 0,
        }]
    }

    #[test]
    fn knuth_plass_beats_greedy_demerits() {
        // Classic paragraph where greedy packs early lines tightly and leaves an awkward loose line.
        let text = "In olden times when wishing still helped one, there lived a king whose \
                    daughters were all beautiful, but the youngest was so extraordinarily \
                    beautiful that the sun itself, which has seen so much, was astonished \
                    whenever it shone in her face. Close by the king's castle lay a great \
                    dark forest, and under an old lime-tree in the forest was a well, and \
                    when the day was very warm, the king's child went out into the forest \
                    and sat down by the side of the cool fountain.";
        let inlines = make_text_inline(text);
        let style = ComputedBlockStyle {
            text_align: TextAlign::Justify,
            ..Default::default()
        };
        let cfg = KnuthPlassConfig::default();
        let mut scratch = KpScratch::new();
        let measurer = ProportionalMeasurer;

        let mut items = Vec::new();
        tokenize_inlines(&inlines, &style, 260.0, 16.0, &measurer, &cfg, &mut items);

        let kp_lines = break_items(&items, 260.0, 0.0, &cfg, &mut scratch);
        let gr_lines = greedy_break_items(&items, 260.0, 0.0);

        let kp_demerits = compute_total_demerits(&items, &kp_lines, &cfg);
        let gr_demerits = compute_total_demerits(&items, &gr_lines, &cfg);

        assert!(
            kp_demerits < gr_demerits,
            "Expected Knuth-Plass demerits ({kp_demerits}) < greedy ({gr_demerits})"
        );
    }

    #[test]
    fn pathological_unbreakable_word_splits_cleanly() {
        let long_word = "a".repeat(200);
        let inlines = make_text_inline(&long_word);
        let style = ComputedBlockStyle::default();
        let cfg = KnuthPlassConfig::default();
        let mut scratch = KpScratch::new();
        let measurer = ProportionalMeasurer;

        let lines = break_paragraph(&inlines, &style, 120.0, 0.0, 16.0, &measurer, &cfg, &mut scratch);
        assert!(lines.len() >= 5);

        let mut total_chars = 0_usize;
        for line in &lines {
            for item in &scratch.items[line.start_item..line.end_item] {
                if let KpItem::Box { slice, .. } = item {
                    total_chars += slice.char_len as usize;
                }
            }
        }
        assert_eq!(total_chars, 200);
    }

    #[test]
    fn adjacent_inline_spans_stay_glued() {
        // "note" + "1" + "," with no spaces between them
        let inlines = vec![
            Inline::Text {
                text: "See this ".to_string(),
                style: ComputedInlineStyle::default(),
                link: None,
                char_offset: 0,
                byte_offset: 0,
            },
            Inline::Text {
                text: "note".to_string(),
                style: ComputedInlineStyle::default(),
                link: None,
                char_offset: 9,
                byte_offset: 9,
            },
            Inline::Text {
                text: "1".to_string(),
                style: ComputedInlineStyle {
                    superscript: true,
                    font_size_em: 0.75,
                    ..Default::default()
                },
                link: Some("#fn1".into()),
                char_offset: 13,
                byte_offset: 13,
            },
            Inline::Text {
                text: ",".to_string(),
                style: ComputedInlineStyle::default(),
                link: None,
                char_offset: 14,
                byte_offset: 14,
            },
        ];
        let style = ComputedBlockStyle::default();
        let cfg = KnuthPlassConfig::default();
        let measurer = ProportionalMeasurer;
        let mut items = Vec::new();
        tokenize_inlines(&inlines, &style, 300.0, 16.0, &measurer, &cfg, &mut items);

        // Verify "note", "1", "," are consecutive Boxes with no Glue/Penalty between them.
        let box_inlines: Vec<u32> = items
            .iter()
            .filter_map(|it| match it {
                KpItem::Box { slice, .. } => Some(slice.inline_idx),
                _ => None,
            })
            .collect();
        assert_eq!(box_inlines, vec![0, 0, 1, 2, 3]);

        // Find index of inline_idx == 1 and ensure 2 and 3 immediately follow with no intervening Glue/Penalty.
        let pos = items
            .iter()
            .position(|it| matches!(it, KpItem::Box { slice, .. } if slice.inline_idx == 1))
            .unwrap();
        assert!(matches!(items[pos + 1], KpItem::Box { slice, .. } if slice.inline_idx == 2));
        assert!(matches!(items[pos + 2], KpItem::Box { slice, .. } if slice.inline_idx == 3));
    }
}
