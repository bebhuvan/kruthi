//! Spoiler-free book context assembly strictly bounded to the reader's current position.

use std::fmt::Write;

use serde::{Deserialize, Serialize};

use crate::types::{ChatMessage, ChatRequest};

/// Default character budget for assembled book context.
pub const DEFAULT_MAX_CONTEXT_CHARS: usize = 24_000;

/// Canonical reading cursor within a book.
///
/// Total ordering is lexicographical on `(chapter_index, char_offset)`, matching
/// `kruthi-layout::Locator` and `kruthi-store::Locator`.
///
/// Semantics: `char_offset` is a half-open UTF-8 Unicode scalar value (`char`) count
/// `[0, char_offset)` read in `chapter_index`. `char_offset == 0` means 0 characters read
/// in that chapter; the character at index `char_offset` is unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct ReadingPosition {
    pub chapter_index: u32,
    pub char_offset: u32,
}

impl ReadingPosition {
    pub const fn new(chapter_index: u32, char_offset: u32) -> Self {
        Self {
            chapter_index,
            char_offset,
        }
    }
}

/// Controls how [`ContextBuilder`] bounds book content relative to the reader's position.
///
/// Defaults to fail-closed [`SpoilerPolicy::StrictUpTo`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SpoilerPolicy {
    /// Strictly exclude all content past the given [`ReadingPosition`].
    StrictUpTo(ReadingPosition),
    /// Explicit opt-in to include full-book context without spoiler filtering.
    AllowFullBook,
}

impl Default for SpoilerPolicy {
    fn default() -> Self {
        Self::StrictUpTo(ReadingPosition::default())
    }
}

impl SpoilerPolicy {
    pub const fn boundary(self) -> Option<ReadingPosition> {
        match self {
            Self::StrictUpTo(pos) => Some(pos),
            Self::AllowFullBook => None,
        }
    }
}

/// Plain-text chapter input (domain-local POD mirroring `kruthi-epub::SearchDocument`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterContext {
    pub chapter_index: u32,
    pub title: Option<String>,
    pub plain_text: String,
}

/// Full-text search hit input (domain-local POD mirroring `kruthi-store::SearchHit`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHitContext {
    pub chapter_index: u32,
    /// Starting UTF-8 char offset of the snippet within `chapter_index`, if known.
    /// Under [`SpoilerPolicy::StrictUpTo`], `None` in the current chapter is dropped (fail-closed).
    pub char_offset: Option<u32>,
    pub title: Option<String>,
    pub snippet: String,
}

/// User highlight + optional note input (domain-local POD mirroring `kruthi-store::HighlightRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightContext {
    pub start: ReadingPosition,
    pub end: ReadingPosition,
    pub quoted_text: String,
    pub note: Option<String>,
}

/// Assembled, spoiler-audited book context ready to inject into an AI [`ChatRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuiltContext {
    pub system_prompt: String,
    pub context_text: String,
    pub included_chapters: Vec<ChapterContext>,
    pub included_hits: Vec<SearchHitContext>,
    pub included_highlights: Vec<HighlightContext>,
    pub effective_boundary: Option<ReadingPosition>,
    pub excluded_future_chapters: usize,
    pub excluded_future_hits: usize,
    pub excluded_future_highlights: usize,
    pub truncated_chars: usize,
}

impl BuiltContext {
    /// Builds a [`ChatRequest`] combining `system_prompt` + `context_text` as the system message
    /// and `user_prompt` as the user message.
    pub fn build_chat_request(
        &self,
        model: impl Into<String>,
        user_prompt: impl Into<String>,
    ) -> ChatRequest {
        let system_content = if self.context_text.is_empty() {
            self.system_prompt.clone()
        } else {
            format!("{}\n\n{}", self.system_prompt, self.context_text)
        };
        ChatRequest::new(
            model,
            vec![
                ChatMessage::system(system_content),
                ChatMessage::user(user_prompt),
            ],
        )
    }
}

/// Builder that enforces spoiler-free reading-position boundaries and recency-preserving
/// character budgets over book chapters, FTS search hits, and user highlights.
#[derive(Debug, Clone)]
pub struct ContextBuilder {
    book_title: Option<String>,
    book_author: Option<String>,
    policy: SpoilerPolicy,
    max_context_chars: usize,
    chapters: Vec<ChapterContext>,
    search_hits: Vec<SearchHitContext>,
    highlights: Vec<HighlightContext>,
}

