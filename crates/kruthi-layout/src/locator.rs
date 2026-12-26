//! Total-ordered reading [`Locator`], EPUB CFI 1.1 generation/parsing/resolution,
//! and 4-tier resilient [`HighlightAnchor`] resolution.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};
use kruthi_epub::{Block, ChapterDocument};

/// Default number of context characters captured before and after a highlight quote.
pub const DEFAULT_QUOTE_CONTEXT_CHARS: usize = 32;

const FUZZY_MIN_SIMILARITY: f32 = 0.75;

/// Format-agnostic, total-ordered reading position.
///
/// Equality, ordering, and hashing are keyed strictly on `(chapter_index, char_offset)`
/// so two locators pointing to the same reading position are equal regardless of whether
/// `cfi` or `href` metadata is populated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Locator {
    pub chapter_index: usize,
    pub char_offset: usize,
    pub cfi: Option<String>,
    pub href: Option<String>,
}

impl Locator {
    /// Create a minimal [`Locator`] without optional CFI or href metadata.
    pub fn new(chapter_index: usize, char_offset: usize) -> Self {
        Self {
            chapter_index,
            char_offset,
            cfi: None,
            href: None,
        }
    }

    /// Create a [`Locator`] from a parsed [`ChapterDocument`] and Unicode scalar offset,
    /// populating `href` and a canonical EPUB CFI.
    pub fn from_chapter(doc: &ChapterDocument, char_offset: usize) -> Self {
        let clamped = char_offset.min(doc.total_chars);
        Self {
            chapter_index: doc.spine_index,
            char_offset: clamped,
            cfi: Some(generate_cfi(doc, clamped)),
            href: Some(doc.href.clone()),
        }
    }

    /// Compare all four fields including optional `cfi` and `href`.
    pub fn exact_eq(&self, other: &Self) -> bool {
        self.chapter_index == other.chapter_index
            && self.char_offset == other.char_offset
            && self.cfi == other.cfi
            && self.href == other.href
    }
}

impl PartialEq for Locator {
    fn eq(&self, other: &Self) -> bool {
        self.chapter_index == other.chapter_index && self.char_offset == other.char_offset
    }
}

impl Eq for Locator {}

impl PartialOrd for Locator {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Locator {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.chapter_index, self.char_offset).cmp(&(other.chapter_index, other.char_offset))
    }
}

impl Hash for Locator {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.chapter_index.hash(state);
        self.char_offset.hash(state);
    }
}

// ---------------------------------------------------------------------------
// EPUB CFI 1.1 Generation, Parsing, and Resolution
// ---------------------------------------------------------------------------

/// A single element step inside a parsed EPUB CFI document path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CfiStep {
    /// 0-based child element index (`(even_step / 2) - 1`).
    pub index: usize,
    /// Optional unescaped `[id]` assertion.
    pub id: Option<String>,
}

/// Parsed representation of an EPUB CFI point locator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCfi {
    pub spine_index: usize,
    pub block_path: Vec<CfiStep>,
    pub text_node_step: Option<usize>,
    pub char_offset: usize,
}

/// Error returned when parsing or resolving an EPUB CFI string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CfiError {
    MissingWrapper,
    MissingIndirection,
    InvalidPackagePath,
    InvalidStep(String),
    InvalidCharOffset(String),
    UnclosedAssertion,
    Unresolvable,
}

impl fmt::Display for CfiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingWrapper => write!(f, "CFI must be wrapped in epubcfi(...)"),
            Self::MissingIndirection => write!(f, "CFI missing '!' indirection step"),
            Self::InvalidPackagePath => write!(f, "CFI package path must start with /6/{{even}}"),
            Self::InvalidStep(s) => write!(f, "invalid CFI step: {s}"),
            Self::InvalidCharOffset(s) => write!(f, "invalid CFI char offset: {s}"),
            Self::UnclosedAssertion => write!(f, "unclosed '[' ID assertion in CFI"),
            Self::Unresolvable => write!(f, "CFI does not resolve in target chapter"),
        }
    }
}

impl std::error::Error for CfiError {}

/// Escape CFI special characters inside an `[id]` assertion with a leading `^`.
fn escape_cfi_id(id: &str) -> String {
    let mut out = String::with_capacity(id.len());
    for ch in id.chars() {
        if matches!(ch, '^' | '[' | ']' | '(' | ')' | ',' | ';' | '=') {
            out.push('^');
        }
        out.push(ch);
    }
    out
}

/// Generate a canonical EPUB CFI 1.1 point locator for `char_offset` in `doc`.
pub fn generate_cfi(doc: &ChapterDocument, char_offset: usize) -> String {
    let spine_step = (doc.spine_index + 1) * 2;
    let target = char_offset.min(doc.total_chars);

    if doc.blocks.is_empty() {
        return format!("epubcfi(/6/{spine_step}!/4/1:0)");
    }

    let mut path: Vec<(usize, Option<&str>)> = Vec::new();
    let local_offset = find_block_path(&doc.blocks, target, &mut path);

    let mut cfi = format!("epubcfi(/6/{spine_step}!/4");
    for (idx, id) in path {
        let step = (idx + 1) * 2;
        cfi.push('/');
        cfi.push_str(&step.to_string());
        if let Some(id_str) = id {
            if !id_str.is_empty() {
                cfi.push('[');
                cfi.push_str(&escape_cfi_id(id_str));
                cfi.push(']');
            }
        }
    }
    cfi.push_str("/1:");
    cfi.push_str(&local_offset.to_string());
    cfi.push(')');
    cfi
}

const MAX_BLOCK_DEPTH: usize = 128;

