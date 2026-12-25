//! Finding a quote anywhere in a book, for when an edition moves text between chapters.

use std::collections::HashMap;

use kruthi_epub::limits::MAX_TEXT_BYTES;
use kruthi_epub::{BookSource, ChapterDocument, ReaderStyle};
use kruthi_layout::{
    resolve_anchor, AnchorResolution, HighlightAnchor, ResolutionTier, TextQuoteSelector,
};

/// Quotes at least this long are distinctive even when the text around them changed.
const DISTINCTIVE_CHARS: usize = 40;

/// How much of the text next to a quote must match for a short quote to be trusted.
const CONTEXT_CHARS: usize = 16;

/// How much of a book is searched, measured with [`reading_cost`] (64 MiB, many long
/// novels). The nearest chapters come first.
const MAX_SEARCH_COST: usize = 64 * 1024 * 1024;

/// Where a quote was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub chapter_index: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub tier: ResolutionTier,
    pub confidence: f32,
}

/// How well a match is backed up by the text around it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trust {
    Certain,
    /// Good enough if nothing better turns up.
    Plausible,
}

/// Finds highlights in one open book, reusing what earlier searches learned.
#[derive(Default)]
pub struct Finder {
    /// How many chapters text has moved, going by the last quote found elsewhere.
    shift: isize,
    /// Text of the chapters searched so far. Only a search of the whole book fills
    /// this, and it needs each chapter's text once per missing quote.
    texts: HashMap<usize, String>,
    /// Cost of `texts`, which stops growing at [`MAX_SEARCH_COST`].
    cost: usize,
    /// Earlier results by highlight ID, with the shift that was known at the time.
    found: HashMap<String, (HighlightAnchor, isize, Option<Location>)>,
}

impl Finder {
    /// Like [`Finder::locate`], but remembers the result under `id`.
    pub fn locate_highlight(
        &mut self,
        source: &dyn BookSource,
        id: &str,
        anchor: HighlightAnchor,
    ) -> Option<Location> {
        if let Some((known, shift, location)) = self.found.get(id) {
            // A newly learned shift can turn up a better match, unless the words
            // themselves were already found.
            let settled = location
                .as_ref()
                .is_some_and(|l| l.tier != ResolutionTier::Fuzzy);
            if *known == anchor && (settled || *shift == self.shift) {
                return location.clone();
            }
        }
        let location = self.locate(source, &anchor);
        self.found
            .insert(id.to_string(), (anchor, self.shift, location.clone()));
        location
    }

    /// Find `anchor` in its own chapter or, failing that, in the rest of the book.
    ///
    /// Returns `None` rather than a match that nothing but a few common words supports.
    pub fn locate(
        &mut self,
        source: &dyn BookSource,
        anchor: &HighlightAnchor,
    ) -> Option<Location> {
        if anchor.quote.exact.is_empty() {
            return None;
        }
        let own_index = anchor.start.chapter_index;
        let own = match resolve_in(source, anchor, own_index) {
            Some((location, Trust::Certain)) => return Some(location),
            Some((location, Trust::Plausible)) => Some(location),
            None => None,
        };

        let with_context = Needles::with_context(anchor);
        let needles = if is_distinctive(anchor) {
            Needles::Inside(vec![anchor.quote.exact.clone()])
        } else {
            with_context.clone()
        };
        let mut elsewhere: Option<Location> = None;
        let mut count = 0;
        let chapters = if needles == Needles::None {
            Vec::new()
        } else {
            search_order(own_index, source.chapter_count(), self.shift)
        };
        for chapter in chapters {
            // Cheap test first: loading and matching is too slow to do for every chapter.
            // Once a long passage is in several places, only its context can tell them apart.
            let needles = if count > 1 { &with_context } else { &needles };
            if !self.chapter_contains(source, chapter, needles) {
                continue;
            }
            match resolve_in(source, anchor, chapter) {
                Some((location, Trust::Certain)) => {
                    self.shift = signed_distance(own_index, chapter);
                    return Some(location);
                }
                Some((location, Trust::Plausible)) => {
                    count += 1;
                    elsewhere.get_or_insert(location);
                }
                None => {}
            }
        }

        // The same long passage in one other place is a fair guess; in several it is not.
        if let Some(location) = elsewhere.filter(|_| count == 1) {
            return Some(location);
        }
        // Reworded text can only be looked for where the chapter is likely to be.
        let moved = own_index
            .checked_add_signed(self.shift)
            .filter(|&chapter| chapter != own_index)
            .and_then(|chapter| resolve_in(source, anchor, chapter))
            .map(|(location, _)| location);
        match (own, moved) {
            (Some(own), Some(moved)) => Some(if own.confidence > moved.confidence {
                own
            } else {
                moved
            }),
            (own, moved) => own.or(moved),
        }
    }

