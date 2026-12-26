//! Dictionaries that a person has added, and what words mean in them.
//!
//! They are kept in a file of their own beside the library, as they can be had again at any
//! time. A dictionary comes as a zip file of plain text, made by `tools/dictionaries`: what it
//! is in `dictionary.json`, a meaning on each line of `words.tsv`, and in `forms.tsv` forms
//! such as "ran" with the word they belong to. Nothing in it is trusted.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use rusqlite::{params, Connection};
use serde::Deserialize;

use crate::error::{Result, StoreError};
use crate::schema::to_search_form;

/// The version of the file format that is understood.
const FORMAT: u32 = 1;
/// More than any real dictionary has, in bytes, when unpacked.
const MAX_PART: u64 = 100 << 20;
const MAX_LINES: usize = 2_000_000;
const MAX_ABOUT: u64 = 64 << 10;
/// Words that are given for one that was looked up.
const MOST_WORDS: usize = 3;
/// Longer than any word, in characters.
const MAX_WORD: usize = 80;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS dictionaries (
    language TEXT PRIMARY KEY NOT NULL,
    name     TEXT NOT NULL,
    credit   TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS meanings (
    id       INTEGER PRIMARY KEY,
    language TEXT NOT NULL,
    key      TEXT NOT NULL,
    word     TEXT NOT NULL,
    sound    TEXT NOT NULL,
    kind     TEXT NOT NULL,
    meaning  TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS meanings_by_key ON meanings (language, key);
CREATE TABLE IF NOT EXISTS forms (
    language TEXT NOT NULL,
    form     TEXT NOT NULL,
    key      TEXT NOT NULL,
    PRIMARY KEY (language, form, key)
) WITHOUT ROWID;
";

/// What a dictionary says it is.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct DictionaryInfo {
    /// Such as `kn`.
    pub language: String,
    pub name: String,
    /// Who made it, and its licence, to show with its meanings.
    pub credit: String,
}

#[derive(Deserialize)]
struct About {
    format: u32,
    #[serde(flatten)]
    info: DictionaryInfo,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meaning {
    /// Such as "noun", or empty.
    pub kind: String,
    pub text: String,
}

/// A word with everything it means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WordEntry {
    pub word: String,
    /// How it is said, or empty.
    pub sound: String,
    pub meanings: Vec<Meaning>,
}

pub struct Dictionaries {
    conn: Connection,
}

fn bad(why: impl std::fmt::Display) -> StoreError {
    StoreError::InvalidInput(format!("not a dictionary: {why}"))
}

/// Whether a file is meant to be a dictionary. It can still turn out to be a broken one.
pub fn is_dictionary(path: &Path) -> bool {
    let archive = File::open(path).ok().and_then(|f| zip::ZipArchive::new(f).ok());
    archive.is_some_and(|a| a.index_for_name("dictionary.json").is_some())
}

fn read_part(archive: &mut zip::ZipArchive<File>, name: &str, most: u64) -> Result<String> {
    let part = archive.by_name(name).map_err(bad)?;
    let mut text = String::new();
    part.take(most + 1).read_to_string(&mut text).map_err(bad)?;
    if text.len() as u64 > most {
        return Err(bad(format!("{name} is too large")));
    }
    Ok(text)
}

/// How words are compared: in small letters, and written in one way.
fn key(word: &str) -> String {
    // Joiners only change how letters are drawn, and are often left out.
    let word = word.replace(['\u{200C}', '\u{200D}', '\u{AD}'], "");
    to_search_form(&word.replace(['’', 'ʼ'], "'").to_lowercase())
}

fn is_damaged(err: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(err.sqlite_error_code(), Some(DatabaseCorrupt | NotADatabase))
}

impl Dictionaries {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::with(Connection::open(path)?)
    }

    /// Open the file at `path` and add a dictionary to it. If the file is damaged it is made
    /// anew, as all that was in it can be had again.
    pub fn add_to(path: &Path, dictionary: &Path) -> Result<DictionaryInfo> {
        let add = || Self::open(path)?.add(dictionary);
        match add() {
            Err(StoreError::Sqlite(err)) if is_damaged(&err) => {
                for ending in ["", "-wal", "-shm"] {
                    let mut file = path.as_os_str().to_owned();
                    file.push(ending);
                    let _ = std::fs::remove_file(file);
                }
                add()
            }
            result => result,
        }
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::with(Connection::open_in_memory()?)
    }

    fn with(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self { conn })
    }

    pub fn list(&self) -> Result<Vec<DictionaryInfo>> {
        let mut rows =
            self.conn.prepare("SELECT language, name, credit FROM dictionaries ORDER BY language")?;
        let all = rows.query_map([], |r| {
            Ok(DictionaryInfo { language: r.get(0)?, name: r.get(1)?, credit: r.get(2)? })
        })?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    /// Add the dictionary in a file, in the place of any other for its language. Either all of
    /// it is added, or nothing changes.
    pub fn add(&mut self, path: &Path) -> Result<DictionaryInfo> {
        let mut archive = zip::ZipArchive::new(File::open(path).map_err(bad)?).map_err(bad)?;
        let about: About = serde_json::from_str(&read_part(&mut archive, "dictionary.json", MAX_ABOUT)?)
            .map_err(bad)?;
        if about.format != FORMAT {
            return Err(bad("it is for another version of Kruthi"));
        }
        let info = about.info;
        if info.language.is_empty() || info.name.is_empty() {
            return Err(bad("it does not say what it is"));
        }
        let words = read_part(&mut archive, "words.tsv", MAX_PART)?;
        let forms = read_part(&mut archive, "forms.tsv", MAX_PART)?;

        if words.lines().count() > MAX_LINES || forms.lines().count() > MAX_LINES {
            return Err(bad("it has too many words"));
        }

        let tx = self.conn.transaction()?;
        for table in ["dictionaries", "meanings", "forms"] {
            tx.execute(&format!("DELETE FROM {table} WHERE language = ?1"), [&info.language])?;
        }
        {
            let mut add = tx.prepare(
                "INSERT INTO meanings (language, key, word, sound, kind, meaning)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for (i, line) in words.lines().enumerate() {
                let parts: Vec<&str> = line.split('\t').collect();
                let &[word, sound, kind, meaning] = &parts[..] else {
                    return Err(bad(format!("line {} of its words", i + 1)));
                };
                add.execute(params![info.language, key(word), word, sound, kind, meaning])?;
            }
            let mut add = tx.prepare("INSERT OR IGNORE INTO forms (language, form, key) VALUES (?1, ?2, ?3)")?;
            for (i, line) in forms.lines().enumerate() {
                let (form, word) =
                    line.split_once('\t').ok_or_else(|| bad(format!("line {} of its forms", i + 1)))?;
                add.execute(params![info.language, key(form), key(word)])?;
            }
        }
        tx.execute(
            "INSERT INTO dictionaries (language, name, credit) VALUES (?1, ?2, ?3)",
            params![info.language, info.name, info.credit],
        )?;
        tx.commit()?;
        Ok(info)
    }

    /// What `text` means, with the words it is a form of. Empty if it is not known.
    pub fn look_up(&self, language: &str, text: &str) -> Result<Vec<WordEntry>> {
        let text = text.trim_matches(|c: char| !c.is_alphanumeric() && !is_sign(c));
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() || text.chars().count() > MAX_WORD {
            return Ok(Vec::new());
        }
        let text = key(&text);
        let mut found = self.entries(language, &text)?;
        for word in self.words_of(language, &text)? {
            found.extend(self.entries(language, &word)?);
        }
        let guesses = match language {
            "en" => english_words(&text, !found.is_empty()),
            "kn" if found.is_empty() => kannada_words(&text),
            _ => Vec::new(),
        };
        for guess in guesses {
            found.extend(self.entries(language, &guess)?);
            // The longest part of a Kannada word is the best guess, and the only good one.
            if language == "kn" && !found.is_empty() {
                break;
            }
        }
        let mut seen = std::collections::HashSet::new();
        found.retain(|entry| seen.insert(entry.word.clone()));
        found.truncate(MOST_WORDS);
        Ok(found)
    }

    fn words_of(&self, language: &str, form: &str) -> Result<Vec<String>> {
        let mut rows =
            self.conn.prepare_cached("SELECT key FROM forms WHERE language = ?1 AND form = ?2")?;
        let words = rows.query_map([language, form], |r| r.get(0))?;
        Ok(words.collect::<rusqlite::Result<_>>()?)
    }

    fn entries(&self, language: &str, key: &str) -> Result<Vec<WordEntry>> {
        let mut rows = self.conn.prepare_cached(
            "SELECT word, sound, kind, meaning FROM meanings
             WHERE language = ?1 AND key = ?2 ORDER BY id",
        )?;
        let mut rows = rows.query([language, key])?;
        let mut entries: Vec<WordEntry> = Vec::new();
        while let Some(row) = rows.next()? {
            let word: String = row.get(0)?;
            let meaning = Meaning { kind: row.get(2)?, text: row.get(3)? };
            match entries.iter_mut().find(|e| e.word == word) {
                Some(entry) => entry.meanings.push(meaning),
                None => entries.push(WordEntry { word, sound: row.get(1)?, meanings: vec![meaning] }),
            }
        }
        Ok(entries)
    }
}

