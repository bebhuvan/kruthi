//! Finding a quote anywhere in a book, for when an edition moves text between chapters.

use kruthi_epub::{BookSource, ChapterDocument, ReaderStyle};
use kruthi_layout::{
    resolve_anchor, AnchorResolution, HighlightAnchor, ResolutionTier, TextQuoteSelector,
};

/// Quotes at least this long are distinctive even when the text around them changed.
const DISTINCTIVE_CHARS: usize = 40;

/// How much of the text next to a quote must match for a short quote to be trusted.
const CONTEXT_CHARS: usize = 16;

/// Where a quote was found.
#[derive(Debug, Clone, PartialEq)]
pub struct Location {
    pub chapter_index: usize,
    pub start_char: usize,
    pub end_char: usize,
    pub tier: ResolutionTier,
    pub confidence: f32,
}

/// Find `anchor` in its own chapter or, failing that, in the rest of the book.
///
/// `shift` is how many chapters earlier quotes from this book had moved. It is tried
/// first and updated on success, so one search finds the way for the others.
/// An uncertain match in the original chapter is used only if nothing better exists.
pub fn locate(
    source: &dyn BookSource,
    anchor: &HighlightAnchor,
    shift: &mut isize,
) -> Option<Location> {
    let own = anchor.start.chapter_index;
    let uncertain = match resolve_in(source, anchor, own) {
        Some((location, true)) => return Some(location),
        Some((location, false)) => Some(location),
        None => None,
    };

    let mut inexact: Option<Location> = None;
    let mut inexact_count = 0;
    for chapter in search_order(own, source.chapter_count(), *shift) {
        let Ok(doc) = source.load_chapter(chapter, &ReaderStyle::default()) else {
            continue;
        };
        // Cheap test first: similarity matching is too slow to run on every chapter.
        if !doc.plain_text.contains(&anchor.quote.exact) {
            continue;
        }
        let Some((location, certain)) = resolve_in_document(anchor, &doc) else {
            continue;
        };
        if certain {
            *shift = signed_distance(own, chapter);
            return Some(location);
        }
        inexact_count += 1;
        inexact.get_or_insert(location);
    }

    uncertain
        // The same words in one other place are a fair guess; in several they are not.
        .or(inexact.filter(|_| inexact_count == 1 && is_distinctive(anchor)))
        .or_else(|| {
            // Reworded text can only be looked for where the chapter is likely to be.
            let moved = own.checked_add_signed(*shift).filter(|&c| c != own)?;
            resolve_in(source, anchor, moved).map(|(location, _)| location)
        })
}

/// Build an anchor for a position from the text on both sides of it.
pub fn anchor_for_position(
    chapter_index: usize,
    char_offset: usize,
    before: String,
    after: &str,
) -> Option<HighlightAnchor> {
    let exact: String = after.chars().take(DISTINCTIVE_CHARS * 2).collect();
    if exact.trim().is_empty() {
        return None;
    }
    let length = exact.chars().count();
    Some(HighlightAnchor {
        start: kruthi_layout::Locator::new(chapter_index, char_offset),
        end: kruthi_layout::Locator::new(chapter_index, char_offset + length),
        quote: TextQuoteSelector {
            prefix: before,
            suffix: after.chars().skip(length).collect(),
            exact,
        },
    })
}

/// All chapters except `own`: the expected one first, then by distance.
fn search_order(own: usize, count: usize, shift: isize) -> Vec<usize> {
    let expected = own.checked_add_signed(shift);
    let mut chapters: Vec<usize> = (0..count).filter(|&c| c != own).collect();
    chapters.sort_by_key(|&c| (Some(c) != expected, c.abs_diff(own)));
    chapters
}

fn signed_distance(from: usize, to: usize) -> isize {
    // Chapter counts are far below `isize::MAX`.
    to as isize - from as isize
}

fn resolve_in(
    source: &dyn BookSource,
    anchor: &HighlightAnchor,
    chapter: usize,
) -> Option<(Location, bool)> {
    if chapter >= source.chapter_count() {
        return None;
    }
    let doc = source.load_chapter(chapter, &ReaderStyle::default()).ok()?;
    resolve_in_document(anchor, &doc)
}

/// Resolve within one chapter, also reporting whether the match is certain.
fn resolve_in_document(
    anchor: &HighlightAnchor,
    doc: &ChapterDocument,
) -> Option<(Location, bool)> {
    let AnchorResolution::Resolved {
        start_char,
        end_char,
        tier,
        confidence,
    } = resolve_anchor(anchor, doc)
    else {
        return None;
    };
    let certain =
        tier != ResolutionTier::Fuzzy && context_matches(anchor, doc, start_char, end_char);
    let own_chapter = doc.spine_index == anchor.start.chapter_index;
    let certain =
        certain || (tier != ResolutionTier::Fuzzy && own_chapter && is_distinctive(anchor));
    Some((
        Location {
            chapter_index: doc.spine_index,
            start_char,
            end_char,
            tier,
            confidence,
        },
        certain,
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

/// Whether the text right before or right after the range is what the anchor remembers.
fn context_matches(
    anchor: &HighlightAnchor,
    doc: &ChapterDocument,
    start_char: usize,
    end_char: usize,
) -> bool {
    let prefix: Vec<char> = anchor
        .quote
        .prefix
        .chars()
        .rev()
        .take(CONTEXT_CHARS)
        .collect();
    let suffix: Vec<char> = anchor.quote.suffix.chars().take(CONTEXT_CHARS).collect();
    if prefix.is_empty() && suffix.is_empty() {
        return true; // Nothing was recorded to compare with.
    }
    let text = &doc.plain_text;
    let byte_at = |chars: usize| {
        text.char_indices()
            .nth(chars)
            .map_or(text.len(), |(b, _)| b)
    };
    let before = text[..byte_at(start_char)].chars().rev();
    let after = text[byte_at(end_char)..].chars();
    (!prefix.is_empty() && before.take(prefix.len()).eq(prefix.iter().copied()))
        || (!suffix.is_empty() && after.take(suffix.len()).eq(suffix.iter().copied()))
}
