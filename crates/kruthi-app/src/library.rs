//! The books on this computer and how they stand on their shelves.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

use kruthi_core::{BookCard, BookRecord, KruthiEngine, KruthiError, ReadingProgress, Shelf};

use crate::canvas::is_kannada;
use crate::covers::{self, Cover};

/// Where the app keeps its files.
#[derive(Debug, Clone)]
pub struct Folders {
    pub root: PathBuf,
}

impl Folders {
    pub fn new(root: PathBuf) -> std::io::Result<Self> {
        let folders = Self { root };
        std::fs::create_dir_all(folders.books())?;
        std::fs::create_dir_all(folders.covers())?;
        Ok(folders)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The usual place on this system, or `KRUTHI_HOME`.
    pub fn usual() -> Option<PathBuf> {
        let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        if let Some(home) = var("KRUTHI_HOME") {
            return Some(home);
        }
        if cfg!(target_os = "windows") {
            return var("LOCALAPPDATA").map(|d| d.join("Kruthi"));
        }
        if cfg!(target_os = "macos") {
            return var("HOME").map(|d| d.join("Library/Application Support/Kruthi"));
        }
        var("XDG_DATA_HOME")
            .filter(|d| d.is_absolute())
            .or_else(|| var("HOME").map(|d| d.join(".local/share")))
            .map(|d| d.join("kruthi"))
    }

    pub fn database(&self) -> PathBuf {
        self.root.join("library.sqlite")
    }

    /// The dictionaries that were added. They can be had again, unlike the library.
    pub fn dictionaries(&self) -> PathBuf {
        self.root.join("dictionaries.sqlite")
    }

    pub fn settings(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// See [`crate::looks`].
    pub fn looks(&self) -> PathBuf {
        self.root.join("looks.json")
    }

    /// Cached chapter page counts per book and layout, rebuilt on demand if removed.
    pub fn counts(&self) -> PathBuf {
        self.root.join("counts.json")
    }

    pub fn books(&self) -> PathBuf {
        self.root.join("books")
    }

    pub fn covers(&self) -> PathBuf {
        self.root.join("covers")
    }

    pub fn book_file(&self, book_id: &str) -> PathBuf {
        self.books().join(format!("{}.epub", file_name(book_id)))
    }

    /// Where the file of a book is now. `saved` is its full path, which is wrong once the whole
    /// folder has been moved, such as to another computer.
    fn find_book_file(&self, book_id: &str, saved: Option<&str>) -> PathBuf {
        let Some(saved) = saved else { return self.book_file(book_id) };
        if Path::new(saved).exists() {
            return saved.into();
        }
        let name = saved.rsplit(['/', '\\']).next().unwrap_or_default();
        let moved = self.books().join(name);
        if !name.is_empty() && moved.exists() { moved } else { self.book_file(book_id) }
    }

    /// The cover that came with the book.
    pub fn cover_file(&self, book_id: &str) -> PathBuf {
        self.covers().join(format!("{}.jpg", file_name(book_id)))
    }

    /// The picture that the person chose instead.
    pub fn chosen_cover_file(&self, book_id: &str) -> PathBuf {
        self.covers().join(format!("{}-chosen.jpg", file_name(book_id)))
    }
}

/// A name beside `path` for a file that is not finished, of this process alone.
pub(crate) fn unfinished(path: &Path) -> PathBuf {
    path.with_extension(format!("{}.part", std::process::id()))
}

/// Write a file so that nobody ever finds half of it, even after a crash.
pub(crate) fn write_whole(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let part = unfinished(path);
    let mut file = std::fs::File::create(&part)?;
    file.write_all(data)?;
    // Else the new name can reach the disk before the data does.
    file.sync_all()?;
    std::fs::rename(part, path)
}

/// Like [`write_whole`], with the contents of another file. Does nothing if `to` has them.
pub(crate) fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    if has_same_contents(from, to).unwrap_or(false) {
        return Ok(());
    }
    let part = unfinished(to);
    let mut file = std::fs::File::create(&part)?;
    std::io::copy(&mut std::fs::File::open(from)?, &mut file)?;
    file.sync_all()?;
    std::fs::rename(part, to)
}

fn has_same_contents(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (a, b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (BufReader::new(a), BufReader::new(b));
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let len = left.len().min(right.len());
        if len == 0 {
            return Ok(left.len() == right.len());
        }
        if left[..len] != right[..len] {
            return Ok(false);
        }
        a.consume(len);
        b.consume(len);
    }
}

/// `book_id` as part of a file name. IDs from other devices can hold anything.
fn file_name(book_id: &str) -> String {
    // Not in capitals, which some systems do not tell from small letters, and not a name
    // that Windows keeps for itself, such as `con`.
    let is_plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
    if book_id.len() > 4 && book_id.len() <= 100 && book_id.chars().all(is_plain) {
        return book_id.to_string();
    }
    let hash = |seed: u64| {
        book_id
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64 ^ seed, |h, b| {
                (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            })
    };
    format!("book-{:016x}{:016x}", hash(0), hash(0x9e37_79b9_7f4a_7c15))
}

/// A book as it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    pub is_kannada: bool,
    pub file: PathBuf,
    pub cover: Cover,
    /// The cover that came with it, if any, with its width for a height of 1.
    pub own_cover: Option<f32>,
    pub chosen_cover: Option<f32>,
    pub card: BookCard,
    pub progress: Option<ReadingProgress>,
    pub opened_at: i64,
    pub added_at: i64,
}

