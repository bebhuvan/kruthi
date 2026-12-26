//! Slow work, away from the window: reading files, fitting pictures and counting pages.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;

use kruthi_core::{is_dictionary, CoreLocator, Dictionaries, KruthiEngine, KruthiError, ReaderStyle, Viewport};
use vello_cpu::Pixmap;

use crate::canvas::font_set;
use crate::covers::{self, PictureKey};
use crate::library::{epubs_in, unfinished, Folders};
use crate::looks::{main_colour, Look};
use crate::reader::ChapterText;

/// Pages of a book under one page size and type.
#[derive(Debug, Clone, PartialEq)]
pub struct CountJob {
    pub book_id: String,
    pub file: PathBuf,
    pub key: String,
    pub viewport: Viewport,
    pub style: ReaderStyle,
    /// Also find the pages of these places.
    pub places: Vec<(u32, u32)>,
}

/// Pages of each chapter, and the page of each of [`CountJob::places`] in the whole book,
/// from 1.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Counts {
    pub pages: Vec<u32>,
    pub places: Vec<Option<u32>>,
}

/// What to find out for the [`crate::looks`] of a book: the length of its file, and the
/// colours of its covers.
#[derive(Debug, Clone, PartialEq)]
pub struct LookJob {
    pub book_id: String,
    pub file: Option<PathBuf>,
    pub own: Option<PathBuf>,
    pub chosen: Option<PathBuf>,
}

/// Larger than any picture that people use as a cover, in bytes.
const MAX_COVER_FILE: u64 = 200 << 20;

enum BookJob {
    Import(Vec<PathBuf>),
    Count(CountJob),
    Look(LookJob),
    /// The text of every chapter, to find words in.
    Read { book_id: String, file: PathBuf },
    /// Keep a picture as the cover of a book.
    Cover { book_id: String, from: PathBuf },
}

/// Why a file was not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    CopyProtected,
    Unreadable,
}

/// A file that was read, and copied into the library.
#[derive(Debug, Clone)]
pub struct Arrival {
    /// Fingerprint of the contents, which the names of the files are made from.
    pub id: String,
    pub file: PathBuf,
    pub opening: Option<String>,
}

pub enum Done {
    Picture(PictureKey, Option<Pixmap>),
    Counted { key: String, counts: Counts },
    Looked { book_id: String, look: Look },
    Read { book_id: String, chapters: Vec<ChapterText> },
    Arrived { name: String, result: Result<Arrival, Refusal> },
    /// Whether a picture could be kept as the cover of a book.
    CoverKept { book_id: String, is_kept: bool },
    /// The name of a dictionary that was among the files, unless it could not be read.
    Dictionary(Option<String>),
    /// All files of one import have been handled.
    AllArrived,
}

/// Called after something was sent, so that the window looks for it.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

pub struct Workers {
    books: Sender<BookJob>,
    pictures: Sender<PictureKey>,
    done: Receiver<Done>,
}

impl Workers {
    pub fn start(folders: &Folders, wake: Wake) -> Self {
        let (send, done) = channel();
        let (books, book_jobs) = channel();
        let (pictures, picture_jobs) = channel();
        let reply = move |done| {
            // The window may have closed in the meantime.
            if send.send(done).is_ok() {
                wake();
            }
        };
        let folders = folders.clone();
        let reply_books = reply.clone();
        thread::spawn(move || run_books(&folders, &book_jobs, &reply_books));
        thread::spawn(move || run_pictures(&picture_jobs, &reply));
        Self { books, pictures, done }
    }

    pub fn import(&self, paths: Vec<PathBuf>) {
        let _ = self.books.send(BookJob::Import(paths));
    }

    pub fn count(&self, job: CountJob) {
        let _ = self.books.send(BookJob::Count(job));
    }

    pub fn look(&self, job: LookJob) {
        let _ = self.books.send(BookJob::Look(job));
    }