fn find_block_path<'a>(
    mut blocks: &'a [Block],
    target: usize,
    path: &mut Vec<(usize, Option<&'a str>)>,
) -> usize {
    for _ in 0..MAX_BLOCK_DEPTH {
        if blocks.is_empty() {
            return 0;
        }

        // Prefer an exact containing block; if on a separator or past the end, pick the nearest preceding block.
        let mut chosen_idx = 0_usize;
        let mut found = false;

        for (idx, b) in blocks.iter().enumerate() {
            let end = b.char_offset + b.char_len;
            if b.char_offset <= target
                && (target < end || (b.char_len == 0 && target == b.char_offset))
            {
                chosen_idx = idx;
                found = true;
                break;
            }
        }

        if !found {
            // Find last block whose start <= target.
            for (idx, b) in blocks.iter().enumerate() {
                if b.char_offset <= target {
                    chosen_idx = idx;
                } else {
                    break;
                }
            }
        }

        let block = &blocks[chosen_idx];
        path.push((chosen_idx, block.id.as_deref()));

        if !block.children.is_empty() {
            blocks = &block.children;
        } else {
            return target.saturating_sub(block.char_offset).min(block.char_len);
        }
    }
    0
}

/// Parse a raw `/step[id]` sequence, returning `(step_number, optional_id)` pairs.
fn parse_step_sequence(input: &str) -> Result<Vec<(usize, Option<String>)>, CfiError> {
    let mut steps = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0_usize;

    while i < bytes.len() {
        if bytes[i] != b'/' {
            return Err(CfiError::InvalidStep(input[i..].to_string()));
        }
        i += 1;
        let num_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == num_start {
            return Err(CfiError::InvalidStep(input[num_start..].to_string()));
        }
        let step_num: usize = input[num_start..i]
            .parse()
            .map_err(|_| CfiError::InvalidStep(input[num_start..i].to_string()))?;

        // Parse optional `[id]` assertion(s).
        let mut id: Option<String> = None;
        while i < bytes.len() && bytes[i] == b'[' {
            i += 1;
            let mut raw_id = String::new();
            let mut seen_param = false;
            let mut closed = false;
            let chars_slice = &input[i..];
            let mut iter = chars_slice.char_indices();
            while let Some((rel, ch)) = iter.next() {
                if ch == '^' {
                    if let Some((_, escaped)) = iter.next() {
                        if !seen_param {
                            raw_id.push(escaped);
                        }
                    } else {
                        return Err(CfiError::UnclosedAssertion);
                    }
                } else if ch == ']' {
                    i += rel + 1;
                    closed = true;
                    break;
                } else if ch == ';' {
                    // Unescaped ';' starts CFI parameters (e.g. `;s=a`); stop accumulating ID.
                    seen_param = true;
                } else if !seen_param {
                    raw_id.push(ch);
                }
            }
            if !closed {
                return Err(CfiError::UnclosedAssertion);
            }
            if id.is_none() && !raw_id.is_empty() {
                id = Some(raw_id);
            }
        }

        steps.push((step_num, id));
    }

    Ok(steps)
}