impl Book {
    fn new(
        record: BookRecord,
        card: BookCard,
        progress: Option<ReadingProgress>,
        folders: &Folders,
        is_plain: bool,
    ) -> Self {
        let author = record.authors.join(", ");
        let own_cover = covers::ratio(&folders.cover_file(&record.id)).filter(|_| !is_plain);
        let chosen_cover =
            covers::ratio(&folders.chosen_cover_file(&record.id)).filter(|_| !is_plain);
        let cover = Cover::choose(&record.id, card.cover.as_deref(), own_cover, chosen_cover);
        let title = card.title.clone().unwrap_or(record.title);
        let lang_kn = record.language.as_deref().is_some_and(|l| {
            let l = l.trim().to_ascii_lowercase();
            l == "kn" || l.starts_with("kn-") || l == "kan"
        });
        let book_is_kannada = lang_kn
            || is_kannada(&title)
            || card.opening.as_deref().is_some_and(is_kannada);
        Self {
            title,
            author: card.author.clone().unwrap_or(author),
            is_kannada: book_is_kannada,
            file: folders.find_book_file(&record.id, record.file_path.as_deref()),
            cover,
            own_cover,
            chosen_cover,
            card,
            progress,
            opened_at: record.last_opened_at.unwrap_or(0),
            added_at: record.added_at,
            id: record.id,
        }
    }

    /// Started and not finished.
    pub fn is_being_read(&self) -> bool {
        self.progress.as_ref().is_some_and(|p| p.percentage < 0.995)
    }

    /// Read to the end, or marked as finished.
    pub fn is_finished(&self) -> bool {
        self.progress.is_some() && !self.is_being_read()
    }

    /// How much of it has been read, from 0 to 1.
    pub fn part_read(&self) -> f32 {
        self.progress.as_ref().map_or(0.0, |p| p.percentage as f32).clamp(0.0, 1.0)
    }

    /// Width of the cover for a height of 1.
    pub fn cover_ratio(&self) -> f32 {
        match self.cover {
            Cover::Own => self.own_cover,
            Cover::Chosen => self.chosen_cover,
            Cover::Plain(_) => None,
        }
        .unwrap_or(covers::PLAIN_RATIO)
    }

    /// The title without what is only explained after it, for a shelf.
    pub fn short_title(&self) -> &str {
        short_title(&self.title)
    }

    /// For ordering by title, as in a library.
    pub fn sort_key(&self) -> String {
        let title = self.title.to_lowercase();
        let rest = ["the ", "a ", "an "].iter().find_map(|a| title.strip_prefix(a));
        rest.unwrap_or(&title).trim_start_matches(['“', '‘', '"', '\'']).to_string()
    }
}

/// Which shelf a row of books is.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ShelfKind {
    /// Books being read, taken from their own shelves for the time being.
    Now,
    /// Books that have not been put on a shelf.
    New,
    Named(String),
    /// Books that were read to the end, from every shelf.
    Finished,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub kind: ShelfKind,
    pub name: String,
    /// Indices in [`Library::books`].
    pub books: Vec<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct Library {
    /// Ordered by title.
    pub books: Vec<Book>,
    pub shelves: Vec<Shelf>,
}

