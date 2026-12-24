//! True Knuth-Plass optimal paragraph line breaking with 3-tier fallback.
//!
//! Uses a flat, zero-per-word-allocation [`KpItem`] stream referencing slices of
//! `Block::inlines`, O(1) prefix-sum line measurements, TeX fitness classes and
//! demerits, and a reusable [`KpScratch`] arena across all paragraphs in a chapter.

use vellum_epub::{ComputedBlockStyle, Inline, TextAlign, WhiteSpace};

use crate::metrics::{is_wide_char, FontSpec, TextMeasurer, MAX_FONT_SIZE_PX};

/// Infinite penalty constant (TeX `\infty = 10000`).
pub const INF_PENALTY: f32 = 10_000.0;

/// Infinite stretch constant for finishing glue before forced breaks and paragraph end.
pub const INF_STRETCH: f32 = 1_000_000.0;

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

#[derive(Debug, Clone, Copy)]
struct ActiveNode {
    break_idx: usize,
    after_idx: usize,
    after_w: f32,
    after_y: f32,
    after_z: f32,
    line: u32,
    fitness: u8,
    flagged: bool,
    total_demerits: f32,
    adjustment_ratio: f32,
    prev_node: u32,
}

/// Reusable scratch buffers for zero-allocation-per-paragraph Knuth-Plass DP.
#[derive(Debug, Default)]
pub struct KpScratch {
    pub items: Vec<KpItem>,
    sum_w: Vec<f32>,
    sum_y: Vec<f32>,
    sum_z: Vec<f32>,
    nodes: Vec<ActiveNode>,
    active: Vec<u32>,
    chain: Vec<u32>,
}