/// Find the first top-level occurrence of `needle` byte outside `[...]` assertions (respecting `^` escapes).
fn find_outside_brackets(s: &str, needle: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut in_bracket = false;
    let mut i = 0_usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_bracket {
            if b == b'^' {
                i += 2;
                continue;
            }
            if b == b']' {
                in_bracket = false;
            }
        } else if b == b'[' {
            in_bracket = true;
        } else if b == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Parse an EPUB CFI string into a [`ParsedCfi`].
pub fn parse_cfi(cfi: &str) -> Result<ParsedCfi, CfiError> {
    let inner = cfi
        .strip_prefix("epubcfi(")
        .and_then(|s| s.strip_suffix(')'))
        .ok_or(CfiError::MissingWrapper)?;

    let bang_pos = find_outside_brackets(inner, b'!').ok_or(CfiError::MissingIndirection)?;
    let pkg_part = &inner[..bang_pos];
    let doc_part_raw = &inner[bang_pos + 1..];

    // Package path: must be `/6/{even_spine_step}`.
    let pkg_steps = parse_step_sequence(pkg_part)?;
    if pkg_steps.len() < 2 || pkg_steps[0].0 != 6 {
        return Err(CfiError::InvalidPackagePath);
    }
    let spine_step = pkg_steps[1].0;
    if spine_step < 2 || spine_step % 2 != 0 {
        return Err(CfiError::InvalidPackagePath);
    }
    let spine_index = (spine_step / 2) - 1;

    // Handle range CFI gracefully by combining parent path + start sub-path.
    let doc_part_owned: String;
    let doc_part = if let Some(comma1) = find_outside_brackets(doc_part_raw, b',') {
        let parent = &doc_part_raw[..comma1];
        let rest = &doc_part_raw[comma1 + 1..];
        let start_sub = if let Some(comma2) = find_outside_brackets(rest, b',') {
            &rest[..comma2]
        } else {
            rest
        };
        doc_part_owned = format!("{parent}{start_sub}");
        doc_part_owned.as_str()
    } else {
        doc_part_raw
    };

    // Split optional trailing `:char_offset` outside `[...]` assertions.
    let (steps_str, char_offset) = if let Some(colon_pos) = find_outside_brackets(doc_part, b':') {
        let off_raw = &doc_part[colon_pos + 1..];
        let num_end = off_raw
            .bytes()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if num_end == 0 {
            return Err(CfiError::InvalidCharOffset(off_raw.to_string()));
        }
        let offset: usize = off_raw[..num_end]
            .parse()
            .map_err(|_| CfiError::InvalidCharOffset(off_raw.to_string()))?;

        // Validate any trailing `[...]` assertions after the offset digits (e.g. `:12[;s=a]`).
        let mut rest = &off_raw[num_end..];
        while !rest.is_empty() {
            if !rest.starts_with('[') {
                return Err(CfiError::InvalidCharOffset(off_raw.to_string()));
            }
            let after_open = &rest[1..];
            let mut iter = after_open.char_indices();
            let mut closed_at = None;
            while let Some((rel, ch)) = iter.next() {
                if ch == '^' {
                    if iter.next().is_none() {
                        return Err(CfiError::UnclosedAssertion);
                    }
                } else if ch == ']' {
                    closed_at = Some(rel + 1);
                    break;
                }
            }
            let consumed = closed_at.ok_or(CfiError::UnclosedAssertion)?;
            rest = &after_open[consumed..];
        }

        (&doc_part[..colon_pos], offset)
    } else {
        (doc_part, 0)
    };

    let raw_steps = parse_step_sequence(steps_str)?;
    if raw_steps.is_empty() || raw_steps[0].0 != 4 {
        return Err(CfiError::InvalidStep(
            "document path must start with /4 (<body>)".to_string(),
        ));
    }

    let mut block_path = Vec::new();
    let mut text_node_step = None;

    for (idx, (step_num, id)) in raw_steps[1..].iter().enumerate() {
        let is_last = idx + 1 == raw_steps.len() - 1;
        if *step_num == 0 {
            return Err(CfiError::InvalidStep("0".to_string()));
        }
        if step_num % 2 == 0 {
            block_path.push(CfiStep {
                index: (step_num / 2) - 1,
                id: id.clone(),
            });
        } else if is_last {
            text_node_step = Some(*step_num);
        } else {
            return Err(CfiError::InvalidStep(step_num.to_string()));
        }
    }

    Ok(ParsedCfi {
        spine_index,
        block_path,
        text_node_step,
        char_offset,
    })
}

/// Resolve a [`ParsedCfi`] against `doc`, returning the chapter-level `char_offset`.
///
/// Uses `[id]` assertions to recover cleanly if sibling element indices shifted.
pub fn resolve_parsed_cfi(parsed: &ParsedCfi, doc: &ChapterDocument) -> Option<usize> {
    if parsed.spine_index != doc.spine_index {
        return None;
    }
    if parsed.block_path.is_empty() {
        return Some(parsed.char_offset.min(doc.total_chars));
    }

    let mut current_blocks: &[Block] = &doc.blocks;
    let mut chosen: Option<&Block> = None;

    for (depth, step) in parsed.block_path.iter().enumerate() {
        let found = if let Some(b) = current_blocks.get(step.index) {
            if step.id.is_none() || b.id.as_deref() == step.id.as_deref() {
                Some(b)
            } else if let Some(ref target_id) = step.id {
                current_blocks
                    .iter()
                    .find(|cand| cand.id.as_deref() == Some(target_id.as_str()))
                    .or_else(|| {
                        if depth == 0 {
                            find_block_by_id_dfs(&doc.blocks, target_id)
                        } else {
                            None
                        }
                    })
            } else {
                Some(b)
            }
        } else if let Some(ref target_id) = step.id {
            current_blocks
                .iter()
                .find(|cand| cand.id.as_deref() == Some(target_id.as_str()))
                .or_else(|| {
                    if depth == 0 {
                        find_block_by_id_dfs(&doc.blocks, target_id)
                    } else {
                        None
                    }
                })
        } else {
            None
        };

        let block = found?;
        chosen = Some(block);
        current_blocks = &block.children;
    }

    let block = chosen?;
    Some((block.char_offset + parsed.char_offset.min(block.char_len)).min(doc.total_chars))
}

fn find_block_by_id_dfs<'a>(blocks: &'a [Block], target_id: &str) -> Option<&'a Block> {
    let mut stack: Vec<(&'a Block, usize)> = blocks.iter().rev().map(|b| (b, 0)).collect();
    while let Some((b, depth)) = stack.pop() {
        if b.id.as_deref() == Some(target_id) {
            return Some(b);
        }
        if depth + 1 < MAX_BLOCK_DEPTH {
            for child in b.children.iter().rev() {
                stack.push((child, depth + 1));
            }
        }
    }
    None
}

/// Parse and resolve an EPUB CFI string against `doc`.
pub fn resolve_cfi(cfi: &str, doc: &ChapterDocument) -> Result<usize, CfiError> {
    let parsed = parse_cfi(cfi)?;
    resolve_parsed_cfi(&parsed, doc).ok_or(CfiError::Unresolvable)
}

// ---------------------------------------------------------------------------
// TextQuoteSelector, HighlightAnchor, and 4-Tier resolve_anchor
// ---------------------------------------------------------------------------

/// W3C Web Annotation–style text quote selector with surrounding context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextQuoteSelector {
    pub prefix: String,
    pub exact: String,
    pub suffix: String,
}

/// Resilient highlight anchor combining exact offsets, EPUB CFIs, and a text quote selector.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightAnchor {
    pub start: Locator,
    pub end: Locator,
    pub quote: TextQuoteSelector,
}

impl HighlightAnchor {
    /// Construct a [`HighlightAnchor`] for the half-open char range `[start_char..end_char)`
    /// using [`DEFAULT_QUOTE_CONTEXT_CHARS`] characters of prefix/suffix context.
    pub fn from_char_range(
        doc: &ChapterDocument,
        start_char: usize,
        end_char: usize,
    ) -> Option<Self> {
        Self::from_char_range_with_context(doc, start_char, end_char, DEFAULT_QUOTE_CONTEXT_CHARS)
    }