    pub fn read(&self, book_id: String, file: PathBuf) {
        let _ = self.books.send(BookJob::Read { book_id, file });
    }

    pub fn cover(&self, book_id: String, from: PathBuf) {
        let _ = self.books.send(BookJob::Cover { book_id, from });
    }

    pub fn picture(&self, key: PictureKey) {
        let _ = self.pictures.send(key);
    }

    pub fn next(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }

    /// Wait for the next result. For tests.
    pub fn wait(&self) -> Option<Done> {
        self.done.recv_timeout(std::time::Duration::from_secs(2)).ok()
    }
}

fn run_pictures(jobs: &Receiver<PictureKey>, reply: &impl Fn(Done)) {
    // The last book a picture was taken from, as a page can have several.
    let mut open: Option<(PathBuf, KruthiEngine, String)> = None;
    while let Ok(key) = jobs.recv() {
        let picture = covers::prepare(&key, |file, address| {
            if open.as_ref().is_none_or(|(path, ..)| path != file) {
                let mut engine = KruthiEngine::open_in_memory()?;
                let id = engine.open_book(&file.to_string_lossy())?.book_id;
                open = Some((file.to_path_buf(), engine, id));
            }
            match &open {
                Some((_, engine, id)) => engine.book_resource(id, address),
                None => Err(KruthiError::BookNotOpen(address.to_string())),
            }
        });
        reply(Done::Picture(key, picture));
    }
}

fn run_books(folders: &Folders, jobs: &Receiver<BookJob>, reply: &impl Fn(Done)) {
    // Its own engine, which never touches the library file.
    let Ok(engine) = KruthiEngine::open_in_memory() else { return };
    let mut engine = engine.with_fonts(font_set()).with_cache_capacity(1);
    while let Ok(job) = jobs.recv() {
        match job {
            BookJob::Import(paths) => {
                for path in epubs_in(&paths) {
                    if is_dictionary(&path) {
                        let added = Dictionaries::add_to(&folders.dictionaries(), &path);
                        reply(Done::Dictionary(added.ok().map(|info| info.name)));
                        continue;
                    }
                    let result = import(&mut engine, folders, &path);
                    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned());
                    reply(Done::Arrived { name: name.unwrap_or_default(), result });
                }
                reply(Done::AllArrived);
            }
            BookJob::Cover { book_id, from } => {
                let is_small = std::fs::metadata(&from).is_ok_and(|m| m.len() <= MAX_COVER_FILE);
                let data = is_small.then(|| std::fs::read(&from).ok()).flatten();
                let file = folders.chosen_cover_file(&book_id);
                let is_kept = data.and_then(|data| covers::keep(&data, &file)).is_some();
                reply(Done::CoverKept { book_id, is_kept });
            }
            BookJob::Look(job) => {
                let colour = |file: Option<PathBuf>| {
                    let data = std::fs::read(file?).unwrap_or_default();
                    // Grey for a picture that cannot be read, so that it is not tried again.
                    Some(covers::decode(&data).map_or(0x8a8f96, |picture| main_colour(&picture)))
                };
                // A book that cannot be read has no length, which is not looked for again.
                let words = job.file.map(|file| count_words(&mut engine, &file).unwrap_or(0));
                let look = Look { words, own: colour(job.own), chosen: colour(job.chosen) };
                reply(Done::Looked { book_id: job.book_id, look });
            }
            BookJob::Read { book_id, file } => {
                // Without its file, there is nothing to find in it.
                let chapters = read_text(&mut engine, &file).unwrap_or_default();
                reply(Done::Read { book_id, chapters });
            }
            BookJob::Count(job) => {
                if let Ok(counts) = count(&mut engine, &job) {
                    reply(Done::Counted { key: job.key, counts });
                }
            }
        }
    }
}