/// Kannada signs, which are not letters by themselves.
fn is_sign(c: char) -> bool {
    ('\u{C80}'..='\u{CFF}').contains(&c)
}

/// The words that an English one could be a form of, by its ending. Those that are not words
/// are not found. If the word itself is known, only what is likely to help.
fn english_words(text: &str, is_known: bool) -> Vec<String> {
    const ENDINGS: [(&str, &[&str]); 11] = [
        ("'s", &[""]),
        ("s'", &["s", ""]),
        ("ies", &["y"]),
        ("ied", &["y"]),
        ("ing", &["", "e"]),
        ("ed", &["", "e"]),
        ("est", &["", "e"]),
        ("er", &["", "e"]),
        ("es", &["", "e"]),
        ("s", &[""]),
        ("ly", &["", "le"]),
    ];
    let mut words = Vec::new();
    for (ending, instead) in ENDINGS {
        let Some(stem) = text.strip_suffix(ending).filter(|s| s.chars().count() >= 2) else { continue };
        // "News" is not more than one "new".
        if is_known && !matches!(ending, "ing" | "ed") {
            continue;
        }
        words.extend(instead.iter().map(|end| format!("{stem}{end}")));
        // Such as "stopped".
        let mut last = stem.chars().rev();
        if let (Some(a), Some(b)) = (last.next(), last.next()) {
            if a == b && !"aeiou".contains(a) {
                words.push(stem[..stem.len() - a.len_utf8()].to_string());
            }
        }
    }
    words
}

