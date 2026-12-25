//! Boxes, glue and break points for text measured with real fonts.
//!
//! A word is shaped whole and then divided, so its letters keep their joins and kerning
//! when no line breaks inside it.

use kruthi_epub::WhiteSpace;

use crate::akshara::{is_indic, is_mark};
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
    /// Start of the text after it. Differs from `end` for soft hyphens.
    next: usize,
    kind: PenaltyKind,
    penalty: f32,
    /// Room to leave before an added hyphen.
    gap: f32,
}

/// Remove a place to break after which no more of the word came.
pub(crate) fn drop_last_break(items: &mut Vec<KpItem>) {
    if matches!(items.last(), Some(KpItem::Penalty { penalty, .. }) if *penalty > -INF_PENALTY) {
        items.pop();
    }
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
        self.space_after = None;
        drop_last_break(self.out);
        self.out.push(KpItem::Glue {
            width: 0.0,
            stretch: INF_STRETCH,
            shrink: 0.0,
            source: None,
        });
        self.push_break(PenaltyKind::ForcedBreak, -INF_PENALTY, char_offset, 0.0);
    }

    fn push_space(&mut self, byte: usize, ch: char, char_offset: usize) {
        let space = self.font_metrics.space_width;
        let width = match (ch, self.space_after.take()) {
            ('\t', _) => space * 4.0,
            (_, after) => after.unwrap_or(space),
        };
        let slice = self.slice(byte, byte + 1, char_offset, 1);
        drop_last_break(self.out);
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

    fn push_break(&mut self, kind: PenaltyKind, penalty: f32, char_offset: usize, gap: f32) {
        let hyphenated = matches!(kind, PenaltyKind::SoftHyphen | PenaltyKind::ExplicitHyphen);
        self.out.push(KpItem::Penalty {
            width: if kind == PenaltyKind::SoftHyphen {
                self.font_metrics.hyphen_width + gap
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
            let joins_previous = start == 0 && matches!(self.out.last(), Some(KpItem::Box { .. }));
            self.find_opportunities(segment, &run, joins_previous, opportunities);
            if end < self.text.len() {
                // A space follows, where the line can end anyway.
                opportunities.retain(|o| o.next < segment.len());
            }
        }
        // A space before this word depends on both words, as in `ShapedRun`.
        self.space_after = run.space_after();
        if self.text[..start].ends_with(' ') {
            let is_box = matches!(self.out.last(), Some(KpItem::Box { .. }));
            if let Some(KpItem::Glue { width, .. } | KpItem::Box { width, .. }) = self.out.last_mut() {
                let kerned = (*width + run.space_before()).max(0.0);
                if is_box {
                    *self.unbroken_width += kerned - *width;
                }
                *width = kerned;
            }
        }
        if !opportunities.is_empty() {
            // Never divide what is drawn as one, such as a letter and its accent.
            let mut starts = run.carets().map(|c| c.0).peekable();
            opportunities.retain(|o| {
                while starts.next_if(|&s| s < o.end).is_some() {}
                starts.peek() == Some(&o.end)
                    && !segment[o.next..].starts_with(is_mark)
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
            gap: 0.0,
        };
        for opportunity in opportunities.iter().chain([&last]) {
            // The part before this break, divided further only if a line cannot hold it.
            let mut piece = from;
            let mut width = 0.0;
            while let Some((byte, x0, x1)) = carets.next_if(|c| c.0 < opportunity.end) {
                let w = x1 - x0;
                let too_wide = width > 0.0 && w > 0.0 && width + w > self.max_box_width;
                if too_wide && !segment[byte..].starts_with(is_mark) {
                    cursor = self.push_box(start, segment, piece..byte, cursor, width);
                    self.push_break(PenaltyKind::ZeroWidth, EMERGENCY_PENALTY, cursor, 0.0);
                    piece = byte;
                    width = 0.0;
                }
                width += w;
            }
            cursor = self.push_box(start, segment, piece..opportunity.end, cursor, width);
            if opportunity.end < segment.len() {
                self.push_break(opportunity.kind, opportunity.penalty, cursor, opportunity.gap);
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
            self.push_break(PenaltyKind::ZeroWidth, EMERGENCY_PENALTY, char_offset, 0.0);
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

    /// `joins_previous`: the word began in an earlier inline.
    fn find_opportunities(
        &self,
        word: &str,
        run: &ShapedRun,
        joins_previous: bool,
        out: &mut Vec<Opportunity>,
    ) {
        if word.is_ascii() && !word.contains('-') {
            return;
        }
        let mut has_soft_hyphen = false;
        // Nothing to break off yet.
        let mut at_start = !joins_previous;
        let mut carets = run.carets().map(|c| c.0).peekable();
        let mut letter = 0;
        let mut chars = word.char_indices().peekable();
        while let Some((byte, ch)) = chars.next() {
            let end = byte + ch.len_utf8();
            let next = chars.peek().map(|&(_, next)| next);
            match ch {
                '\u{00AD}' => {
                    has_soft_hyphen = true;
                    if let Some(previous) = out.last_mut().filter(|o| o.next == byte) {
                        previous.next = end;
                        continue;
                    }
                    if at_start {
                        continue;
                    }
                    while let Some(caret) = carets.next_if(|&c| c < byte) {
                        letter = caret;
                    }
                    let letter = &word[letter..byte];
                    let shaped = letter.starts_with(is_indic).then(|| ShapedRun::new(letter, self.font, self.measurer));
                    out.push(Opportunity {
                        gap: shaped.map_or(0.0, |s| s.hyphen_gap()),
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
                        gap: 0.0,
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
                        gap: 0.0,
                    });
                }
                _ => {}
            }
            at_start = false;
        }
        // A publisher's own hyphenation is better than ours.
        if self.config.hyphenate && !has_soft_hyphen {
            let known = out.len();
            for part in &run.parts {
                let points = part.word.iter().flat_map(|w| &w.hyphen_points);
                out.extend(points.map(|point| Opportunity {
                    end: part.byte + point.byte as usize,
                    next: part.byte + point.byte as usize,
                    kind: PenaltyKind::SoftHyphen,
                    // A doubled or joined consonant reads better on the line it began.
                    penalty: self.config.soft_hyphen_penalty * if point.before_conjunct { 3.0 } else { 1.0 },
                    gap: point.gap * run.size_px,
                }));
            }
            if known > 0 && out.len() > known {
                out.sort_by_key(|o| o.end);
            }
        }
    }
}