    fn chapter_contains(
        &mut self,
        source: &dyn BookSource,
        chapter: usize,
        needles: &Needles,
    ) -> bool {
        if let Some(text) = self.texts.get(&chapter) {
            return needles.are_in(text);
        }
        // Reading the rest again for every highlight would take far too long.
        if self.cost > MAX_SEARCH_COST || source.is_repeated_chapter(chapter) {
            return false;
        }
        let text = source
            .search_document(chapter)
            .map(|doc| doc.plain_text)
            .unwrap_or_default();
        self.cost += reading_cost(source, chapter, text.len());
        let found = needles.are_in(&text);
        self.texts.insert(chapter, text);
        found
    }
}

/// What reading a chapter costs in memory and time, in bytes of text. A chapter with
/// little or no text, or that cannot be read, still has to be parsed.
pub fn reading_cost(source: &dyn BookSource, chapter: usize, text_len: usize) -> usize {
    // No more than this is read, however large the file is.
    let file_size = source.chapter_file_size(chapter).min(MAX_TEXT_BYTES);
    text_len.saturating_add(file_size as usize / 4).saturating_add(1024)
}

/// Build an anchor for a position from the text on both sides of it.
///
/// Also returns how far into the quoted text the position is.
pub fn anchor_for_position(
    chapter_index: usize,
    char_offset: usize,
    before: &str,
    after: &str,
) -> Option<(HighlightAnchor, usize)> {
    const QUOTE_CHARS: usize = DISTINCTIVE_CHARS * 2;
    let ahead = after.chars().take(QUOTE_CHARS).count();
    // Near the end of the known text, quote some of what comes before as well.
    let behind = before.chars().count().min(QUOTE_CHARS - ahead);
    let quote_start = before.chars().count() - behind;
    let exact: String = before
        .chars()
        .skip(quote_start)
        .chain(after.chars().take(ahead))
        .collect();
    if exact.trim().is_empty() {
        return None;
    }
    let start = char_offset.saturating_sub(behind);
    let anchor = HighlightAnchor {
        start: kruthi_layout::Locator::new(chapter_index, start),
        end: kruthi_layout::Locator::new(chapter_index, start.saturating_add(behind + ahead)),
        quote: TextQuoteSelector {
            prefix: before.chars().take(quote_start).collect(),
            suffix: after.chars().skip(ahead).collect(),
            exact,
        },
    };
    Some((anchor, behind))
}

/// What the text of a chapter must have to be accepted in place of the chapter the anchor
/// names. This mirrors the rules in [`resolve_in`].
#[derive(Debug, Clone, PartialEq)]
enum Needles {
    /// At least one of these occurs in it.
    Inside(Vec<String>),
    /// It is exactly this.
    Whole(String),
    /// No other chapter can be accepted.
    None,
}

impl Needles {
    /// What [`context_matches`] needs.
    fn with_context(anchor: &HighlightAnchor) -> Self {
        let quote = &anchor.quote;
        if !has_context(anchor) {
            return Self::None;
        }
        let mut needles = Vec::new();
        let prefix_chars = quote.prefix.chars().count();
        if prefix_chars >= CONTEXT_CHARS {
            let near = quote.prefix.chars().skip(prefix_chars - CONTEXT_CHARS);
            needles.push(near.chain(quote.exact.chars()).collect());
        }
        if quote.suffix.chars().count() >= CONTEXT_CHARS {
            let near = quote.suffix.chars().take(CONTEXT_CHARS);
            needles.push(quote.exact.chars().chain(near).collect());
        }
        if needles.is_empty() {
            // Little context was recorded because the chapter had no more text.
            return Self::Whole([&*quote.prefix, &quote.exact, &quote.suffix].concat());
        }
        Self::Inside(needles)
    }

    fn are_in(&self, text: &str) -> bool {
        match self {
            Self::Inside(needles) => needles.iter().any(|needle| text.contains(needle)),
            Self::Whole(whole) => text == whole,
            Self::None => false,
        }
    }
}

/// All chapters except `own`: the expected one first, then by distance.
fn search_order(own: usize, count: usize, shift: isize) -> Vec<usize> {
    let expected = own.checked_add_signed(shift);
    let mut chapters: Vec<usize> = (0..count).filter(|&c| c != own).collect();
    chapters.sort_by_key(|&c| (Some(c) != expected, c.abs_diff(own)));
    chapters
}

