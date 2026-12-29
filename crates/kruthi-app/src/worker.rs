//! Slow work, away from the window: reading files, fitting pictures and counting pages.

use std::collections::{HashMap, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use kruthi_core::{is_dictionary, Dictionaries, KruthiEngine, KruthiError, ReaderStyle, Viewport};
use serde::{Deserialize, Serialize};
use vello_cpu::Pixmap;

use crate::canvas::font_set;
use crate::covers::{self, PictureKey};
use crate::library::{copy_whole, epubs_in, Folders};
use crate::looks::{main_colour, Look};
use crate::reader::{ChapterText, Place};

/// Pages of a book under one page size and type.
#[derive(Debug, Clone, PartialEq)]
pub struct CountJob {
    pub book_id: String,
    pub file: PathBuf,
    pub key: String,
    pub viewport: Viewport,
    pub style: ReaderStyle,
    /// Also find the pages of these places.
    pub places: Vec<Place>,
}

/// Pages of each chapter, and the page of each of [`CountJob::places`] in the whole book,
/// from 1.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// The book of this [`CountJob::key`] cannot be read.
    NotCounted { key: String },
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

/// Priority queue for book jobs so interactive work (`Import`, `Read`, `Cover`) never waits
/// behind slow full-book `Count` jobs, and stale `Count` jobs cancel immediately on resize.
#[derive(Default)]
struct QueueState {
    interactive: VecDeque<BookJob>,
    looks: VecDeque<LookJob>,
    counts: VecDeque<(u64, CountJob)>,
    count_gen: HashMap<String, u64>,
    closed: bool,
}

struct BookQueue {
    state: Mutex<QueueState>,
    ready: Condvar,
}

impl BookQueue {
    fn new() -> Self {
        Self { state: Mutex::new(QueueState::default()), ready: Condvar::new() }
    }

    fn push_interactive(&self, job: BookJob) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.interactive.push_back(job);
        self.ready.notify_one();
    }

    fn push_look(&self, job: LookJob) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.looks.push_back(job);
        self.ready.notify_one();
    }

    fn push_count(&self, job: CountJob) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        // Cancel any superseded whole-book count for the same book (different viewport/style)
        // without disturbing explicit-places counts (e.g. notebook export).
        let current = if job.places.is_empty() {
            let gen = s.count_gen.entry(job.book_id.clone()).or_insert(0);
            *gen += 1;
            let current = *gen;
            s.counts.retain(|(_, queued)| queued.book_id != job.book_id || !queued.places.is_empty());
            current
        } else {
            0
        };
        s.counts.push_back((current, job));
        self.ready.notify_one();
    }

    fn pop(&self) -> Option<(Option<u64>, BookJob)> {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(job) = s.interactive.pop_front() {
                return Some((None, job));
            }
            if let Some(job) = s.looks.pop_front() {
                return Some((None, BookJob::Look(job)));
            }
            if let Some((gen, job)) = s.counts.pop_front() {
                return Some((Some(gen), BookJob::Count(job)));
            }
            if s.closed {
                return None;
            }
            s = self.ready.wait(s).unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn is_count_stale(&self, book_id: &str, gen: u64) -> bool {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.closed || s.count_gen.get(book_id).copied().unwrap_or(0) != gen
    }

    fn close(&self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.closed = true;
        self.ready.notify_all();
    }
}

pub struct Workers {
    books: Arc<BookQueue>,
    pictures: Sender<PictureKey>,
    done: Receiver<Done>,
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.books.close();
    }
}

impl Workers {
    pub fn start(folders: &Folders, wake: Wake) -> Self {
        let (send, done) = channel();
        let books = Arc::new(BookQueue::new());
        let (pictures, picture_jobs) = channel();
        let reply = move |done| {
            // The window may have closed in the meantime.
            if send.send(done).is_ok() {
                wake();
            }
        };
        let folders = folders.clone();
        let reply_books = reply.clone();
        let book_jobs = Arc::clone(&books);
        thread::spawn(move || run_books(&folders, &book_jobs, &reply_books));
        thread::spawn(move || run_pictures(&picture_jobs, &reply));
        Self { books, pictures, done }
    }

    pub fn import(&self, paths: Vec<PathBuf>) {
        self.books.push_interactive(BookJob::Import(paths));
    }

    pub fn count(&self, job: CountJob) {
        self.books.push_count(job);
    }

    pub fn look(&self, job: LookJob) {
        self.books.push_look(job);
    }

    pub fn read(&self, book_id: String, file: PathBuf) {
        self.books.push_interactive(BookJob::Read { book_id, file });
    }

    pub fn cover(&self, book_id: String, from: PathBuf) {
        self.books.push_interactive(BookJob::Cover { book_id, from });
    }

    pub fn picture(&self, key: PictureKey) {
        let _ = self.pictures.send(key);
    }

    pub fn next(&self) -> Option<Done> {
        self.done.try_recv().ok()
    }