fn import(engine: &mut KruthiEngine, folders: &Folders, path: &Path) -> Result<Arrival, Refusal> {
    let refuse = |err| match err {
        KruthiError::DrmProtected => Refusal::CopyProtected,
        _ => Refusal::Unreadable,
    };
    let known_as = engine.open_book(&path.to_string_lossy()).map_err(refuse)?.book_id;
    let opening = engine.opening_words(&known_as).ok().flatten();
    let cover = engine.book_cover(&known_as).ok().flatten();
    engine.close_book(&known_as);
    // Named after what is in it, so that a new edition does not take the old one for itself.
    let id = KruthiEngine::inspect_epub_file(&path.to_string_lossy()).map_err(refuse)?.book_id;
    // Kept with the library, so that the book stays when its download is cleared away.
    let file = folders.book_file(&id);
    if !is_same(path, &file).unwrap_or(false) {
        let unfinished = unfinished(&file);
        std::fs::copy(path, &unfinished).map_err(|_| Refusal::Unreadable)?;
        let written = std::fs::OpenOptions::new().write(true).open(&unfinished).and_then(|f| f.sync_all());
        written.map_err(|_| Refusal::Unreadable)?;
        std::fs::rename(&unfinished, &file).map_err(|_| Refusal::Unreadable)?;
    }
    if let Some(cover) = cover {
        let _ = covers::keep(&cover, &folders.cover_file(&id));
    }
    Ok(Arrival { id, file, opening })
}

/// Whether two files hold the same. The copy in the library can be damaged.
fn is_same(a: &Path, b: &Path) -> std::io::Result<bool> {
    if a.metadata()?.len() != b.metadata()?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (BufReader::new(File::open(a)?), BufReader::new(File::open(b)?));
    loop {
        let (left, right) = (a.fill_buf()?, b.fill_buf()?);
        let len = left.len().min(right.len());
        if left[..len] != right[..len] {
            return Ok(false);
        }
        if len == 0 {
            return Ok(true);
        }
        a.consume(len);
        b.consume(len);
    }
}

fn count_words(engine: &mut KruthiEngine, file: &Path) -> Result<u32, KruthiError> {
    let id = engine.open_book(&file.to_string_lossy())?.book_id;
    let mut words = 0;
    for chapter in 0..engine.chapter_count(&id)? {
        words += engine.chapter_text(&id, chapter).map_or(0, |t| t.split_whitespace().count());
    }
    engine.close_book(&id);
    Ok(u32::try_from(words).unwrap_or(u32::MAX))
}

/// Chapters that cannot be read are empty, so that the others keep their numbers.
fn read_text(engine: &mut KruthiEngine, file: &Path) -> Result<Vec<ChapterText>, KruthiError> {
    let id = engine.open_book(&file.to_string_lossy())?.book_id;
    let chapters = 0..engine.chapter_count(&id)?;
    let texts = chapters.map(|c| ChapterText::new(engine.chapter_text(&id, c).unwrap_or_default()));
    let texts = texts.collect();
    engine.close_book(&id);
    Ok(texts)
}

fn count(engine: &mut KruthiEngine, job: &CountJob) -> Result<Counts, KruthiError> {
    engine.set_reader_style(job.style.clone());
    let id = engine.open_book(&job.file.to_string_lossy())?.book_id;
    let chapters = engine.chapter_count(&id)?;
    let mut pages = Vec::with_capacity(chapters as usize);
    let mut places = vec![None; job.places.len()];
    let mut before = 0;
    for chapter in 0..chapters {
        let count = engine.paginate_chapter(&id, chapter, job.viewport).map_or(1, |c| c.page_count);
        pages.push(count);
        let here = places.iter_mut().zip(&job.places).filter(|(_, p)| p.0 == chapter);
        for (page, &(_, offset)) in here {
            let locator = CoreLocator::new(chapter, offset);
            let found = engine.resolve_locator(&id, locator, job.viewport);
            *page = found.ok().map(|r| before + r.page_index + 1);
        }
        before += count;
    }
    engine.close_book(&id);
    Ok(Counts { pages, places })
}
