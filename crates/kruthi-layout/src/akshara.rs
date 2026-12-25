//! Written syllables (aksharas): the smallest pieces of text a reader can point at.
//!
//! In Kannada and related scripts several characters are drawn as one shape, as in `ಸ್ತ್ರೀ`.
//! A line, a tap or a highlight must never cut through one. Unicode's grapheme clusters
//! split Kannada conjuncts, so consonants joined by a virama are put together here.

use unicode_segmentation::{GraphemeIndices, UnicodeSegmentation};

const ZWNJ: char = '\u{200C}';
const ZWJ: char = '\u{200D}';

/// `true` for the sign that removes a consonant's vowel, in scripts that form conjuncts.
fn is_virama(ch: char) -> bool {
    matches!(
        ch as u32,
        0x094D | 0x09CD | 0x0A4D | 0x0ACD | 0x0B4D | 0x0C4D | 0x0CCD | 0x0D4D
    )
}

/// `true` for consonants of the scripts covered by [`is_virama`].
fn is_consonant(ch: char) -> bool {
    let cp = ch as u32;
    if !(0x0900..=0x0D7F).contains(&cp) {
        return false;
    }
    matches!(cp, 0x0978..=0x097F | 0x09DC..=0x09DF | 0x09F0 | 0x09F1 | 0x0AF9 | 0x0CDD | 0x0CDE)
        || matches!(cp & 0x7F, 0x15..=0x39)
        // In Malayalam these are fractions.
        || matches!(cp & 0x7F, 0x58..=0x5F) && cp < 0x0D00
}

/// `true` for text in an Indic script, which usually needs taller lines than Latin.
pub(crate) fn is_indic(ch: char) -> bool {
    (0x0900..=0x0DFF).contains(&(ch as u32))
}

/// `true` for a sign that is drawn with the letter before it.
pub(crate) fn is_mark(ch: char) -> bool {
    ['a', ch].iter().collect::<String>().graphemes(true).count() == 1
}

fn is_kannada_letter(ch: char) -> bool {
    matches!(ch as u32, 0x0C85..=0x0CB9 | 0x0CDD..=0x0CE1)
}

/// The consonant at the end of `cluster` joins the one that `next` starts with. Consonants
/// of different scripts do not join.
fn joins(cluster: &str, next: &str) -> bool {
    let last = cluster.chars().rev().find(|&ch| ch != ZWJ);
    let script_block = |ch: char| ch as u32 >> 7;
    match (last, next.chars().next()) {
        (Some(last), Some(next)) => {
            is_virama(last) && is_consonant(next) && script_block(last) == script_block(next)
        }
        _ => false,
    }
}

/// The cluster is a consonant without a vowel, such as the `ಸ್` in `ಬಸ್`.
fn is_dead(cluster: &str) -> bool {
    cluster
        .chars()
        .rev()
        .find(|&ch| ch != ZWJ && ch != ZWNJ)
        .is_some_and(is_virama)
}

/// Iterator over `(byte_start, akshara)`.
pub(crate) struct Aksharas<'a> {
    text: &'a str,
    graphemes: std::iter::Peekable<GraphemeIndices<'a>>,
}

impl<'a> Iterator for Aksharas<'a> {
    type Item = (usize, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let (start, first) = self.graphemes.next()?;
        let mut end = start + first.len();
        let mut last = first;
        while let Some((_, next)) = self.graphemes.next_if(|(_, next)| joins(last, next)) {
            end += next.len();
            last = next;
        }
        Some((start, &self.text[start..end]))
    }
}

pub(crate) fn aksharas(text: &str) -> Aksharas<'_> {
    Aksharas {
        text,
        graphemes: text.grapheme_indices(true).peekable(),
    }
}

/// The letters of `text` as a reader sees them, each with its byte offset. An akshara with
/// all its signs is one letter. For carets, and for dividing words that are too long.
pub fn letters(text: &str) -> impl Iterator<Item = (usize, &str)> {
    aksharas(text)
}

/// Fewest syllables kept together on either side of an added hyphen.
const MIN_SYLLABLES: usize = 2;