    /// Construct a [`HighlightAnchor`] with a custom prefix/suffix context length.
    pub fn from_char_range_with_context(
        doc: &ChapterDocument,
        start_char: usize,
        end_char: usize,
        context_chars: usize,
    ) -> Option<Self> {
        if start_char >= end_char || end_char > doc.total_chars {
            return None;
        }
        let prefix_start = start_char.saturating_sub(context_chars);
        let suffix_end = end_char.saturating_add(context_chars).min(doc.total_chars);

        let (pb0, pb1) = char_range_to_byte_range(&doc.plain_text, prefix_start, start_char)?;
        let (eb0, eb1) = char_range_to_byte_range(&doc.plain_text, start_char, end_char)?;
        let (sb0, sb1) = char_range_to_byte_range(&doc.plain_text, end_char, suffix_end)?;

        Some(Self {
            start: Locator::from_chapter(doc, start_char),
            end: Locator::from_chapter(doc, end_char),
            quote: TextQuoteSelector {
                prefix: doc.plain_text[pb0..pb1].to_string(),
                exact: doc.plain_text[eb0..eb1].to_string(),
                suffix: doc.plain_text[sb0..sb1].to_string(),
            },
        })
    }
}

/// How much of the text next to a quote must match for a short quote to be trusted.
pub const CONTEXT_CHARS: usize = 16;

impl HighlightAnchor {
    pub fn has_context(&self) -> bool {
        !self.quote.prefix.is_empty() || !self.quote.suffix.is_empty()
    }

    /// Whether the text around the range is what the anchor remembers.
    ///
    /// A full-length match on one side is enough. Less text was recorded only if the quote
    /// is near the edge of its chapter, and a character or two proves nothing. Then both
    /// sides must match, and a short side must be at the edge of the chapter again.
    pub fn context_matches(&self, doc: &ChapterDocument, start_char: usize, end_char: usize) -> bool {
        let text = &doc.plain_text;
        let Some((start, end)) = char_range_to_byte_range(text, start_char, end_char) else { return false };
        let prefix = side_matches(self.quote.prefix.chars().rev(), text[..start].chars().rev());
        let suffix = side_matches(self.quote.suffix.chars(), text[end..].chars());
        prefix == SideMatch::Full
            || suffix == SideMatch::Full
            || (self.has_context() && prefix == SideMatch::ToEdge && suffix == SideMatch::ToEdge)
    }

    /// Whether the words are at this place, with the same text around them. The same words
    /// can stand there by chance in another edition, such as "The" or a refrain.
    pub fn is_at(&self, doc: &ChapterDocument, start_char: usize, end_char: usize) -> bool {
        start_char < end_char
            && end_char <= doc.total_chars
            && char_range_to_byte_range(&doc.plain_text, start_char, end_char)
                .is_some_and(|(start, end)| doc.plain_text[start..end] == self.quote.exact)
            && self.whole_context_matches(doc, start_char, end_char)
    }

    /// Whether everything that is remembered of the text on both sides is there. Verses with
    /// the same refrain often have some of the text around it in common.
    fn whole_context_matches(&self, doc: &ChapterDocument, start_char: usize, end_char: usize) -> bool {
        char_range_to_byte_range(&doc.plain_text, start_char, end_char).is_some_and(|(start, end)| {
            doc.plain_text[..start].ends_with(&self.quote.prefix) && doc.plain_text[end..].starts_with(&self.quote.suffix)
        })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum SideMatch {
    /// At least [`CONTEXT_CHARS`] agree.
    Full,
    /// Everything up to the edge of the chapter agrees, but that is not much.
    ToEdge,
    No,
}

/// Compare remembered text with the text that is there, reading away from the quote.
fn side_matches(remembered: impl Iterator<Item = char>, mut actual: impl Iterator<Item = char>) -> SideMatch {
    let mut matched = 0;
    for expected in remembered.take(CONTEXT_CHARS) {
        if actual.next() != Some(expected) {
            return SideMatch::No;
        }
        matched += 1;
    }
    if matched == CONTEXT_CHARS {
        SideMatch::Full
    } else if actual.next().is_none() {
        SideMatch::ToEdge
    } else {
        SideMatch::No
    }
}

/// Which tier of the 4-tier anchoring cascade resolved a [`HighlightAnchor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ResolutionTier {
    ExactOffset,
    Cfi,
    TextQuote,
    Fuzzy,
}

/// Outcome of resolving a [`HighlightAnchor`] against a [`ChapterDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnchorResolution {
    Resolved {
        start_char: usize,
        end_char: usize,
        tier: ResolutionTier,
        confidence: f32,
    },
    Unresolved,
}

impl AnchorResolution {
    pub fn is_resolved(&self) -> bool {
        matches!(self, Self::Resolved { .. })
    }

    pub fn char_range(&self) -> Option<(usize, usize)> {
        match *self {
            Self::Resolved {
                start_char,
                end_char,
                ..
            } => Some((start_char, end_char)),
            Self::Unresolved => None,
        }
    }

    pub fn tier(&self) -> Option<ResolutionTier> {
        match *self {
            Self::Resolved { tier, .. } => Some(tier),
            Self::Unresolved => None,
        }
    }
}

