//! Boxes, glue and break points for text measured with real fonts.
//!
//! A word is shaped whole and then divided, so its letters keep their joins and kerning
//! when no line breaks inside it.

use kruthi_epub::WhiteSpace;

use crate::knuth_plass::{
    KnuthPlassConfig, KpItem, PenaltyKind, TextSliceRef, INF_PENALTY, INF_STRETCH,
};
use crate::metrics::{is_wide_char, FontMetrics, FontSpec, TextMeasurer};
use crate::shaping::ShapedRun;

/// Penalty for dividing something that should stay together but is wider than the line.
const EMERGENCY_PENALTY: f32 = 500.0;

pub(crate) struct ShapedTokenizer<'a> {
    pub text: &'a str,
    pub inline_idx: u32,
    pub font: &'a FontSpec,
    pub font_metrics: FontMetrics,
    pub space_stretch: f32,
    pub space_shrink: f32,
    pub white_space: WhiteSpace,
    pub max_box_width: f32,
    pub measurer: &'a dyn TextMeasurer,
    pub config: &'a KnuthPlassConfig,
    pub out: &'a mut Vec<KpItem>,
    /// Width since the last place to break, which may be in earlier inlines.
    pub unbroken_width: &'a mut f32,
    /// Width of a space after the word just pushed.
    pub space_after: Option<f32>,
}

/// A place inside a word where a line may end.
struct Opportunity {
    /// End of the text before the break.
    end: usize,
    /// Start of the text after it. Differs from `end` for a soft hyphen.
    next: usize,
    kind: PenaltyKind,
    penalty: f32,
}

