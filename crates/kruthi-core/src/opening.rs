//! Finding the first words of a book.

use kruthi_epub::{Block, BlockKind, BookSource, Inline, ReaderStyle};
use kruthi_layout::letters;

/// Longest text returned, in characters.
const MAX_CHARS: usize = 240;
/// How many chapter files to look at.
const MAX_CHAPTERS: usize = 24;
/// Shorter files are title pages, dedications and the like.
const MIN_CHAPTER_CHARS: usize = 1_500;

/// Parts that come before the book itself. Compared with the start of a chapter's title.
const FRONT_MATTER: &[&str] = &[
    "about", "acknowledg", "also by", "by the same", "chronology", "colophon", "contents",
    "copyright", "cover", "dedication", "editor", "epigraph", "foreword", "imprint",
    "introduction", "list of", "note", "preface", "publisher", "table of", "title", "translator",
];

const GUTENBERG_START: &str = "*** START OF TH";
/// Shorter paragraphs can be lines of a title page.
const MIN_PROSE_CHARS: usize = 60;
/// Words about the file or the printed book, not from it.
const OF_THE_FILE: &[&str] = &[
    "click on", "copyright", "corrected in this", "distributed proof", "e-text", "etext",
    "gutenberg", "illustrat", "printed ", "produced by", "proofread", "transcri", "translated by",
    "this edition", "this volume", "typographical", "updated editions",
];

pub(crate) fn find(source: &dyn BookSource) -> Option<String> {
    let mut fallback = None;
    for index in 0..source.chapter_count().min(MAX_CHAPTERS) {
        let Ok(doc) = source.load_chapter(index, &ReaderStyle::default()) else { continue };
        let length = doc.plain_text.chars().count();
        let Some(first) = first_paragraph(&doc.blocks) else { continue };
        let words = first_sentences(&first);
        // A number, or the name of who speaks first in a play.
        if !words.contains(' ') {
            continue;
        }
        let is_front = is_front_matter(doc.title.as_deref().unwrap_or_default())
            || words.contains("Project Gutenberg");
        if length >= MIN_CHAPTER_CHARS && !is_front {
            return Some(words);
        }
        if length >= MIN_CHAPTER_CHARS && !words.contains("Project Gutenberg") {
            fallback.get_or_insert(words);
        }
    }
    fallback
}

/// What a block of the book is, for finding where it begins.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Heading,
    Paragraph,
    /// Not where a book begins, such as what is quoted.
    Other,
}

/// The first paragraph that reads like a sentence. Books from Project Gutenberg can have its
/// licence and their title page in the same file as their first chapter. The licence ends with a
/// line that says so, and after it only prose under a heading of the book itself will do.
fn first_paragraph(blocks: &[Block]) -> Option<String> {
    let mut found = Vec::new();
    collect(blocks, &mut found);
    let Some(start) = found.iter().rposition(|(text, _)| text.starts_with(GUTENBERG_START)) else {
        let mut book = found.into_iter();
        return book.find(|(text, part)| *part == Part::Paragraph && is_sentence(text)).map(|f| f.0);
    };
    let mut is_front = false;
    for (text, part) in found.into_iter().skip(start + 1) {
        match part {
            Part::Heading => is_front = is_front_matter(&text),
            Part::Paragraph if !is_front && is_sentence(&text) && is_prose(&text) => {
                return Some(text);
            }
            _ => {}
        }
    }
    None
}

fn is_front_matter(title: &str) -> bool {
    let title = title.trim().to_lowercase();
    FRONT_MATTER.iter().any(|f| title.starts_with(f))
}

fn is_sentence(text: &str) -> bool {
    text.contains(' ')
        && text.contains(['.', '!', '?', '…', ',', ';', '—', '।'])
        && text.chars().count() >= 16
}

/// Whether this is a paragraph of a book, and not a line of its title page.
fn is_prose(text: &str) -> bool {
    let start: Vec<char> = text.chars().take(MAX_CHARS).collect();
    let capitals = start.iter().filter(|c| c.is_uppercase()).count();
    let is_long = start.len() >= MIN_PROSE_CHARS;
    let is_closed = text.ends_with(['.', '!', '?', '…', '”', '’', '"', '\'', '—', ':', ';', '।']);
    let lower = start.iter().collect::<String>().to_lowercase();
    is_long && is_closed && capitals * 8 < start.len() && !OF_THE_FILE.iter().any(|w| lower.contains(w))
}