/// Resolve a [`HighlightAnchor`] against `doc` using the 4-tier cascade:
/// 1. `ExactOffset` (if [`HighlightAnchor::is_at`] that place)
/// 2. `Cfi` (EPUB CFI with `[id]` assertion resilience, verified in the same way)
/// 3. `TextQuote` (exact match disambiguated by `prefix`/`suffix` + proximity)
/// 4. `Fuzzy` (Stage 4a normalized exact match -> Stage 4b trigram-filtered banded Levenshtein)
pub fn resolve_anchor(anchor: &HighlightAnchor, doc: &ChapterDocument) -> AnchorResolution {
    if anchor.quote.exact.is_empty() || doc.plain_text.is_empty() {
        return AnchorResolution::Unresolved;
    }

    // Tier 1: ExactOffset
    if anchor.start.chapter_index == doc.spine_index
        && anchor.end.chapter_index == doc.spine_index
        && anchor.is_at(doc, anchor.start.char_offset, anchor.end.char_offset)
    {
        return AnchorResolution::Resolved {
            start_char: anchor.start.char_offset,
            end_char: anchor.end.char_offset,
            tier: ResolutionTier::ExactOffset,
            confidence: 1.0,
        };
    }

    // Tier 2: EPUB CFI
    if let Some(ref start_cfi) = anchor.start.cfi {
        if let Ok(cfi_start) = resolve_cfi(start_cfi, doc) {
            let exact_chars = anchor.quote.exact.chars().count();
            let cfi_end = anchor
                .end
                .cfi
                .as_deref()
                .and_then(|c| resolve_cfi(c, doc).ok())
                .filter(|&e| e > cfi_start && e <= doc.total_chars)
                .unwrap_or_else(|| (cfi_start + exact_chars).min(doc.total_chars));

            // The end can have shifted slightly, so also try the length of the quote.
            let alt_end = (cfi_start + exact_chars).min(doc.total_chars);
            if let Some(end_char) = [cfi_end, alt_end].into_iter().find(|&end| anchor.is_at(doc, cfi_start, end)) {
                return AnchorResolution::Resolved {
                    start_char: cfi_start,
                    end_char,
                    tier: ResolutionTier::Cfi,
                    confidence: 1.0,
                };
            }
        }
    }

    // Tier 3: Context-disambiguated TextQuote
    if let Some(res) = resolve_tier3_text_quote(anchor, doc) {
        return res;
    }

    // Tier 4: Fuzzy fallback (Stage 4a normalized exact -> Stage 4b trigram-filtered banded Levenshtein)
    if let Some(res) = resolve_tier4_fuzzy(anchor, doc) {
        return res;
    }

    AnchorResolution::Unresolved
}

/// Maximum number of prefix/suffix characters compared when disambiguating
/// TextQuote and Fuzzy anchor matches. Bounds per-occurrence context scoring to O(1).
const MAX_CONTEXT_CHARS: usize = 256;

/// Returns the suffix of `s` containing at most `max_chars` Unicode scalar values,
/// along with its exact character count.
fn tail_chars_with_count(s: &str, max_chars: usize) -> (&str, usize) {
    if s.is_empty() || max_chars == 0 {
        return ("", 0);
    }
    let mut count = 0_usize;
    let mut start_byte = s.len();
    for (byte_idx, _) in s.char_indices().rev() {
        start_byte = byte_idx;
        count += 1;
        if count == max_chars {
            break;
        }
    }
    (&s[start_byte..], count)
}

/// Returns the prefix of `s` containing at most `max_chars` Unicode scalar values,
/// along with its exact character count.
fn head_chars_with_count(s: &str, max_chars: usize) -> (&str, usize) {
    if s.is_empty() || max_chars == 0 {
        return ("", 0);
    }
    let mut count = 0_usize;
    let mut end_byte = 0_usize;
    for (byte_idx, ch) in s.char_indices() {
        end_byte = byte_idx + ch.len_utf8();
        count += 1;
        if count == max_chars {
            break;
        }
    }
    (&s[..end_byte], count)
}

fn resolve_tier3_text_quote(
    anchor: &HighlightAnchor,
    doc: &ChapterDocument,
) -> Option<AnchorResolution> {
    let exact_chars = anchor.quote.exact.chars().count();
    let (prefix_slice, prefix_chars) =
        tail_chars_with_count(&anchor.quote.prefix, MAX_CONTEXT_CHARS);
    let (suffix_slice, suffix_chars) =
        head_chars_with_count(&anchor.quote.suffix, MAX_CONTEXT_CHARS);
    let mut match_count = 0_usize;
    let mut best: Option<(usize, usize, f32, usize)> = None;
    let mut prev_byte = 0_usize;
    let mut prev_char = 0_usize;

    for (b_start, m) in doc.plain_text.match_indices(&anchor.quote.exact) {
        let b_end = b_start + m.len();
        match_count += 1;
        prev_char += doc.plain_text[prev_byte..b_start].chars().count();
        prev_byte = b_start;
        let start_char = prev_char;
        let end_char = start_char + exact_chars;
        let ctx_score = score_context(
            &doc.plain_text[..b_start],
            &doc.plain_text[b_end..],
            prefix_slice,
            prefix_chars,
            suffix_slice,
            suffix_chars,
        );
        let dist = start_char.abs_diff(anchor.start.char_offset);

        let is_better = match best {
            None => true,
            Some((_, _, best_score, best_dist)) => {
                ctx_score > best_score + 1e-4
                    || ((ctx_score - best_score).abs() <= 1e-4 && dist < best_dist)
            }
        };
        if is_better {
            best = Some((start_char, end_char, ctx_score, dist));
        }
    }

    let (start_char, end_char, ctx_score, _) = best?;
    let confidence = if match_count == 1 {
        if ctx_score >= 0.99 { 1.0 } else { 0.95 }
    } else {
        (0.75 + 0.25 * ctx_score).min(1.0)
    };
    Some(AnchorResolution::Resolved {
        start_char,
        end_char,
        tier: ResolutionTier::TextQuote,
        confidence,
    })
}

fn score_context(
    before: &str,
    after: &str,
    prefix: &str,
    prefix_chars: usize,
    suffix: &str,
    suffix_chars: usize,
) -> f32 {
    let has_pre = prefix_chars > 0;
    let has_suf = suffix_chars > 0;
    if !has_pre && !has_suf {
        return 0.0;
    }

    let pre_score = if has_pre {
        if before.ends_with(prefix) {
            1.0
        } else {
            let matched = prefix
                .chars()
                .rev()
                .zip(before.chars().rev())
                .filter(|(a, b)| a == b)
                .count();
            matched as f32 / prefix_chars as f32
        }
    } else {
        0.0
    };

    let suf_score = if has_suf {
        if after.starts_with(suffix) {
            1.0
        } else {
            let matched = suffix
                .chars()
                .zip(after.chars())
                .filter(|(a, b)| a == b)
                .count();
            matched as f32 / suffix_chars as f32
        }
    } else {
        0.0
    };

    match (has_pre, has_suf) {
        (true, true) => 0.5 * (pre_score + suf_score),
        (true, false) => pre_score,
        (false, true) => suf_score,
        (false, false) => 0.0,
    }
}