impl Library {
    /// With `all_plain`, books are shown as if they had come without a cover.
    pub fn load(
        engine: &KruthiEngine,
        folders: &Folders,
        all_plain: bool,
    ) -> Result<Self, KruthiError> {
        let mut cards: HashMap<String, BookCard> =
            engine.list_book_cards()?.into_iter().map(|c| (c.book_id.clone(), c)).collect();
        let mut books = Vec::new();
        for record in engine.list_library()? {
            let card = cards.remove(&record.id).unwrap_or_else(|| BookCard {
                book_id: record.id.clone(),
                ..BookCard::default()
            });
            let progress = engine.get_reading_progress(&record.id)?;
            books.push(Book::new(record, card, progress, folders, all_plain));
        }
        books.sort_by_cached_key(|b| (b.sort_key(), b.author.clone(), b.id.clone()));
        Ok(Self { books, shelves: engine.list_shelves()? })
    }

    pub fn index(&self, book_id: &str) -> Option<usize> {
        self.books.iter().position(|b| b.id == book_id)
    }

    pub fn get(&self, book_id: &str) -> Option<&Book> {
        self.index(book_id).map(|i| &self.books[i])
    }

    /// The shelves from top to bottom. Every book is on exactly one of them.
    pub fn rows(&self) -> Vec<Row> {
        let mut now: Vec<usize> =
            (0..self.books.len()).filter(|&i| self.books[i].is_being_read()).collect();
        now.sort_by_key(|&i| {
            std::cmp::Reverse(self.books[i].progress.as_ref().map_or(0, |p| p.updated_at))
        });
        let is_on = |book: &Book, shelf: Option<&str>| {
            let known = book.card.shelf_id.as_deref();
            book.progress.is_none() && known == shelf
        };
        let on = |shelf: Option<&str>| -> Vec<usize> {
            (0..self.books.len()).filter(|&i| is_on(&self.books[i], shelf)).collect()
        };
        let mut rows = Vec::new();
        if !now.is_empty() {
            rows.push(Row { kind: ShelfKind::Now, name: "Reading".into(), books: now });
        }
        let mut new = on(None);
        if !new.is_empty() {
            new.sort_by_key(|&i| std::cmp::Reverse(self.books[i].added_at));
            rows.push(Row { kind: ShelfKind::New, name: "New".into(), books: new });
        }
        for shelf in &self.shelves {
            rows.push(Row {
                kind: ShelfKind::Named(shelf.id.clone()),
                name: shelf.name.clone(),
                books: on(Some(&shelf.id)),
            });
        }
        let mut finished: Vec<usize> =
            (0..self.books.len()).filter(|&i| self.books[i].is_finished()).collect();
        if !finished.is_empty() {
            // In the order in which they were read, so that the shelf grows to the right.
            finished.sort_by_key(|&i| self.books[i].progress.as_ref().map_or(0, |p| p.updated_at));
            rows.push(Row { kind: ShelfKind::Finished, name: "Finished".into(), books: finished });
        }
        rows
    }

    /// Whether no book belongs to a shelf, not even one that is being read or finished.
    pub fn is_unused(&self, shelf_id: &str) -> bool {
        !self.books.iter().any(|b| b.card.shelf_id.as_deref() == Some(shelf_id))
    }

    /// How many books of a shelf are on Reading and Finished for the time being.
    pub fn elsewhere_on(&self, shelf_id: &str) -> (usize, usize) {
        let belongs = |b: &&Book| b.card.shelf_id.as_deref() == Some(shelf_id);
        let reading = self.books.iter().filter(belongs).filter(|b| b.is_being_read()).count();
        let finished = self.books.iter().filter(belongs).filter(|b| b.is_finished()).count();
        (reading, finished)
    }

    /// Books that belong to a shelf, including those on Reading or Finished.
    pub fn books_of_shelf(&self, shelf_id: &str) -> Vec<String> {
        self.books
            .iter()
            .filter(|b| b.card.shelf_id.as_deref() == Some(shelf_id))
            .map(|b| b.id.clone())
            .collect()
    }

    /// The colours of the plain covers added last.
    pub fn recent_colours(&self, count: usize) -> Vec<usize> {
        let mut plain: Vec<(i64, usize)> = self
            .books
            .iter()
            .filter_map(|b| match b.cover {
                Cover::Plain(colour) => Some((b.added_at, colour)),
                _ => None,
            })
            .collect();
        plain.sort_by_key(|&(added_at, _)| std::cmp::Reverse(added_at));
        plain.into_iter().take(count).map(|(_, colour)| colour).collect()
    }

    /// Books whose title or author has all the words of `query`.
    pub fn find(&self, query: &str) -> Vec<usize> {
        let words = search_words(query);
        let matches = |book: &Book| has_words(&format!("{} {}", book.title, book.author), &words);
        (0..self.books.len()).filter(|&i| matches(&self.books[i])).collect()
    }
}