    /// Wait for the next result. For tests.
    pub fn wait(&self) -> Option<Done> {
        self.done.recv_timeout(std::time::Duration::from_secs(10)).ok()
    }
}

fn run_pictures(jobs: &Receiver<PictureKey>, reply: &impl Fn(Done)) {
    // The last book a picture was taken from, as a page can have several.
    let mut open: Option<(PathBuf, KruthiEngine, String)> = None;
    while let Ok(key) = jobs.recv() {
        let picture = catch_unwind(AssertUnwindSafe(|| covers::prepare(&key, |file, address| {
            if open.as_ref().is_none_or(|(path, ..)| path != file) {
                let mut engine = KruthiEngine::open_in_memory()?;
                let id = engine.open_book(&file.to_string_lossy())?.book_id;
                open = Some((file.to_path_buf(), engine, id));
            }
            match &open {
                Some((_, engine, id)) => engine.book_resource(id, address),
                None => Err(KruthiError::BookNotOpen(address.to_string())),
            }
        })));
        if picture.is_err() {
            open = None;
        }
        reply(Done::Picture(key, picture.ok().flatten()));
    }
}

/// An engine of the worker's own, which never touches the library file.
fn new_engine() -> Result<KruthiEngine, KruthiError> {
    Ok(KruthiEngine::open_in_memory()?.with_fonts(font_set()).with_cache_capacity(1))
}

/// Do one piece of work. A file that brings it down must not stop all work after it, so the
/// answer is `None` then, and the engine is a new one.
fn guarded<T>(engine: &mut KruthiEngine, work: impl FnOnce(&mut KruthiEngine) -> T) -> Option<T> {
    let done = catch_unwind(AssertUnwindSafe(|| work(engine)));
    if done.is_err() {
        if let Ok(fresh) = new_engine() {
            *engine = fresh;
        }
    }
    done.ok()
}

fn run_books(folders: &Folders, jobs: &BookQueue, reply: &impl Fn(Done)) {
    let Ok(mut engine) = new_engine() else { return };
    while let Some((count_gen, job)) = jobs.pop() {
        match job {
            BookJob::Import(paths) => {
                for path in epubs_in(&paths) {
                    if is_dictionary(&path) {
                        let added = Dictionaries::add_to(&folders.dictionaries(), &path);
                        reply(Done::Dictionary(added.ok().map(|info| info.name)));
                        continue;
                    }
                    let result = guarded(&mut engine, |engine| import(engine, folders, &path));
                    let result = result.unwrap_or(Err(Refusal::Unreadable));
                    let name = path.file_stem().map(|n| n.to_string_lossy().into_owned());
                    reply(Done::Arrived { name: name.unwrap_or_default(), result });
                }
                reply(Done::AllArrived);
            }
            BookJob::Cover { book_id, from } => {
                let is_small = std::fs::metadata(&from).is_ok_and(|m| m.len() <= MAX_COVER_FILE);
                let data = is_small.then(|| std::fs::read(&from).ok()).flatten();
                let file = folders.chosen_cover_file(&book_id);
                let is_kept = guarded(&mut engine, |_| covers::keep(&data?, &file)).flatten().is_some();
                reply(Done::CoverKept { book_id, is_kept });
            }
            BookJob::Look(job) => {
                let mut colour = |file: Option<PathBuf>| {
                    let data = std::fs::read(file?).unwrap_or_default();
                    let found = guarded(&mut engine, |_| covers::decode(&data).map(|picture| main_colour(&picture)));
                    // Grey for a picture that cannot be read, so that it is not tried again.
                    Some(found.flatten().unwrap_or(0x8a8f96))
                };
                // A book that cannot be read has no length, which is not looked for again.
                let (own, chosen) = (colour(job.own), colour(job.chosen));
                let words = job.file.map(|file| {
                    guarded(&mut engine, |engine| count_words(engine, &file)).and_then(Result::ok).unwrap_or(0)
                });
                let look = Look { words, own, chosen };
                reply(Done::Looked { book_id: job.book_id, look });
            }
            BookJob::Read { book_id, file } => {
                // Without its file, there is nothing to find in it.
                let chapters = guarded(&mut engine, |engine| read_text(engine, &file));
                let chapters = chapters.and_then(Result::ok).unwrap_or_default();
                reply(Done::Read { book_id, chapters });
            }
            BookJob::Count(job) => {
                let is_cancelled = || {
                    job.places.is_empty()
                        && count_gen.is_some_and(|g| jobs.is_count_stale(&job.book_id, g))
                };
                match guarded(&mut engine, |engine| count(engine, &job, &is_cancelled)) {
                    Some(Ok(Some(counts))) => reply(Done::Counted { key: job.key, counts }),
                    Some(Ok(None)) => {} // Superseded by a newer count for this book.
                    _ => reply(Done::NotCounted { key: job.key }),
                }
            }
        }
    }
}