impl ShapedTokenizer<'_> {
    pub fn run(mut self, char_offset: usize) {
        let break_at_spaces = matches!(self.white_space, WhiteSpace::Normal | WhiteSpace::PreWrap);
        let mut start = 0;
        let mut start_char = char_offset;
        let mut opportunities = Vec::new();
        for (cur_char, (byte, ch)) in (char_offset..).zip(self.text.char_indices()) {
            let is_space = break_at_spaces && matches!(ch, ' ' | '\t');
            let is_newline = ch == '\n' && self.white_space != WhiteSpace::NoWrap;
            if !is_space && !is_newline {
                continue;
            }
            self.push_segment(start, byte, start_char, &mut opportunities);
            if is_newline {
                self.push_newline(cur_char);
            } else {
                self.push_space(byte, ch, cur_char);
            }
            start = byte + 1;
            start_char = cur_char + 1;
        }
        let end = self.text.len();
        self.push_segment(start, end, start_char, &mut opportunities);
    }

    fn push_newline(&mut self, char_offset: usize) {
        self.out.push(KpItem::Glue {
            width: 0.0,
            stretch: INF_STRETCH,
            shrink: 0.0,
            source: None,
        });
        self.push_break(PenaltyKind::ForcedBreak, -INF_PENALTY, char_offset);
    }

    fn push_space(&mut self, byte: usize, ch: char, char_offset: usize) {
        let space = self.font_metrics.space_width;
        let width = match (ch, self.space_after.take()) {
            ('\t', _) => space * 4.0,
            (_, after) => after.unwrap_or(space),
        };
        let slice = self.slice(byte, byte + 1, char_offset, 1);
        // Leading and repeated spaces are kept in preformatted text that wraps.
        if self.white_space == WhiteSpace::PreWrap
            && !matches!(self.out.last(), Some(KpItem::Box { .. }))
        {
            self.out.push(KpItem::Box {
                width,
                slice,
                is_image: false,
            });
            *self.unbroken_width += width;
        } else {
            self.out.push(KpItem::Glue {
                width,
                stretch: self.space_stretch,
                shrink: self.space_shrink,
                source: Some(slice),
            });
            *self.unbroken_width = 0.0;
        }
    }

    fn slice(&self, start: usize, end: usize, char_offset: usize, char_len: u32) -> TextSliceRef {
        TextSliceRef {
            inline_idx: self.inline_idx,
            byte_start: start as u32,
            byte_end: end as u32,
            char_offset,
            char_len,
        }
    }

    fn push_break(&mut self, kind: PenaltyKind, penalty: f32, char_offset: usize) {
        let hyphenated = matches!(kind, PenaltyKind::SoftHyphen | PenaltyKind::ExplicitHyphen);
        self.out.push(KpItem::Penalty {
            width: if kind == PenaltyKind::SoftHyphen {
                self.font_metrics.hyphen_width
            } else {
                0.0
            },
            penalty,
            flagged: hyphenated,
            kind,
            char_offset,
            inline_idx: self.inline_idx,
        });
        *self.unbroken_width = 0.0;
    }

    /// Push a word, or a whole line of text whose spaces are kept.
    fn push_segment(
        &mut self,
        start: usize,
        end: usize,
        char_offset: usize,
        opportunities: &mut Vec<Opportunity>,
    ) {
        if start >= end {
            return;
        }
        let segment = &self.text[start..end];
        let run = ShapedRun::new(segment, self.font, self.measurer);
        opportunities.clear();
        if matches!(self.white_space, WhiteSpace::Normal | WhiteSpace::PreWrap) {
            self.find_opportunities(segment, &run, opportunities);
        }
        // A space before this word depends on both words, as in `ShapedRun`.
        self.space_after = run.space_after();
        if self.text[..start].ends_with(' ') {
            if let Some(KpItem::Glue { width, .. } | KpItem::Box { width, .. }) = self.out.last_mut() {
                *width += run.space_before();
            }
        }
        if !opportunities.is_empty() {
            // Never divide what is drawn as one, such as a letter and its accent.
            let mut starts = run.carets().map(|c| c.0).peekable();
            opportunities.retain(|o| {
                while starts.next_if(|&s| s < o.end).is_some() {}
                starts.peek().is_none_or(|&s| s == o.end)
            });
        }
        let mut carets = run.carets().peekable();
        let mut cursor = char_offset;
        let mut from = 0;
        let last = Opportunity {
            end: segment.len(),
            next: segment.len(),
            kind: PenaltyKind::ZeroWidth,
            penalty: INF_PENALTY,
        };
        for opportunity in opportunities.iter().chain([&last]) {
            // The part before this break, divided further only if a line cannot hold it.
            let mut piece = from;
            let mut width = 0.0;
            while let Some((byte, x0, x1)) = carets.next_if(|c| c.0 < opportunity.end) {
                let w = x1 - x0;
                if width > 0.0 && width + w > self.max_box_width {
                    cursor = self.push_box(start, segment, piece..byte, cursor, width);
                    self.push_break(PenaltyKind::ZeroWidth, EMERGENCY_PENALTY, cursor);
                    piece = byte;
                    width = 0.0;
                }
                width += w;
            }
            cursor = self.push_box(start, segment, piece..opportunity.end, cursor, width);
            if opportunity.end < segment.len() {
                self.push_break(opportunity.kind, opportunity.penalty, cursor);
            }
            while carets.next_if(|c| c.0 < opportunity.next).is_some() {}
            cursor += segment[opportunity.end..opportunity.next].chars().count();
            from = opportunity.next;
        }
    }

    /// Returns the char offset after the box.
    fn push_box(
        &mut self,
        start: usize,
        segment: &str,
        range: std::ops::Range<usize>,
        char_offset: usize,
        width: f32,
    ) -> usize {
        if range.is_empty() {
            return char_offset;
        }
        if *self.unbroken_width > 0.0 && *self.unbroken_width + width > self.max_box_width {
            self.push_break(PenaltyKind::ZeroWidth, EMERGENCY_PENALTY, char_offset);
        }
        let chars = segment[range.clone()].chars().count();
        let slice = self.slice(start + range.start, start + range.end, char_offset, chars as u32);
        self.out.push(KpItem::Box {
            width,
            slice,
            is_image: false,
        });
        *self.unbroken_width += width;
        char_offset + chars
    }

    fn find_opportunities(&self, word: &str, run: &ShapedRun, out: &mut Vec<Opportunity>) {
        if word.is_ascii() && !word.contains('-') {
            return;
        }
        let mut has_soft_hyphen = false;
        let mut chars = word.char_indices().peekable();
        while let Some((byte, ch)) = chars.next() {
            let end = byte + ch.len_utf8();
            let next = chars.peek().map(|&(_, next)| next);
            match ch {
                '\u{00AD}' => {
                    has_soft_hyphen = true;
                    out.push(Opportunity {
                        end: byte,
                        next: end,
                        kind: PenaltyKind::SoftHyphen,
                        penalty: self.config.soft_hyphen_penalty,
                    });
                }
                '-' | '\u{2013}' | '\u{2014}' if next.is_some_and(|n| !n.is_whitespace()) => {
                    out.push(Opportunity {
                        end,
                        next: end,
                        kind: PenaltyKind::ExplicitHyphen,
                        penalty: self.config.explicit_hyphen_penalty,
                    });
                }
                _ if next.is_some_and(|n| {
                    is_wide_char(ch) && !n.is_whitespace() || is_wide_char(n)
                }) =>
                {
                    out.push(Opportunity {
                        end,
                        next: end,
                        kind: PenaltyKind::ZeroWidth,
                        penalty: 0.0,
                    });
                }
                _ => {}
            }
        }
        // A publisher's own hyphenation is better than ours.
        if self.config.hyphenate && !has_soft_hyphen {
            let known = out.len();
            for part in &run.parts {
                let points = part.word.iter().flat_map(|w| &w.hyphen_points);
                out.extend(points.map(|&(byte, conjunct)| Opportunity {
                    end: part.byte + byte as usize,
                    next: part.byte + byte as usize,
                    kind: PenaltyKind::SoftHyphen,
                    // A doubled or joined consonant reads better on the line it began.
                    penalty: self.config.soft_hyphen_penalty * if conjunct { 3.0 } else { 1.0 },
                }));
            }
            if known > 0 && out.len() > known {
                out.sort_by_key(|o| o.end);
            }
        }
    }
}
