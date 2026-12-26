//! Limits that keep a damaged or hostile book from exhausting memory or time.
//!
//! A few hundred kilobytes of compressed markup can expand to gigabytes once parsed.
//! Every limit is far above anything found in real books. Where part of a book can be
//! left out without harm (styles, extra contents entries), it is. A chapter that is too
//! large is refused with [`EpubError::LimitExceeded`], and the rest of the book stays
//! readable.

use std::collections::HashSet;

use crate::error::EpubError;

/// Largest markup or style file, decompressed (16 MiB). Images may be larger, see
/// [`crate::container::MAX_ENTRY_BYTES`].
pub const MAX_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Longest path inside the archive. Paths are stored once per use, so long ones add up.
pub const MAX_PATH_BYTES: usize = 2048;

/// Most files a package may list.
pub const MAX_MANIFEST_ITEMS: usize = 100_000;

/// Most chapters in the reading order.
pub const MAX_SPINE_ITEMS: usize = 50_000;

/// Most entries in the table of contents.
pub const MAX_TOC_ENTRIES: usize = 100_000;

/// Most attributes on one element. Parsers compare each attribute with all others.
pub const MAX_ATTRIBUTES: usize = 3_000;

/// Most different XML namespace prefixes in one file. Each element can hold a copy of the
/// list of those in scope.
pub const MAX_NAMESPACE_PREFIXES: usize = 64;

/// Approximate memory for the element tree of one chapter (192 MiB).
pub const MAX_DOM_BYTES: usize = 192 * 1024 * 1024;

/// Steps the HTML parser may spend searching its stack of open elements.
pub const MAX_DOM_WORK: usize = 100_000_000;

/// Most characters in one chapter.
pub const MAX_CHAPTER_CHARS: usize = 16_000_000;

/// Most characters in one paragraph, which is laid out as a whole. East Asian
/// characters count as [`WIDE_CHAR_COST`], because a line can break after each one.
pub const MAX_PARAGRAPH_COST: usize = 4_000_000;

/// See [`MAX_PARAGRAPH_COST`].
pub const WIDE_CHAR_COST: usize = 4;

/// Most explicit line breaks in one chapter.
pub const MAX_LINE_BREAKS: usize = 400_000;

/// Total length of link targets in one chapter.
/// Links after this are shown as plain text, as are single links longer than
/// [`MAX_LINK_LEN`].
pub const MAX_LINK_BYTES: usize = 16 * 1024 * 1024;

/// Longest link target, far beyond what web servers accept.
pub const MAX_LINK_LEN: usize = 16 * 1024;

/// Longest text of a note shown on its own. The rest can be read in its place in the book.
pub const MAX_NOTE_CHARS: usize = 20_000;

/// Longest chapter title kept, in characters.
pub const MAX_TITLE_CHARS: usize = 1_000;

/// Most bytes read from pictures to learn their sizes, in one chapter (64 MiB).
pub const MAX_PICTURE_STARTS: u64 = 64 * 1024 * 1024;

/// Most pictures whose sizes are remembered.
pub const MAX_PICTURE_SIZES: usize = 10_000;

/// Largest style file, decompressed (8 MiB).
pub const MAX_CSS_BYTES: usize = 8 * 1024 * 1024;

/// Most selector parts and declarations in the styles of one chapter.
pub const MAX_STYLE_COST: usize = 200_000;

/// Most style files linked from one chapter.
pub const MAX_LINKED_STYLESHEETS: usize = 64;

/// Longest `style` attribute read.
pub const MAX_INLINE_STYLE_BYTES: usize = 64 * 1024;

/// Deepest nesting of blocks and functions followed in styles.
pub const MAX_STYLE_NESTING: usize = 32;

/// Steps spent matching selectors in one chapter before the rest is left unstyled.
pub const MAX_STYLE_WORK: usize = 50_000_000;

/// Longest font name kept. Every piece of text has a copy.
pub const MAX_FONT_NAME_BYTES: usize = 128;

/// Refuse markup in which some element has more than [`MAX_ATTRIBUTES`] attributes.
pub fn check_attributes(markup: &str) -> Result<(), EpubError> {
    if has_too_many_attributes(markup.as_bytes()) {
        return Err(EpubError::LimitExceeded("an element has too many attributes"));
    }
    Ok(())
}

/// Refuse XML with more than [`MAX_NAMESPACE_PREFIXES`] namespace prefixes.
pub fn check_namespaces(xml: &str) -> Result<(), EpubError> {
    let mut prefixes = HashSet::new();
    for (at, declaration) in xml.match_indices("xmlns:") {
        let name = &xml[at + declaration.len()..];
        let is_end = |c: char| c == '=' || c.is_ascii_whitespace();
        prefixes.insert(name.split(is_end).next());
        if prefixes.len() > MAX_NAMESPACE_PREFIXES {
            return Err(EpubError::LimitExceeded("the file has too many namespaces"));
        }
    }
    Ok(())
}