/// Why a user shelf should not be given `name`, when Kruthi already uses it for an automatic row.
pub fn reserved_shelf_reason(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("reading") {
        Some("Kruthi already has a Reading shelf for books you have started.")
    } else if name.eq_ignore_ascii_case("new") {
        Some("Kruthi already puts new books on New.")
    } else if name.eq_ignore_ascii_case("finished") {
        Some("Kruthi already has a Finished shelf for books you have read.")
    } else {
        None
    }
}

fn short_title(title: &str) -> &str {
    let ends = [": ", " : ", " / ", "; "].iter().filter_map(|mark| title.find(mark));
    let Some(end) = ends.min().filter(|&end| end > 2) else { return title };
    // Volumes of one work are told apart by what comes after.
    let rest = title[end..].to_lowercase();
    let is_volume = rest.contains(|c: char| c.is_numeric())
        || rest.split(|c: char| !c.is_alphabetic()).any(|w| matches!(w, "vol" | "volume" | "part" | "book"));
    if is_volume { title } else { title[..end].trim_end() }
}

/// A number in the numerals of a book's own script.
pub fn numerals(n: u32, title: &str) -> String {
    let own = |c: char| match c.to_digit(10) {
        Some(digit) if is_kannada(title) => char::from_u32(0xCE6 + digit).unwrap_or(c),
        _ => c,
    };
    n.to_string().chars().map(own).collect()
}

/// Where the reader is, in the script of the book.
pub fn place_words(page: u32, pages: u32, title: &str) -> String {
    let (page, pages) = (numerals(page, title), numerals(pages, title));
    if is_kannada(title) { format!("ಪುಟ {page} / {pages}") } else { format!("Page {page} of {pages}") }
}

/// The words of a search, for [`has_words`].
pub(crate) fn search_words(query: &str) -> Vec<String> {
    query.split_whitespace().map(plain_letters).collect()
}

pub(crate) fn has_words(text: &str, words: &[String]) -> bool {
    let text = plain_letters(text);
    words.iter().all(|w| text.contains(w.as_str()))
}

/// Lower case and without the accents of European languages, so `bronte` finds Brontë.
fn plain_letters(text: &str) -> String {
    text.to_lowercase().chars().map(plain_letter).collect()
}

/// A small letter without its accent.
pub(crate) fn plain_letter(c: char) -> char {
    match c {
        'à'..='å' | 'ā' | 'ă' => 'a',
        'ç' | 'č' | 'ć' => 'c',
        'è'..='ë' | 'ē' | 'ě' => 'e',
        'ì'..='ï' | 'ī' => 'i',
        'ñ' | 'ń' => 'n',
        'ò'..='ö' | 'ø' | 'ō' => 'o',
        'ù'..='ü' | 'ū' => 'u',
        'š' | 'ś' | 'ṣ' | 'ş' => 's',
        'ž' | 'ż' | 'ź' => 'z',
        '’' | '‘' => '\'',
        '“' | '”' => '"',
        c => c,
    }
}

/// EPUB files in `paths`, looking inside folders.
pub fn epubs_in(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn visit(path: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let is_hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
        if path.is_dir() {
            // Not through links, which can lead in circles.
            if depth > 12 || (depth > 0 && (is_hidden || path.is_symlink())) {
                return;
            }
            let Ok(entries) = std::fs::read_dir(path) else { return };
            let mut inside: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            inside.sort();
            inside.iter().for_each(|p| visit(p, depth + 1, out));
        } else if depth == 0
            || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("epub")) && !is_hidden
        {
            out.push(path.to_path_buf());
        }
    }
    let mut out = Vec::new();
    paths.iter().for_each(|p| visit(p, 0, &mut out));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_are_short_on_a_shelf() {
        for (title, short) in [
            ("The French Revolution: A History", "The French Revolution"),
            ("The Chartreuse of Parma / Translated from the French", "The Chartreuse of Parma"),
            ("A Doll's House : a play", "A Doll's House"),
            ("Moby-Dick; or, The Whale", "Moby-Dick"),
            ("Middlemarch: Volume Two", "Middlemarch: Volume Two"),
            ("Poems: 1890", "Poems: 1890"),
            ("ವಚನಗಳು", "ವಚನಗಳು"),
        ] {
            assert_eq!(short_title(title), short);
        }
    }

    #[test]
    fn kannada_books_are_counted_in_kannada() {
        assert_eq!(place_words(40, 212, "ವಚನಗಳು"), "ಪುಟ ೪೦ / ೨೧೨");
        assert_eq!(place_words(40, 212, "The Garden Party"), "Page 40 of 212");
    }
}