struct NormalizedText {
    text: String,
    chars: Vec<char>,
    /// Maps each char index in `chars` back to its original char offset in source text.
    norm_to_orig: Vec<usize>,
    /// Original total char count (used for end-of-range back-mapping).
    orig_total_chars: usize,
}

fn normalize_with_map(src: &str) -> NormalizedText {
    let mut text = String::with_capacity(src.len());
    let mut chars = Vec::with_capacity(src.len());
    let mut norm_to_orig = Vec::with_capacity(src.len());
    let mut prev_space = false;
    let mut orig_idx = 0_usize;

    for ch in src.chars() {
        if ch.is_whitespace() {
            if !prev_space && !chars.is_empty() {
                text.push(' ');
                chars.push(' ');
                norm_to_orig.push(orig_idx);
                prev_space = true;
            }
        } else {
            prev_space = false;
            let mapped = match ch {
                '\u{2018}' | '\u{2019}' | '\u{201A}' => '\'',
                '\u{201C}' | '\u{201D}' | '\u{201E}' => '"',
                '\u{2013}' | '\u{2014}' => '-',
                _ => ch,
            };
            for lc in mapped.to_lowercase() {
                text.push(lc);
                chars.push(lc);
                norm_to_orig.push(orig_idx);
            }
        }
        orig_idx += 1;
    }

    // Trim trailing normalized space if any.
    if chars.last() == Some(&' ') {
        text.pop();
        chars.pop();
        norm_to_orig.pop();
    }

    NormalizedText {
        text,
        chars,
        norm_to_orig,
        orig_total_chars: orig_idx,
    }
}

fn norm_span_to_orig_span(norm: &NormalizedText, norm_start: usize, norm_end: usize) -> (usize, usize) {
    if norm.norm_to_orig.is_empty() || norm_start >= norm_end || norm_start >= norm.norm_to_orig.len()
    {
        return (0, 0);
    }
    let orig_start = norm.norm_to_orig[norm_start];
    let last_idx = (norm_end - 1).min(norm.norm_to_orig.len() - 1);
    let orig_end = (norm.norm_to_orig[last_idx] + 1).min(norm.orig_total_chars);
    (orig_start, orig_end)
}