fn import(engine: &mut KruthiEngine, folders: &Folders, path: &Path) -> Result<Arrival, Refusal> {
    let summary = engine.open_book(&path.to_string_lossy()).map_err(|err| match err {
        KruthiError::DrmProtected => Refusal::CopyProtected,
        _ => Refusal::Unreadable,
    })?;
    let known = summary.book_id;
    // This engine takes another edition of a book it has seen for the same book, but the files
    // of both have to be told apart.
    let record = engine.get_book_record(&known).ok().flatten();
    let id = record.and_then(|r| r.file_hash).unwrap_or_else(|| known.clone());
    let opening = engine.opening_words(&known).ok().flatten();
    let cover = engine.book_cover(&known).ok().flatten();
    engine.close_book(&known);
    // Kept with the library, so that the book stays when its download is cleared away.
    let file = folders.book_file(&id);
    copy_whole(path, &file).map_err(|_| Refusal::Unreadable)?;
    if let Some(cover) = cover {
        let _ = covers::keep(&cover, &folders.cover_file(&id));
    }
    Ok(Arrival { id, file, opening })
}

fn count_words(engine: &mut KruthiEngine, file: &Path) -> Result<u32, KruthiError> {
    let id = engine.open_book(&file.to_string_lossy())?.book_id;
    let words: usize = engine.book_text(&id)?.iter().map(|t| t.split_whitespace().count()).sum();
    engine.close_book(&id);
    Ok(u32::try_from(words).unwrap_or(u32::MAX))
}

fn read_text(engine: &mut KruthiEngine, file: &Path) -> Result<Vec<ChapterText>, KruthiError> {
    let id = engine.open_book(&file.to_string_lossy())?.book_id;
    let texts = engine.book_text(&id)?.into_iter().map(ChapterText::new).collect();
    engine.close_book(&id);
    Ok(texts)
}

fn count(
    engine: &mut KruthiEngine,
    job: &CountJob,
    is_cancelled: &impl Fn() -> bool,
) -> Result<Option<Counts>, KruthiError> {
    if is_cancelled() {
        return Ok(None);
    }
    engine.set_reader_style(job.style.clone());
    let id = engine.open_book(&job.file.to_string_lossy())?.book_id;
    let chapters = engine.chapter_count(&id)?;
    let mut pages = Vec::with_capacity(chapters as usize);
    let mut places = vec![None; job.places.len()];
    let mut by_file = HashMap::new();
    let mut before = 0;
    for chapter in 0..chapters {
        if is_cancelled() {
            engine.close_book(&id);
            return Ok(None);
        }
        let file = engine.chapter_file(&id, chapter).map(str::to_string);
        // A book can list one chapter hundreds of times.
        let known = file.as_ref().and_then(|file| by_file.get(file).copied());
        let count = known.unwrap_or_else(|| {
            engine.paginate_chapter(&id, chapter, job.viewport).map_or(1, |c| c.page_count)
        });
        by_file.extend(file.map(|file| (file, count)));
        pages.push(count);
        let here = places.iter_mut().zip(&job.places).filter(|(_, p)| p.chapter == chapter);
        for (page, place) in here {
            let found = engine.resolve_locator(&id, place.locator(), job.viewport);
            *page = found.ok().map(|r| before + r.page_index + 1);
        }
        before += count;
    }
    engine.close_book(&id);
    Ok(Some(Counts { pages, places }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_goes_on_after_a_job_that_broke() {
        let mut engine = new_engine().unwrap();
        assert_eq!(guarded(&mut engine, |_| -> u32 { panic!("a book like no other") }), None);
        assert_eq!(guarded(&mut engine, |engine| engine.list_library().map(|l| l.len()).ok()), Some(Some(0)));
    }

    #[test]
    fn interactive_jobs_run_ahead_of_counts_and_stale_counts_cancel() {
        let q = BookQueue::new();
        let count_job = |key: &str| CountJob {
            book_id: "b1".into(),
            file: PathBuf::from("b1.epub"),
            key: key.into(),
            viewport: Viewport::default(),
            style: ReaderStyle::default(),
            places: Vec::new(),
        };
        q.push_count(count_job("k1"));
        q.push_count(count_job("k2"));
        q.push_interactive(BookJob::Read { book_id: "b1".into(), file: PathBuf::from("b1.epub") });
        // Interactive job pops first.
        let (gen, first) = q.pop().unwrap();
        assert!(gen.is_none());
        assert!(matches!(first, BookJob::Read { .. }));
        // Only the latest count job remains, and k1 was superseded.
        let (gen, second) = q.pop().unwrap();
        let gen = gen.unwrap();
        assert!(matches!(second, BookJob::Count(ref j) if j.key == "k2"));
        assert!(!q.is_count_stale("b1", gen));
        q.push_count(count_job("k3"));
        assert!(q.is_count_stale("b1", gen));
    }
}
