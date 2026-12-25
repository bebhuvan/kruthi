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

pub(crate) fn find(source: &dyn BookSource) -> Option<String> {
    let mut fallback = None;
    for index in 0..source.chapter_count().min(MAX_CHAPTERS) {
        let Ok(doc) = source.load_chapter(index, &ReaderStyle::default()) else { continue };
        let length = doc.plain_text.chars().count();
        let Some(first) = first_paragraph(&doc.blocks) else { continue };
        let words = first_sentences(&first);
        let title = doc.title.as_deref().unwrap_or_default().trim().to_lowercase();
        let is_front = FRONT_MATTER.iter().any(|f| title.starts_with(f))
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

/// The first paragraph that reads like a sentence.
fn first_paragraph(blocks: &[Block]) -> Option<String> {
    blocks.iter().find_map(|block| {
        if matches!(block.kind, BlockKind::Paragraph) {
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
            let is_sentence = text.contains(' ')
                && text.contains(['.', '!', '?', '…', ',', ';', '—', '।'])
                && text.chars().count() >= 16;
            return is_sentence.then_some(text);
        }
        match block.kind {
            BlockKind::Heading { .. } | BlockKind::Blockquote | BlockKind::Aside { .. } => None,
            _ => first_paragraph(&block.children),
        }
    })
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
    use super::first_sentences;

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
}