/// The words that a Kannada one could begin with, longest first. What is added to a word
/// follows it, and takes the place of an ು at its end: ಊರು, ಊರಿನಲ್ಲಿ.
fn kannada_words(text: &str) -> Vec<String> {
    const VIRAMA: char = '\u{CCD}';
    const U: char = '\u{CC1}';
    let is_letter = |c: char| matches!(c, '\u{C85}'..='\u{CB9}' | '\u{CDD}'..='\u{CE1}');
    let is_consonant = |c: char| matches!(c, '\u{C95}'..='\u{CB9}');
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    for cut in (1..chars.len()).rev() {
        let (stem, next) = (&chars[..cut], chars[cut]);
        let last = stem[cut - 1];
        // Letters that are not joined to the one before.
        let count = (0..cut).filter(|&i| is_letter(stem[i]) && (i == 0 || stem[i - 1] != VIRAMA)).count();
        if count < 2 || last == VIRAMA {
            continue;
        }
        let stem: String = stem.iter().collect();
        if is_letter(next) {
            words.push(stem);
        } else if is_consonant(last) {
            words.push(format!("{stem}{U}"));
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;

    use super::*;

    fn file(name: &str, parts: &[(&str, &str)]) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("kruthi-dictionary-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join(name);
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        for (part, text) in parts {
            zip.start_file(*part, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    fn with(language: &str, words: &str, forms: &str) -> Dictionaries {
        let about = format!(r#"{{"format":1,"language":"{language}","name":"N","credit":"C","more":1}}"#);
        let parts = [("dictionary.json", about.as_str()), ("words.tsv", words), ("forms.tsv", forms)];
        let path = file(&format!("{language}-{}.zip", words.len()), &parts);
        assert!(is_dictionary(&path));
        let mut all = Dictionaries::open_in_memory().unwrap();
        // A second time takes the place of the first.
        all.add(&path).unwrap();
        assert_eq!(all.add(&path).unwrap().language, language);
        std::fs::remove_file(path).unwrap();
        assert_eq!(all.list().unwrap().len(), 1);
        all
    }

    fn found(all: &Dictionaries, language: &str, text: &str) -> Vec<String> {
        all.look_up(language, text).unwrap().into_iter().map(|e| e.word).collect()
    }

    #[test]
    fn english_words_are_found_in_all_their_forms() {
        let words = ["run", "lounge", "stop", "city", "find", "found", "news", "new", "Pole", "give up", "gentle"];
        let words: String = words.iter().map(|w| format!("{w}\t\tnoun\tof {w}\n")).collect();
        let all = with("en", &words, "found\tfind\nran\trun\n");
        for (text, word) in [
            ("“Ran,”", "run"),
            ("lounged", "lounge"),
            ("stopping", "stop"),
            ("cities", "city"),
            ("the’s", ""),
            ("news", "news"),
            ("Give  up", "give up"),
            ("city’s", "city"),
            ("POLES", "Pole"),
            ("sto\u{AD}pped", "stop"),
            ("…", ""),
        ] {
            assert_eq!(found(&all, "en", text).join(" "), word, "{text}");
        }
        assert_eq!(found(&all, "en", "found"), ["found", "find"]);
        assert!(found(&all, "kn", "run").is_empty());
    }

    #[test]
    fn kannada_words_are_found_without_what_was_added_to_them() {
        let words = ["ಮನೆ", "ಮರ", "ಮರು", "ಊರು", "ಮಾಡು", "ಪುಸ್ತಕ", "ಕೊಠಡಿ", "ಓದು"];
        let words: String = words.iter().map(|w| format!("{w}\ts\tnoun\tm\n")).collect();
        let all = with("kn", &words, "");
        for (text, word) in [
            ("ಮನೆ.", "ಮನೆ"),
            ("ಮನೆಯಲ್ಲಿ", "ಮನೆ"),
            ("ಮರವನ್ನು", "ಮರ"),
            ("ಊರಿನಲ್ಲಿ", "ಊರು"),
            ("ಮಾಡಿದನು", "ಮಾಡು"),
            ("ಪುಸ್ತಕದ", "ಪುಸ್ತಕ"),
            ("ಕೊಠಡಿಯಲ್ಲಿ", "ಕೊಠಡಿ"),
            // With its vowel typed in two parts.
            ("ಕ\u{CC6}\u{CC2}ಠಡಿ", "ಕೊಠಡಿ"),
            ("ಓದುತ್ತಾಳೆ", "ಓದು"),
            ("ಮಲೆನಾಡು", ""),
        ] {
            assert_eq!(found(&all, "kn", text).join(" "), word, "{text}");
        }
    }

    #[test]
    fn a_broken_dictionary_changes_nothing() {
        let mut all = with("en", "run\t\tverb\tgo fast\n", "");
        let about = r#"{"format":1,"language":"en","name":"N","credit":"C"}"#;
        let later = about.replace(":1", ":2");
        for (name, about, words) in [
            ("line.zip", about, "ran\t\tverb\tgo\nbroken\n"),
            ("later.zip", &later, "ran\t\tverb\tgo\n"),
            ("about.zip", "{}", ""),
        ] {
            let path = file(name, &[("dictionary.json", about), ("words.tsv", words), ("forms.tsv", "")]);
            assert!(all.add(&path).is_err(), "{name}");
            std::fs::remove_file(path).unwrap();
        }
        assert_eq!(found(&all, "en", "run"), ["run"]);
        let other = file("other.zip", &[("mimetype", "application/epub+zip")]);
        assert!(!is_dictionary(&other) && all.add(&other).is_err());
        std::fs::remove_file(other).unwrap();
    }

    #[test]
    fn joiners_make_no_difference() {
        let kn = with("kn", "ಹಾಲ್\u{200C}ಗಡಲು\t\tnoun\tthe sea of milk\n", "");
        for word in ["ಹಾಲ್ಗಡಲು", "ಹಾಲ್\u{200C}ಗಡಲು"] {
            assert_eq!(kn.look_up("kn", word).unwrap().len(), 1, "{word}");
        }
    }

    #[test]
    fn a_damaged_file_is_made_anew() {
        let about = r#"{"format":1,"language":"en","name":"N","credit":"C"}"#;
        let good = file("good.zip", &[("dictionary.json", about), ("words.tsv", "a\t\t\tb\n"), ("forms.tsv", "")]);
        let path = good.with_file_name("damaged.sqlite");
        std::fs::write(&path, "This was a dictionary once, but not any more. ".repeat(200)).unwrap();
        Dictionaries::add_to(&path, &good).unwrap();
        assert_eq!(Dictionaries::open(&path).unwrap().look_up("en", "a").unwrap().len(), 1);
    }
}