impl ContextBuilder {
    /// Creates a new builder defaulting to [`SpoilerPolicy::StrictUpTo(position)`] and
    /// [`DEFAULT_MAX_CONTEXT_CHARS`].
    pub fn new(position: ReadingPosition) -> Self {
        Self::with_policy(SpoilerPolicy::StrictUpTo(position))
    }

    /// Creates a new builder with an explicit [`SpoilerPolicy`].
    pub fn with_policy(policy: SpoilerPolicy) -> Self {
        Self {
            book_title: None,
            book_author: None,
            policy,
            max_context_chars: DEFAULT_MAX_CONTEXT_CHARS,
            chapters: Vec::new(),
            search_hits: Vec::new(),
            highlights: Vec::new(),
        }
    }

    pub fn book_metadata(
        mut self,
        title: Option<impl Into<String>>,
        author: Option<impl Into<String>>,
    ) -> Self {
        self.book_title = title.map(Into::into);
        self.book_author = author.map(Into::into);
        self
    }

    pub fn policy(mut self, policy: SpoilerPolicy) -> Self {
        self.policy = policy;
        self
    }

    pub fn max_context_chars(mut self, max_chars: usize) -> Self {
        self.max_context_chars = max_chars;
        self
    }

    pub fn chapters(mut self, chapters: Vec<ChapterContext>) -> Self {
        self.chapters = chapters;
        self
    }

    pub fn add_chapter(mut self, chapter: ChapterContext) -> Self {
        self.chapters.push(chapter);
        self
    }

    pub fn search_hits(mut self, hits: Vec<SearchHitContext>) -> Self {
        self.search_hits = hits;
        self
    }

    pub fn add_search_hit(mut self, hit: SearchHitContext) -> Self {
        self.search_hits.push(hit);
        self
    }

    pub fn highlights(mut self, highlights: Vec<HighlightContext>) -> Self {
        self.highlights = highlights;
        self
    }

    pub fn add_highlight(mut self, highlight: HighlightContext) -> Self {
        self.highlights.push(highlight);
        self
    }

    /// Filters all inputs against [`SpoilerPolicy`] (fail-closed) and applies the
    /// `max_context_chars` recency-preserving budget.
    pub fn build(self) -> BuiltContext {
        let mut excluded_future_chapters = 0usize;
        let mut excluded_future_hits = 0usize;
        let mut excluded_future_highlights = 0usize;

        // 1. Spoiler-filter chapters (sorted deterministically by chapter_index ascending).
        let mut sorted_chapters = self.chapters;
        sorted_chapters.sort_by_key(|c| c.chapter_index);

        let mut allowed_chapters = Vec::new();
        for ch in sorted_chapters {
            match self.policy {
                SpoilerPolicy::AllowFullBook => {
                    allowed_chapters.push(ch);
                }
                SpoilerPolicy::StrictUpTo(pos) => {
                    if ch.chapter_index > pos.chapter_index {
                        excluded_future_chapters += 1;
                    } else if ch.chapter_index == pos.chapter_index {
                        let sliced = slice_prefix_chars(&ch.plain_text, pos.char_offset as usize);
                        if !sliced.is_empty() {
                            allowed_chapters.push(ChapterContext {
                                chapter_index: ch.chapter_index,
                                title: ch.title,
                                plain_text: sliced.to_string(),
                            });
                        }
                    } else {
                        allowed_chapters.push(ch);
                    }
                }
            }
        }

        // 2. Spoiler-filter FTS search hits (preserve input BM25 relevance order).
        let mut allowed_hits = Vec::new();
        for hit in self.search_hits {
            match self.policy {
                SpoilerPolicy::AllowFullBook => {
                    allowed_hits.push(hit);
                }
                SpoilerPolicy::StrictUpTo(pos) => {
                    if hit.chapter_index > pos.chapter_index {
                        excluded_future_hits += 1;
                    } else if hit.chapter_index == pos.chapter_index {
                        match hit.char_offset {
                            // Fail-closed: unknown offset or starting at/past cursor is dropped.
                            None => {
                                excluded_future_hits += 1;
                            }
                            Some(off) if off >= pos.char_offset => {
                                excluded_future_hits += 1;
                            }
                            Some(off) => {
                                // Spillover guard: cap snippet so it cannot cross pos.char_offset.
                                let max_len = (pos.char_offset - off) as usize;
                                let bounded = slice_prefix_chars(&hit.snippet, max_len);
                                if !bounded.is_empty() {
                                    allowed_hits.push(SearchHitContext {
                                        chapter_index: hit.chapter_index,
                                        char_offset: hit.char_offset,
                                        title: hit.title,
                                        snippet: bounded.to_string(),
                                    });
                                }
                            }
                        }
                    } else {
                        allowed_hits.push(hit);
                    }
                }
            }
        }

        // 3. Spoiler-filter highlights (check both end > pos and start > pos).
        let mut allowed_highlights = Vec::new();
        for hl in self.highlights {
            match self.policy {
                SpoilerPolicy::AllowFullBook => {
                    allowed_highlights.push(hl);
                }
                SpoilerPolicy::StrictUpTo(pos) => {
                    if hl.end > pos || hl.start > pos {
                        excluded_future_highlights += 1;
                    } else {
                        allowed_highlights.push(hl);
                    }
                }
            }
        }

        // 4. Apply recency-preserving max_context_chars budget.
        let total_allowed_chars: usize = allowed_chapters
            .iter()
            .map(|c| c.plain_text.chars().count())
            .sum::<usize>()
            + allowed_hits
                .iter()
                .map(|h| h.snippet.chars().count())
                .sum::<usize>()
            + allowed_highlights
                .iter()
                .map(highlight_char_len)
                .sum::<usize>();

        let (included_chapters, included_hits, included_highlights, truncated_chars) =
            if total_allowed_chars <= self.max_context_chars {
                (allowed_chapters, allowed_hits, allowed_highlights, 0)
            } else if self.max_context_chars == 0 {
                (Vec::new(), Vec::new(), Vec::new(), total_allowed_chars)
            } else {
                apply_budget(
                    allowed_chapters,
                    allowed_hits,
                    allowed_highlights,
                    self.max_context_chars,
                )
            };

        let system_prompt = build_system_prompt(
            self.book_title.as_deref(),
            self.book_author.as_deref(),
            self.policy,
        );
        let context_text = render_context_text(
            &included_chapters,
            &included_hits,
            &included_highlights,
        );

        BuiltContext {
            system_prompt,
            context_text,
            included_chapters,
            included_hits,
            included_highlights,
            effective_boundary: self.policy.boundary(),
            excluded_future_chapters,
            excluded_future_hits,
            excluded_future_highlights,
            truncated_chars,
        }
    }
}