/// The words of every block, with what it is.
fn collect(blocks: &[Block], found: &mut Vec<(String, Part)>) {
    for block in blocks {
        let mut text = String::new();
        for inline in &block.inlines {
            if let Inline::Text { text: part, style, .. } = inline {
                // Not the number of a footnote.
                if !style.superscript {
                    text.push_str(part);
                }
            }
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ").replace('\u{AD}', "");
        let part = match block.kind {
            BlockKind::Heading { .. } => Part::Heading,
            BlockKind::Paragraph => Part::Paragraph,
            _ => Part::Other,
        };
        found.push((text, part));
        let inside = found.len();
        collect(&block.children, found);
        if matches!(block.kind, BlockKind::Blockquote | BlockKind::Aside { .. }) {
            found[inside..].iter_mut().for_each(|(_, part)| *part = Part::Other);
        }
    }
}

/// Whether the full stop after `text` belongs to an initial or a title such as `Mr.`
fn is_short_form(text: &[char]) -> bool {
    const TITLES: [&str; 23] = [
        "mr", "mrs", "ms", "dr", "st", "mt", "jr", "sr", "esq", "rev", "hon", "prof", "capt",
        "col", "gen", "lt", "sgt", "maj", "messrs", "mme", "mlle", "vol", "ch",
    ];
    // With the signs of Kannada and other scripts, which are not all letters by themselves.
    let is_part = |c: &char| c.is_alphabetic() || ('\u{900}'..='\u{DFF}').contains(c);
    let start = text.iter().rposition(|c| !is_part(c)).map_or(0, |i| i + 1);
    let word = text[start..].iter().collect::<String>().to_lowercase();
    word != "i" && letters(&word).count() == 1 || TITLES.contains(&word.as_str())
}

/// The first sentence, or its start with an ellipsis if it is long.
fn first_sentences(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len().min(MAX_CHARS) {
        if !matches!(chars[i], '.' | '!' | '?' | '…' | '।') {
            continue;
        }
        let mut end = i + 1;
        while end < chars.len() && matches!(chars[end], '.' | '!' | '?' | '…' | '”' | '’' | '"' | '\'' | ')') {
            end += 1;
        }
        let ends_word = chars.get(end).is_none_or(|c| c.is_whitespace());
        let next_starts = chars.get(end + 1).is_none_or(|c| !c.is_lowercase());
        if ends_word && next_starts && (chars[i] != '.' || !is_short_form(&chars[..i])) {
            return chars[..end].iter().collect();
        }
    }
    if chars.len() <= MAX_CHARS {
        return text.to_string();
    }
    let cut = chars[..MAX_CHARS].iter().rposition(|c| c.is_whitespace()).unwrap_or(MAX_CHARS);
    let start: String = chars[..cut].iter().collect();
    format!("{}…", start.trim_end_matches([',', ';', ':', '—', '-', ' ']))
}

#[cfg(test)]
mod tests {
    use super::{first_paragraph, first_sentences};
    use kruthi_epub::html::html_to_chapter_document;
    use kruthi_epub::ReaderStyle;

    #[test]
    fn stops_at_the_first_real_sentence() {
        assert_eq!(first_sentences("Call me Ishmael. Some years ago"), "Call me Ishmael.");
        assert_eq!(
            first_sentences("“Yes, of course,” said Mrs. Ramsay. “But you’ll have to be up."),
            "“Yes, of course,” said Mrs. Ramsay."
        );
        assert_eq!(first_sentences("“How easy it is!” she thought. Then"), "“How easy it is!” she thought.");
        assert_eq!(first_sentences("ಎರಡು ಮೂರು ವರ್ಷಗಳು ಕಳೆದುಹೋದುವು. ಶೋಭನೆಯು"), "ಎರಡು ಮೂರು ವರ್ಷಗಳು ಕಳೆದುಹೋದುವು.");
        assert_eq!(first_sentences("It was hot. Next day"), "It was hot.");
        assert_eq!(first_sentences("ಅವಳು ಅಮ್ಮ. ನಾನು"), "ಅವಳು ಅಮ್ಮ.");
        assert_eq!(first_sentences("ಬಿ. ಎಂ. ಶ್ರೀ ಬಂದರು. ಆಮೇಲೆ"), "ಬಿ. ಎಂ. ಶ್ರೀ ಬಂದರು.");
        assert_eq!(first_sentences("J. B. Priestley wrote. Then"), "J. B. Priestley wrote.");
        let long = first_sentences(&"word after word ".repeat(40));
        assert!(long.ends_with("word…") || long.ends_with("after…"));
        assert!(long.chars().count() <= 241);
    }

    #[test]
    fn the_licence_and_the_title_page_of_a_gutenberg_book_are_passed_over() {
        let html = "<html><body><header><h2>The Project Gutenberg eBook of Dead Souls</h2>
            <div>This eBook is for the use of anyone anywhere in the United States.</div>
            <p><strong>Title</strong>: Dead Souls, by Nikolai Gogol.</p>
            <div>*** START OF THE PROJECT GUTENBERG EBOOK DEAD SOULS ***</div></header>
            <h1>DEAD SOULS</h1><p>By Nikolai Gogol, with an introduction</p>
            <p>Printed in Great Britain by the Temple Press, at Letchworth, in Hertfordshire.</p>
            <h2>PREFACE</h2><p>These words are about the book, and so they are not its first ones.</p>
            <h2>CHAPTER I</h2><p>To the door of an inn in the provincial town of N. there drew up a
            smart britchka. In it was seated a gentleman.</p></body></html>";
        let doc = html_to_chapter_document(0, "a.xhtml", html, &ReaderStyle::default(), |_| None);
        let first = first_paragraph(&doc.unwrap().blocks).unwrap();
        assert!(first.starts_with("To the door of an inn"), "{first}");
    }
}