/// Byte offsets where a Kannada word may be divided with a hyphen at the end of a line.
///
/// Kannada divides between syllables. At least two stay on each line, and a consonant
/// without a vowel stays with the syllable before it. The `bool` is `true` if the second part
/// starts with joined consonants.
pub(crate) fn kannada_hyphen_points(word: &str, out: &mut Vec<(u32, bool)>) {
    out.clear();
    // Four syllables are at least four letters of three bytes each.
    if word.len() < 12 || word.is_ascii() {
        return;
    }
    // Starts of the syllables in the current stretch of Kannada letters.
    let mut syllables: Vec<(u32, bool)> = Vec::new();
    let mut flush = |syllables: &mut Vec<(u32, bool)>| {
        if syllables.len() >= 2 * MIN_SYLLABLES {
            out.extend_from_slice(&syllables[MIN_SYLLABLES..=syllables.len() - MIN_SYLLABLES]);
        }
        syllables.clear();
    };
    for (start, akshara) in aksharas(word) {
        if !akshara.starts_with(is_kannada_letter) {
            flush(&mut syllables);
        } else if !is_dead(akshara) {
            syllables.push((start as u32, akshara.contains(is_virama)));
        }
    }
    flush(&mut syllables);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<&str> {
        aksharas(text).map(|(_, a)| a).collect()
    }

    fn hyphenate(word: &str) -> String {
        let mut points = Vec::new();
        kannada_hyphen_points(word, &mut points);
        let mut out = String::new();
        let mut from = 0;
        for (p, _) in points {
            let p = p as usize;
            out.push_str(&word[from..p]);
            out.push('-');
            from = p;
        }
        out + &word[from..]
    }

    #[test]
    fn conjuncts_stay_whole() {
        assert_eq!(split("ಕನ್ನಡ"), ["ಕ", "ನ್ನ", "ಡ"]);
        assert_eq!(split("ಸ್ತ್ರೀ"), ["ಸ್ತ್ರೀ"]);
        assert_eq!(split("ಸಂಸ್ಕೃತ"), ["ಸಂ", "ಸ್ಕೃ", "ತ"]);
        assert_eq!(split("ಅರ್ಥ"), ["ಅ", "ರ್ಥ"]);
        assert_eq!(split("ಬಸ್"), ["ಬ", "ಸ್"]);
        // A zero-width joiner keeps the join, a zero-width non-joiner prevents it.
        assert_eq!(split("ರ್\u{200D}ಯ"), ["ರ್\u{200D}ಯ"]);
        assert_eq!(split("ಕ್\u{200C}ಷ"), ["ಕ್\u{200C}", "ಷ"]);
        assert_eq!(split("ಕ್a"), ["ಕ್", "a"]);
        // Letters of two scripts do not join, and Malayalam fractions are not letters.
        assert_eq!(split("ಬಸ್हिन्दी"), ["ಬ", "ಸ್", "हि", "न्दी"]);
        assert_eq!(split("ക്\u{0D58}"), ["ക്", "\u{0D58}"]);
        assert_eq!(split("हिन्दी"), ["हि", "न्दी"]);
        assert_eq!(split("cafe\u{301}"), ["c", "a", "f", "e\u{301}"]);
    }

    #[test]
    fn kannada_divides_between_syllables() {
        assert_eq!(hyphenate("ರಾಜ್ಯದಲ್ಲಿ"), "ರಾಜ್ಯ-ದಲ್ಲಿ");
        assert_eq!(hyphenate("ರಮೇಶನು"), "ರಮೇ-ಶನು");
        assert_eq!(hyphenate("ಸಂಸ್ಕೃತಾಭ್ಯಾಸವನ್ನು"), "ಸಂಸ್ಕೃ-ತಾ-ಭ್ಯಾ-ಸ-ವನ್ನು");
        // Too short, not Kannada, or digits.
        assert_eq!(hyphenate("ಕನ್ನಡ"), "ಕನ್ನಡ");
        assert_eq!(hyphenate("extraordinary"), "extraordinary");
        assert_eq!(hyphenate("೧೨೩೪೫೬"), "೧೨೩೪೫೬");
        // A final consonant without a vowel is not a syllable, and never starts a line.
        assert_eq!(hyphenate("ಕಾಲೇಜಿನಲ್"), "ಕಾಲೇ-ಜಿನಲ್");
        // Punctuation around the word does not count.
        assert_eq!(hyphenate("“ರಮೇಶನು,"), "“ರಮೇ-ಶನು,");
    }
}
