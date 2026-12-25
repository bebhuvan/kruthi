//! Finding a quote anywhere in a book, for when an edition moves text between chapters.

use std::collections::HashMap;

use kruthi_epub::{BookSource, ChapterDocument, ReaderStyle};
use kruthi_layout::{
    resolve_anchor, AnchorResolution, HighlightAnchor, ResolutionTier, TextQuoteSelector,
};

/// Quotes at least this long are distinctive even when the text around them changed.
const DISTINCTIVE_CHARS: usize = 40;

/// How much of the text next to a quote must match for a short quote to be trusted.
const CONTEXT_CHARS: usize = 16;

/// Most text kept in memory while searching a book (32 MiB, several long novels).
const MAX_CACHED_TEXT_BYTES: usize = 32 * 1024 * 1024;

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
    /// Total size of `texts`, which stops growing at [`MAX_CACHED_TEXT_BYTES`].
    text_bytes: usize,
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

        let mut elsewhere: Option<Location> = None;
        let mut count = 0;
        for chapter in search_order(own_index, source.chapter_count(), self.shift) {
            // Cheap test first: similarity matching is too slow to run on every chapter.
            if !self.chapter_contains(source, chapter, &anchor.quote.exact) {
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

    fn chapter_contains(&mut self, source: &dyn BookSource, chapter: usize, quote: &str) -> bool {
        if let Some(text) = self.texts.get(&chapter) {
            return text.contains(quote);
        }
        let text = source
            .search_document(chapter)
            .map(|doc| doc.plain_text)
            .unwrap_or_default();
        let found = text.contains(quote);
        if self.text_bytes + text.len() <= MAX_CACHED_TEXT_BYTES {
            self.text_bytes += text.len();
            self.texts.insert(chapter, text);
        }
        found
    }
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
        end: kruthi_layout::Locator::new(chapter_index, start + behind + ahead),
        quote: TextQuoteSelector {
            prefix: before.chars().take(quote_start).collect(),
            suffix: after.chars().skip(ahead).collect(),
            exact,
        },
    };
    Some((anchor, behind))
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
        || (prefix == SideMatch::ToEdge && suffix == SideMatch::ToEdge)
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