impl KpScratch {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.sum_w.clear();
        self.sum_y.clear();
        self.sum_z.clear();
        self.nodes.clear();
        self.active.clear();
        self.chain.clear();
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
                char_offset,
                ..
            } => {
                let raw_w = width.map(|w| w as f32).unwrap_or(safe_base_font_size * 4.0);
                let img_w = raw_w.clamp(1.0, max_box_width);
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
                let font = FontSpec::from_inline(style, safe_base_font_size);
                let fm = measurer.font_metrics(&font);
                let space_w = fm.space_width;
                let space_stretch = if ragged {
                    space_w * 1.5
                } else {
                    space_w * 0.5
                };
                let space_shrink = space_w / 3.0;

                match white_space {
                    WhiteSpace::Pre => {
                        tokenize_pre_text(
                            text,
                            inline_idx,
                            *char_offset,
                            &font,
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
                            &font,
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
                            &font,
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

/// Push a text slice as a `KpItem::Box`, splitting at character boundaries via `fit_prefix`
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
            (fit_bytes, fit_chars, fit_w)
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

/// Break a pre-tokenized [`KpItem`] slice using 3-tier Knuth-Plass DP:
/// 1. Pass 1: Strict Knuth-Plass (`config.tolerance`, `config.emergency_stretch`).
/// 2. Pass 2: Relaxed Knuth-Plass with emergency stretch.
/// 3. Pass 3: O(N) greedy first-fit fallback (guaranteed to succeed).
pub fn break_items(
    items: &[KpItem],
    available_width: f32,
    first_line_indent: f32,
    config: &KnuthPlassConfig,
    scratch: &mut KpScratch,
) -> Vec<BrokenLine> {
    if items.is_empty() {
        return Vec::new();
    }

    let avail = sanitize_width(available_width);
    let indent = sanitize_indent(first_line_indent);
    build_prefix_sums(items, &mut scratch.sum_w, &mut scratch.sum_y, &mut scratch.sum_z);

    // Pass 1: strict Knuth-Plass.
    if let Some(lines) = run_kp_dp(
        items,
        avail,
        indent,
        config.tolerance,
        config.emergency_stretch,
        config,
        &scratch.sum_w,
        &scratch.sum_y,
        &scratch.sum_z,
        &mut scratch.nodes,
        &mut scratch.active,
        &mut scratch.chain,
    ) {
        return lines;
    }

    // Pass 2: emergency stretch pass.
    let emerg_tol = config.tolerance.max(6.0);
    let emerg_stretch = config.emergency_stretch.max(avail * 0.25);
    if let Some(lines) = run_kp_dp(
        items,
        avail,
        indent,
        emerg_tol,
        emerg_stretch,
        config,
        &scratch.sum_w,
        &scratch.sum_y,
        &scratch.sum_z,
        &mut scratch.nodes,
        &mut scratch.active,
        &mut scratch.chain,
    ) {
        return lines;
    }

    // Pass 3: guaranteed O(N) greedy fallback.
    greedy_break_items(items, avail, indent)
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

fn build_prefix_sums(items: &[KpItem], sum_w: &mut Vec<f32>, sum_y: &mut Vec<f32>, sum_z: &mut Vec<f32>) {
    let n = items.len();
    sum_w.clear();
    sum_y.clear();
    sum_z.clear();
    sum_w.reserve(n + 1);
    sum_y.reserve(n + 1);
    sum_z.reserve(n + 1);

    let mut w = 0.0_f32;
    let mut y = 0.0_f32;
    let mut z = 0.0_f32;
    sum_w.push(0.0);
    sum_y.push(0.0);
    sum_z.push(0.0);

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
            KpItem::Penalty { .. } => {}
        }
        sum_w.push(w);
        sum_y.push(y);
        sum_z.push(z);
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
    sum_w: &[f32],
    sum_y: &[f32],
    sum_z: &[f32],
    nodes: &mut Vec<ActiveNode>,
    active: &mut Vec<u32>,
    chain: &mut Vec<u32>,
) -> Option<Vec<BrokenLine>> {
    nodes.clear();
    active.clear();

    let root_after = after_break_index(items, 0);
    nodes.push(ActiveNode {
        break_idx: 0,
        after_idx: root_after,
        after_w: sum_w[root_after],
        after_y: sum_y[root_after],
        after_z: sum_z[root_after],
        line: 0,
        fitness: 1,
        flagged: false,
        total_demerits: 0.0,
        adjustment_ratio: 0.0,
        prev_node: u32::MAX,
    });
    active.push(0);

    let n = items.len();
    for j in 0..n {
        if active.is_empty() {
            return None;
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

        // Best candidate for each of the 4 TeX fitness classes.
        // Stored as (demerits, prev_node_idx, adjustment_ratio, line).
        let mut best: [Option<(f32, u32, f32, u32)>; 4] = [None; 4];

        let mut write_idx = 0_usize;
        for read_idx in 0..active.len() {
            let node_idx = active[read_idx];
            let a = nodes[node_idx as usize];

            if j < a.after_idx {
                active[write_idx] = node_idx;
                write_idx += 1;
                continue;
            }

            let actual_w = (sum_w[j] - a.after_w) + pen_w;
            let stretch = sum_y[j] - a.after_y;
            let shrink = sum_z[j] - a.after_z;
            let target_w = target_width_for_line(a.line, available_width, first_line_indent);
            let diff = target_w - actual_w;

            let r = if diff > 0.0 {
                if stretch >= INF_STRETCH * 0.5 {
                    0.0
                } else {
                    let denom = stretch + emergency_stretch;
                    if denom > 0.0 {
                        diff / denom
                    } else {
                        f32::INFINITY
                    }
                }
            } else if diff < 0.0 {
                if shrink > 0.0 {
                    diff / shrink
                } else {
                    f32::NEG_INFINITY
                }
            } else {
                0.0
            };

            if !is_forced && a.line > 0 && r > tolerance && r > 0.0 {
                let rem = active.len() - read_idx;
                active.copy_within(read_idx.., write_idx);
                write_idx += rem;
                break;
            }

            let deactivate = r < -1.0 || is_forced;
            if !deactivate {
                active[write_idx] = node_idx;
                write_idx += 1;
            }

            if (-1.0..=tolerance).contains(&r) {
                let ar = r.abs();
                let badness = (100.0 * ar * ar * ar).min(INF_PENALTY);
                let lp_b = config.line_penalty + badness;
                let mut demerits = if pen_val >= 0.0 {
                    lp_b * lp_b + pen_val * pen_val
                } else if pen_val > -INF_PENALTY {
                    lp_b * lp_b - pen_val * pen_val
                } else {
                    lp_b * lp_b
                };

                if a.flagged && pen_flagged {
                    demerits += config.flagged_demerits;
                }

                let c = fitness_class(r);
                if (c as i8 - a.fitness as i8).abs() > 1 {
                    demerits += config.fitness_demerits;
                }

                let total = a.total_demerits + demerits;
                let slot = &mut best[c as usize];
                if slot.is_none_or(|(best_d, ..)| total < best_d) {
                    *slot = Some((total, node_idx, r, a.line + 1));
                }
            }
        }
        active.truncate(write_idx);

        if best.iter().all(Option::is_none) {
            continue;
        }

        // Insert up to 4 winning nodes (one per fitness class) at break `j`.
        let next_after = after_break_index(items, j + 1);
        let next_w = sum_w[next_after];
        let next_y = sum_y[next_after];
        let next_z = sum_z[next_after];

        for (c, cand) in best.into_iter().enumerate() {
            if let Some((total_demerits, prev_node, r, line)) = cand {
                let new_idx = nodes.len() as u32;
                nodes.push(ActiveNode {
                    break_idx: j,
                    after_idx: next_after,
                    after_w: next_w,
                    after_y: next_y,
                    after_z: next_z,
                    line,
                    fitness: c as u8,
                    flagged: pen_flagged,
                    total_demerits,
                    adjustment_ratio: r,
                    prev_node,
                });
                active.push(new_idx);
            }
        }
    }

    if active.is_empty() {
        return None;
    }

    // Pick the active node at paragraph end with minimum total demerits.
    let mut best_node = active[0];
    let mut best_d = nodes[best_node as usize].total_demerits;
    for &idx in &active[1..] {
        let d = nodes[idx as usize].total_demerits;
        if d < best_d {
            best_d = d;
            best_node = idx;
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

    let mut lines = Vec::with_capacity(chain.len());
    let mut prev_after = root_after;

    for (line_num, &node_idx) in chain.iter().enumerate() {
        let node = nodes[node_idx as usize];
        let brk = node.break_idx;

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
            (sum_w[end_item] - sum_w[prev_after]) + pen_w
        } else {
            pen_w
        };
        let target_w = target_width_for_line(line_num as u32, available_width, first_line_indent);
        let adj_r = if is_forced_or_last {
            0.0
        } else {
            node.adjustment_ratio
        };

        lines.push(BrokenLine {
            start_item: prev_after,
            end_item,
            adjustment_ratio: adj_r,
            natural_width,
            target_width: target_w,
            ends_with_soft_hyphen,
            is_forced_or_last,
        });
        prev_after = node.after_idx;
    }

    Some(lines)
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
    if items.is_empty() {
        return Vec::new();
    }

    let avail = sanitize_width(available_width);
    let indent = sanitize_indent(first_line_indent);
    let n = items.len();
    let mut lines = Vec::new();
    let mut start = after_break_index(items, 0);

    while start < n {
        let line_idx = lines.len() as u32;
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

        lines.push(BrokenLine {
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

    lines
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
    use vellum_epub::ComputedInlineStyle;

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
                link: Some("#fn1".to_string()),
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