fn resolve_tier4_fuzzy(
    anchor: &HighlightAnchor,
    doc: &ChapterDocument,
) -> Option<AnchorResolution> {
    let doc_norm = normalize_with_map(&doc.plain_text);
    let exact_norm = normalize_with_map(&anchor.quote.exact);
    if exact_norm.chars.is_empty() || doc_norm.chars.is_empty() {
        return None;
    }

    let prefix_norm = normalize_with_map(&anchor.quote.prefix);
    let suffix_norm = normalize_with_map(&anchor.quote.suffix);

    let (prefix_slice, prefix_chars) = tail_chars_with_count(&prefix_norm.text, MAX_CONTEXT_CHARS);
    let (suffix_slice, suffix_chars) = head_chars_with_count(&suffix_norm.text, MAX_CONTEXT_CHARS);

    // Stage 4a: Normalized exact match.
    let mut best: Option<(usize, usize, f32, usize)> = None;
    let mut prev_byte = 0_usize;
    let mut prev_char = 0_usize;
    for (b_start, m) in doc_norm.text.match_indices(&exact_norm.text) {
        let b_end = b_start + m.len();
        prev_char += doc_norm.text[prev_byte..b_start].chars().count();
        prev_byte = b_start;
        let n_start = prev_char;
        let n_end = n_start + exact_norm.chars.len();
        let (orig_start, orig_end) = norm_span_to_orig_span(&doc_norm, n_start, n_end);
        let ctx_score = score_context(
            &doc_norm.text[..b_start],
            &doc_norm.text[b_end..],
            prefix_slice,
            prefix_chars,
            suffix_slice,
            suffix_chars,
        );
        let dist = orig_start.abs_diff(anchor.start.char_offset);
        let is_better = match best {
            None => true,
            Some((_, _, best_score, best_dist)) => {
                ctx_score > best_score + 1e-4
                    || ((ctx_score - best_score).abs() <= 1e-4 && dist < best_dist)
            }
        };
        if is_better {
            best = Some((orig_start, orig_end, ctx_score, dist));
        }
    }
    if let Some((start_char, end_char, _, _)) = best {
        return Some(AnchorResolution::Resolved {
            start_char,
            end_char,
            tier: ResolutionTier::Fuzzy,
            confidence: 0.85,
        });
    }

    // Stage 4b: Trigram-filtered banded Levenshtein for typos / minor edits.
    const MAX_OFFSETS_PER_TRIGRAM: usize = 4;
    const MAX_FUZZY_CANDIDATES: usize = 64;
    const MAX_FUZZY_QUERY_CHARS: usize = 2048;

    let q_len = exact_norm.chars.len();
    let d_len = doc_norm.chars.len();
    if !(4..=MAX_FUZZY_QUERY_CHARS).contains(&q_len) || d_len < 3 {
        return None;
    }

    let max_edits = (q_len / 4).clamp(1, 16);

    // Collect candidate start positions in doc_norm.chars using trigrams from exact_norm.
    // Cap offsets per trigram so highly repetitive quotes/documents cannot explode candidate counts.
    let mut query_trigrams: HashMap<[char; 3], Vec<usize>> = HashMap::new();
    for i in 0..=q_len.saturating_sub(3) {
        let tri = [
            exact_norm.chars[i],
            exact_norm.chars[i + 1],
            exact_norm.chars[i + 2],
        ];
        let offsets = query_trigrams.entry(tri).or_default();
        if offsets.len() < MAX_OFFSETS_PER_TRIGRAM {
            offsets.push(i);
        }
    }

    let stride = (max_edits / 2).max(1);
    let num_buckets = (d_len / stride) + 1;
    let mut bucket_hits: Vec<u32> = vec![0; num_buckets];
    for pos in 0..=d_len.saturating_sub(3) {
        let tri = [
            doc_norm.chars[pos],
            doc_norm.chars[pos + 1],
            doc_norm.chars[pos + 2],
        ];
        if let Some(offsets) = query_trigrams.get(&tri) {
            for &q_off in offsets {
                let cand = pos.saturating_sub(q_off);
                let b = cand / stride;
                bucket_hits[b] = bucket_hits[b].saturating_add(1);
            }
        }
    }

    // Always include a window around anchor.start.char_offset in case edits broke all trigrams on a short quote.
    let approx_norm_pos = doc_norm
        .norm_to_orig
        .partition_point(|&o| o < anchor.start.char_offset)
        .min(d_len.saturating_sub(1));
    let approx_cand = approx_norm_pos.saturating_sub(max_edits);

    let mut ranked: Vec<(u32, usize, usize)> = bucket_hits
        .into_iter()
        .enumerate()
        .filter(|&(_, hits)| hits > 0)
        .map(|(b, hits)| {
            let cand = b * stride;
            (hits, cand.abs_diff(approx_norm_pos), cand)
        })
        .collect();

    // Rank by highest trigram hit frequency first, then proximity to approx_norm_pos.
    if ranked.len() > MAX_FUZZY_CANDIDATES {
        ranked.select_nth_unstable_by(MAX_FUZZY_CANDIDATES, |a, b| {
            b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1))
        });
        ranked.truncate(MAX_FUZZY_CANDIDATES);
    }

    let mut candidates: Vec<usize> = ranked.into_iter().map(|(_, _, cand)| cand).collect();
    candidates.push(approx_cand);
    candidates.sort_unstable();
    candidates.dedup();

    let mut best: Option<(usize, usize, f32, f32, usize)> = None; // (orig_s, orig_e, sim, ctx, dist)
    let mut dp_prev: Vec<usize> = Vec::new();
    let mut dp_curr: Vec<usize> = Vec::new();
    let mut next_min_s = 0_usize;

    for cand_start in candidates {
        // Test slight start shifts within [-max_edits..=max_edits], skipping already-scanned `s`.
        let win_lo = cand_start.saturating_sub(max_edits).max(next_min_s);
        let win_hi = (cand_start + max_edits).min(d_len.saturating_sub(1));
        if win_lo > win_hi {
            continue;
        }
        next_min_s = win_hi + 1;

        for s in win_lo..=win_hi {
            let min_end = (s + q_len.saturating_sub(max_edits)).min(d_len);
            let max_end = (s + q_len + max_edits).min(d_len);
            if min_end >= max_end && min_end == s {
                continue;
            }
            if let Some((end_pos, edits)) = best_banded_levenshtein_end(
                &exact_norm.chars,
                &doc_norm.chars[s..max_end],
                max_edits,
                &mut dp_prev,
                &mut dp_curr,
            ) {
                let n_end = s + end_pos;
                if n_end <= s {
                    continue;
                }
                let similarity = 1.0 - (edits as f32 / q_len as f32);
                if similarity < FUZZY_MIN_SIMILARITY {
                    continue;
                }
                let (orig_start, orig_end) = norm_span_to_orig_span(&doc_norm, s, n_end);
                let dist = orig_start.abs_diff(anchor.start.char_offset);
                let prefix_chars_slice = &prefix_norm.chars
                    [prefix_norm.chars.len().saturating_sub(MAX_CONTEXT_CHARS)..];
                let suffix_chars_slice =
                    &suffix_norm.chars[..suffix_norm.chars.len().min(MAX_CONTEXT_CHARS)];
                let ctx_score = score_char_slice_context(
                    &doc_norm.chars[..s],
                    &doc_norm.chars[n_end..],
                    prefix_chars_slice,
                    suffix_chars_slice,
                );

                let is_better = match best {
                    None => true,
                    Some((_, _, best_sim, best_ctx, best_dist)) => {
                        similarity > best_sim + 1e-4
                            || ((similarity - best_sim).abs() <= 1e-4
                                && (ctx_score > best_ctx + 1e-4
                                    || ((ctx_score - best_ctx).abs() <= 1e-4 && dist < best_dist)))
                    }
                };
                if is_better {
                    best = Some((orig_start, orig_end, similarity, ctx_score, dist));
                }
            }
        }
    }

    let (start_char, end_char, similarity, _, _) = best?;
    Some(AnchorResolution::Resolved {
        start_char,
        end_char,
        tier: ResolutionTier::Fuzzy,
        confidence: similarity,
    })
}