fn signed_distance(from: usize, to: usize) -> isize {
    // The chapter an anchor names is stored data, and can be any number.
    match (isize::try_from(from), isize::try_from(to)) {
        (Ok(from), Ok(to)) => to - from,
        _ => 0,
    }
}

fn resolve_in(
    source: &dyn BookSource,
    anchor: &HighlightAnchor,
    chapter: usize,
) -> Option<(Location, Trust)> {
    if chapter >= source.chapter_count() {
        return None;
    }
    let doc = source.load_chapter(chapter, &ReaderStyle::default()).ok()?;
    let AnchorResolution::Resolved {
        start_char,
        end_char,
        tier,
        confidence,
    } = resolve_anchor(anchor, &doc)
    else {
        return None;
    };

    let own_chapter = chapter == anchor.start.chapter_index;
    let distinctive = is_distinctive(anchor);
    let supported = context_matches(anchor, &doc, start_char, end_char);
    let trust = if tier != ResolutionTier::Fuzzy && (supported || (own_chapter && distinctive)) {
        Trust::Certain
    } else if supported || distinctive || (own_chapter && !has_context(anchor)) {
        Trust::Plausible
    } else {
        return None;
    };
    Some((
        Location {
            chapter_index: chapter,
            start_char,
            end_char,
            tier,
            confidence,
        },
        trust,
    ))
}

fn is_distinctive(anchor: &HighlightAnchor) -> bool {
    anchor
        .quote
        .exact
        .chars()
        .nth(DISTINCTIVE_CHARS - 1)
        .is_some()
}

fn has_context(anchor: &HighlightAnchor) -> bool {
    !anchor.quote.prefix.is_empty() || !anchor.quote.suffix.is_empty()
}

/// Whether the text around the range is what the anchor remembers.
///
/// A full-length match on one side is enough. Less text was recorded only if the quote
/// is near the edge of its chapter, and a character or two proves nothing. Then both
/// sides must match, and a short side must be at the edge of the chapter again.
fn context_matches(
    anchor: &HighlightAnchor,
    doc: &ChapterDocument,
    start_char: usize,
    end_char: usize,
) -> bool {
    let text = &doc.plain_text;
    let byte_at = |chars: usize| {
        text.char_indices()
            .nth(chars)
            .map_or(text.len(), |(b, _)| b)
    };
    let before = text[..byte_at(start_char)].chars().rev();
    let after = text[byte_at(end_char)..].chars();
    let prefix = side_matches(anchor.quote.prefix.chars().rev(), before);
    let suffix = side_matches(anchor.quote.suffix.chars(), after);
    prefix == SideMatch::Full
        || suffix == SideMatch::Full
        || (has_context(anchor) && prefix == SideMatch::ToEdge && suffix == SideMatch::ToEdge)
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
fn side_matches(
    remembered: impl Iterator<Item = char>,
    mut actual: impl Iterator<Item = char>,
) -> SideMatch {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor(prefix: &str, exact: &str, suffix: &str) -> HighlightAnchor {
        HighlightAnchor {
            start: kruthi_layout::Locator::new(5, 0),
            end: kruthi_layout::Locator::new(5, exact.len()),
            quote: TextQuoteSelector {
                prefix: prefix.into(),
                exact: exact.into(),
                suffix: suffix.into(),
            },
        }
    }

    #[test]
    fn quote_without_context_is_not_proven_by_a_chapter_of_its_own() {
        let html = "<html><body><p>Interlude</p></body></html>";
        let style = ReaderStyle::default();
        let doc = kruthi_epub::html::html_to_chapter_document(0, "c", html, &style, |_| None).unwrap();
        assert!(!context_matches(&anchor("", "Interlude", ""), &doc, 0, 9));
        assert_eq!(Needles::with_context(&anchor("", "Interlude", "")), Needles::None);
    }

    #[test]
    fn chapters_are_loaded_only_if_the_context_occurs() {
        let long = "0123456789abcdefghij";
        let needles = |prefix, suffix| Needles::with_context(&anchor(prefix, "x", suffix));
        assert_eq!(needles(long, ""), Needles::Inside(vec!["456789abcdefghijx".into()]));
        assert_eq!(needles("a", long), Needles::Inside(vec!["x0123456789abcdef".into()]));
        assert_eq!(needles("a", "b"), Needles::Whole("axb".into()));
        assert!(needles("a", "b").are_in("axb"));
        assert!(!needles("a", "b").are_in("an axb"));
    }

    #[test]
    fn stored_numbers_cannot_overflow() {
        assert_eq!(signed_distance(usize::MAX, 0), 0);
        assert_eq!(signed_distance(5, 3), -2);
        assert!(anchor_for_position(0, usize::MAX, "", "hello").is_some());
    }
}