fn highlight_char_len(hl: &HighlightContext) -> usize {
    hl.quoted_text.chars().count()
        + hl.note.as_deref().map_or(0, |n| n.chars().count())
}

fn apply_budget(
    allowed_chapters: Vec<ChapterContext>,
    allowed_hits: Vec<SearchHitContext>,
    mut allowed_highlights: Vec<HighlightContext>,
    max_context_chars: usize,
) -> (
    Vec<ChapterContext>,
    Vec<SearchHitContext>,
    Vec<HighlightContext>,
    usize,
) {
    let mut truncated_chars = 0usize;

    // Reserve up to 20% for highlights (most recent `end` first).
    let hl_cap = max_context_chars / 5;
    allowed_highlights.sort_by_key(|h| h.end);
    let mut hl_used = 0usize;
    let mut kept_highlights = Vec::new();
    for hl in allowed_highlights.into_iter().rev() {
        let len = highlight_char_len(&hl);
        if hl_used + len <= hl_cap {
            hl_used += len;
            kept_highlights.push(hl);
        } else {
            truncated_chars += len;
        }
    }
    kept_highlights.reverse();

    // Reserve up to 20% for search hits (preserving BM25 relevance order).
    let hit_cap = max_context_chars / 5;
    let mut hit_used = 0usize;
    let mut kept_hits = Vec::new();
    for hit in allowed_hits {
        let len = hit.snippet.chars().count();
        if hit_used + len <= hit_cap {
            hit_used += len;
            kept_hits.push(hit);
        } else {
            truncated_chars += len;
        }
    }

    // Remaining 60%-100% of budget goes to chapters from most recent (tail before cursor) backwards.
    let mut remaining_chapter_budget = max_context_chars.saturating_sub(hl_used + hit_used);
    let mut kept_chapters = Vec::new();
    for ch in allowed_chapters.into_iter().rev() {
        let ch_len = ch.plain_text.chars().count();
        if remaining_chapter_budget == 0 {
            truncated_chars += ch_len;
        } else if ch_len <= remaining_chapter_budget {
            remaining_chapter_budget -= ch_len;
            kept_chapters.push(ch);
        } else {
            let tail = slice_suffix_chars(&ch.plain_text, remaining_chapter_budget);
            truncated_chars += ch_len - remaining_chapter_budget;
            remaining_chapter_budget = 0;
            kept_chapters.push(ChapterContext {
                chapter_index: ch.chapter_index,
                title: ch.title,
                plain_text: tail.to_string(),
            });
        }
    }
    // Restore ascending chronological chapter order.
    kept_chapters.reverse();

    (kept_chapters, kept_hits, kept_highlights, truncated_chars)
}