/// Banded Levenshtein distance between `query` and all prefixes of `window` within `max_edits`.
/// Returns `Some((best_prefix_len, min_edits))` if any prefix is within `max_edits`.
fn best_banded_levenshtein_end(
    query: &[char],
    window: &[char],
    max_edits: usize,
    prev: &mut Vec<usize>,
    curr: &mut Vec<usize>,
) -> Option<(usize, usize)> {
    let m = query.len();
    let n = window.len();
    if m == 0 || n == 0 {
        return None;
    }

    let inf = max_edits + 1;
    prev.clear();
    prev.resize(n + 1, inf);
    curr.clear();
    curr.resize(n + 1, inf);

    for (j, slot) in prev.iter_mut().enumerate().take(max_edits.min(n) + 1) {
        *slot = j;
    }

    for i in 1..=m {
        let j_lo = i.saturating_sub(max_edits).max(1);
        let j_hi = (i + max_edits).min(n);

        // Reset band + border cells.
        for slot in curr.iter_mut().take(j_hi + 1).skip(j_lo.saturating_sub(1)) {
            *slot = inf;
        }
        if i <= max_edits {
            curr[0] = i;
        }

        let mut row_min = usize::MAX;
        let q_ch = query[i - 1];
        for j in j_lo..=j_hi {
            let cost = usize::from(q_ch != window[j - 1]);
            let sub = prev[j - 1].saturating_add(cost);
            let del = prev[j].saturating_add(1);
            let ins = curr[j - 1].saturating_add(1);
            let val = sub.min(del).min(ins);
            curr[j] = val;
            if val < row_min {
                row_min = val;
            }
        }

        if row_min > max_edits {
            return None;
        }
        std::mem::swap(prev, curr);
    }

    let j_lo = m.saturating_sub(max_edits).max(1);
    let j_hi = (m + max_edits).min(n);
    let mut best_end = None;
    let mut best_dist = inf;
    for (j, &d) in prev.iter().enumerate().take(j_hi + 1).skip(j_lo) {
        if d < best_dist {
            best_dist = d;
            best_end = Some(j);
        }
    }
    best_end.map(|end| (end, best_dist))
}

fn score_char_slice_context(
    before: &[char],
    after: &[char],
    prefix: &[char],
    suffix: &[char],
) -> f32 {
    let has_pre = !prefix.is_empty();
    let has_suf = !suffix.is_empty();
    if !has_pre && !has_suf {
        return 0.0;
    }

    let pre_score = if has_pre {
        let matched = prefix
            .iter()
            .rev()
            .zip(before.iter().rev())
            .filter(|(a, b)| a == b)
            .count();
        matched as f32 / prefix.len() as f32
    } else {
        0.0
    };

    let suf_score = if has_suf {
        let matched = suffix
            .iter()
            .zip(after.iter())
            .filter(|(a, b)| a == b)
            .count();
        matched as f32 / suffix.len() as f32
    } else {
        0.0
    };

    match (has_pre, has_suf) {
        (true, true) => 0.5 * (pre_score + suf_score),
        (true, false) => pre_score,
        (false, true) => suf_score,
        (false, false) => 0.0,
    }
}

#[inline]
fn char_range_to_byte_range(s: &str, start_char: usize, end_char: usize) -> Option<(usize, usize)> {
    if start_char > end_char {
        return None;
    }
    if s.is_ascii() {
        if end_char <= s.len() {
            return Some((start_char, end_char));
        }
        return None;
    }

    if start_char == end_char {
        if start_char == 0 {
            return Some((0, 0));
        }
        let mut idx = 0_usize;
        for (byte_idx, _) in s.char_indices() {
            if idx == start_char {
                return Some((byte_idx, byte_idx));
            }
            idx += 1;
        }
        return if idx == start_char {
            Some((s.len(), s.len()))
        } else {
            None
        };
    }

    let mut b_start = if start_char == 0 { Some(0) } else { None };
    let mut b_end = None;
    let mut idx = 0_usize;

    for (byte_idx, ch) in s.char_indices() {
        if idx == start_char {
            b_start = Some(byte_idx);
        }
        idx += 1;
        if idx == end_char {
            b_end = Some(byte_idx + ch.len_utf8());
            break;
        }
    }

    Some((b_start?, b_end?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn locator_ordering_and_hash_consistency() {
        let a = Locator {
            chapter_index: 2,
            char_offset: 100,
            cfi: Some("epubcfi(/6/6!/4/2/1:100)".to_string()),
            href: Some("ch03.xhtml".to_string()),
        };
        let b = Locator::new(2, 100);
        let c = Locator::new(2, 101);
        let d = Locator::new(3, 0);

        assert_eq!(a, b);
        assert!(!a.exact_eq(&b));
        assert_eq!(a.cmp(&b), Ordering::Equal);
        assert!(b < c);
        assert!(c < d);

        let mut set = HashSet::new();
        set.insert(a);
        assert!(set.contains(&b));
    }

    #[test]
    fn cfi_parse_errors_and_escaping() {
        assert_eq!(parse_cfi(""), Err(CfiError::MissingWrapper));
        assert_eq!(parse_cfi("epubcfi()"), Err(CfiError::MissingIndirection));
        assert_eq!(parse_cfi("/6/2!/4/2/1:0"), Err(CfiError::MissingWrapper));
        assert_eq!(
            parse_cfi("epubcfi(/6/3!/4/2/1:0)"),
            Err(CfiError::InvalidPackagePath)
        );
        assert!(matches!(
            parse_cfi("epubcfi(/6/2!/4/2/1:abc)"),
            Err(CfiError::InvalidCharOffset(_))
        ));
        assert_eq!(
            parse_cfi("epubcfi(/6/2!/4/2[unclosed/1:0)"),
            Err(CfiError::UnclosedAssertion)
        );

        // Escaped brackets in ID assertion
        let escaped = escape_cfi_id("sec[1]^a");
        assert_eq!(escaped, "sec^[1^]^^a");
        let parsed = parse_cfi(&format!("epubcfi(/6/4!/4/2[{escaped}]/1:12)")).unwrap();
        assert_eq!(parsed.spine_index, 1);
        assert_eq!(parsed.block_path[0].id.as_deref(), Some("sec[1]^a"));
        assert_eq!(parsed.char_offset, 12);
    }
}