/// Look at every `<` that could start a tag, even inside comments and quoted values,
/// so that nothing can hide a tag from this check.
fn has_too_many_attributes(text: &[u8]) -> bool {
    // Tags are read once, and again only for each `<` inside a tag.
    let mut work_left = text.len().saturating_mul(8).saturating_add(65_536);
    let mut ranges = vec![(0, text.len())];
    while let Some((mut at, range_end)) = ranges.pop() {
        while let Some(offset) = text[at..range_end].iter().position(|&b| b == b'<') {
            let mut start = at + offset + 1;
            // End tags can have attributes too.
            if text.get(start) == Some(&b'/') {
                start += 1;
            }
            let is_name = |b: &u8| b.is_ascii_alphabetic() || matches!(b, b'_' | b':') || *b >= 0x80;
            if !text.get(start).is_some_and(is_name) {
                at = start;
                continue;
            }
            let Some(end) = scan_tag(text, start, &mut ranges) else {
                return true;
            };
            let Some(left) = work_left.checked_sub(end - start) else {
                return true;
            };
            work_left = left;
            at = end.min(range_end);
        }
    }
    false
}

/// Find the end of the tag at `start`, or return `None` if it has too many attributes.
/// Parts of it where another tag could start, if this one is not really a tag, are added
/// to `hidden`.
fn scan_tag(text: &[u8], start: usize, hidden: &mut Vec<(usize, usize)>) -> Option<usize> {
    #[derive(PartialEq)]
    enum State {
        TagName,
        BeforeName,
        Name,
        AfterName,
        AfterEquals,
        BareValue,
    }
    let mut state = State::TagName;
    let mut count = 0;
    let mut i = start;
    let mut inner_tag = None;
    while let Some(&b) = text.get(i) {
        if b == b'<' {
            inner_tag.get_or_insert(i);
        }
        match b {
            b'>' => break,
            b'"' | b'\'' if state == State::AfterEquals => {
                let value = i + 1;
                let len = text[value..].iter().position(|&c| c == b);
                let end = len.map_or(text.len(), |len| value + len);
                if text[value..end].contains(&b'<') {
                    hidden.push((value, end));
                }
                i = end;
                state = State::BeforeName;
            }
            _ if b.is_ascii_whitespace() => {
                state = match state {
                    State::Name | State::AfterName => State::AfterName,
                    State::AfterEquals => State::AfterEquals,
                    _ => State::BeforeName,
                };
            }
            b'/' if state != State::AfterEquals && state != State::BareValue => {
                state = State::BeforeName;
            }
            b'=' if matches!(state, State::Name | State::AfterName) => state = State::AfterEquals,
            // Anything else here starts a name, even an equals sign.
            _ if matches!(state, State::BeforeName | State::AfterName) => {
                count += 1;
                if count > MAX_ATTRIBUTES {
                    return None;
                }
                state = State::Name;
            }
            _ if state == State::AfterEquals => state = State::BareValue,
            _ => {}
        }
        i += 1;
    }
    let end = text.len().min(i + 1);
    if let Some(inner) = inner_tag {
        hidden.push((inner, end));
    }
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_are_counted_wherever_a_tag_can_hide() {
        let many: String = (0..=MAX_ATTRIBUTES).map(|i| format!(" a{i}=1")).collect();
        for markup in [
            format!("<p{many}>"),
            format!("<p{}>", many.replace("=1", "=\"x > y\"")),
            format!("<p{}>", many.replace(' ', "/").replace("=1", "")),
            format!("<!-- <p a=\" --><p{many}>"),
            format!("<p '{many}>"),
            format!("<p{}>", many.replace(" a", " =")),
            format!("</p{many}>"),
            format!("<_ x=1<p{}>", many.replace(' ', "/").replace("=1", "")),
            format!("<!-- <a b=\" --> \" x=1<p{}>", many.replace(' ', "/").replace("=1", "")),
        ] {
            assert!(check_attributes(&markup).is_err(), "{markup:.40}");
        }
    }

    #[test]
    fn namespace_prefixes_are_limited_but_repeats_are_not() {
        let repeated = "<a xmlns:dc=\"x\" xmlns=\"y\"/>".repeat(10_000);
        assert!(check_namespaces(&repeated).is_ok());
        let many: String = (0..100).map(|i| format!("<a xmlns:p{i} = 'x'>")).collect();
        assert!(check_namespaces(&many).is_err());
    }

    #[test]
    fn ordinary_markup_has_few_attributes() {
        let prose = "word ".repeat(5_000);
        for markup in [
            format!("<p class=\"a\" id='b'>{prose}</p>"),
            format!("<!-- {prose} --><img alt=\"{prose}\"/>"),
            format!("<p>1 < 2 and {prose}</p>"),
            "<a b=\"1 < 2 <i>\">".repeat(10_000),
        ] {
            assert!(check_attributes(&markup).is_ok(), "{markup:.40}");
        }
        // Tags hidden in each other's values must not take quadratic time.
        let _ = check_attributes(&"<a b=\"<a b='".repeat(500_000));
        let _ = check_attributes(&"<a ".repeat(500_000));
    }
}