fn build_system_prompt(
    title: Option<&str>,
    author: Option<&str>,
    policy: SpoilerPolicy,
) -> String {
    let mut prompt = String::from("You are a helpful reading companion for Kruthi.");
    match (title, author) {
        (Some(t), Some(a)) => {
            let _ = write!(prompt, " The reader is reading \"{t}\" by {a}.");
        }
        (Some(t), None) => {
            let _ = write!(prompt, " The reader is reading \"{t}\".");
        }
        (None, Some(a)) => {
            let _ = write!(prompt, " The reader is reading a book by {a}.");
        }
        (None, None) => {}
    }

    match policy {
        SpoilerPolicy::StrictUpTo(pos) => {
            let _ = write!(
                prompt,
                " STRICT SPOILER POLICY: Only discuss events, characters, and details up to chapter {} (char offset {}). Never reveal, hint at, or speculate about anything later in the book.",
                pos.chapter_index, pos.char_offset
            );
        }
        SpoilerPolicy::AllowFullBook => {
            prompt.push_str(" Full-book context has been explicitly enabled by the reader.");
        }
    }
    prompt
}

fn render_context_text(
    chapters: &[ChapterContext],
    hits: &[SearchHitContext],
    highlights: &[HighlightContext],
) -> String {
    let mut out = String::new();

    if !chapters.is_empty() {
        out.push_str("## Book Excerpts\n");
        for ch in chapters {
            match ch.title.as_deref() {
                Some(title) if !title.is_empty() => {
                    let _ = writeln!(out, "### Chapter {}: {}", ch.chapter_index, title);
                }
                _ => {
                    let _ = writeln!(out, "### Chapter {}", ch.chapter_index);
                }
            }
            out.push_str(&ch.plain_text);
            out.push_str("\n\n");
        }
    }

    if !hits.is_empty() {
        out.push_str("## Relevant Passages\n");
        for hit in hits {
            let _ = write!(out, "- [Chapter {}", hit.chapter_index);
            if let Some(ref t) = hit.title {
                if !t.is_empty() {
                    let _ = write!(out, " - {t}");
                }
            }
            let _ = writeln!(out, "] {}", hit.snippet);
        }
        out.push('\n');
    }

    if !highlights.is_empty() {
        out.push_str("## Reader Highlights\n");
        for hl in highlights {
            let _ = write!(
                out,
                "- [Chapter {}:{}..{}:{}] \"{}\"",
                hl.start.chapter_index,
                hl.start.char_offset,
                hl.end.chapter_index,
                hl.end.char_offset,
                hl.quoted_text
            );
            if let Some(ref note) = hl.note {
                if !note.is_empty() {
                    let _ = write!(out, " (Note: {note})");
                }
            }
            out.push('\n');
        }
    }

    out.trim_end().to_string()
}

/// Returns the prefix of `s` containing at most `max_chars` Unicode scalar values.
pub(crate) fn slice_prefix_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    match s.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => &s[..byte_idx],
        None => s,
    }
}

/// Returns the suffix of `s` containing at most `max_chars` Unicode scalar values.
pub(crate) fn slice_suffix_chars(s: &str, max_chars: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    let total_chars = s.chars().count();
    if total_chars <= max_chars {
        return s;
    }
    let skip = total_chars - max_chars;
    match s.char_indices().nth(skip) {
        Some((byte_idx, _)) => &s[byte_idx..],
        None => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_char_slicing_never_panics_on_multibyte() {
        let s = "é—🚀漢字abc";
        assert_eq!(slice_prefix_chars(s, 0), "");
        assert_eq!(slice_prefix_chars(s, 3), "é—🚀");
        assert_eq!(slice_prefix_chars(s, 5), "é—🚀漢字");
        assert_eq!(slice_prefix_chars(s, 99), s);

        assert_eq!(slice_suffix_chars(s, 0), "");
        assert_eq!(slice_suffix_chars(s, 3), "abc");
        assert_eq!(slice_suffix_chars(s, 5), "漢字abc");
        assert_eq!(slice_suffix_chars(s, 99), s);
    }
}
