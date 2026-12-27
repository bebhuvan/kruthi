//! Unified, FFI-ready [`KruthiEngine`] facade orchestrating `kruthi-epub`,
//! `kruthi-layout`, `kruthi-store`, and `kruthi-ai`.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use kruthi_ai::{
    build_provider, BuiltContext, ChapterContext, ChatResponse, ContextBuilder, ModelInfo,
    ProviderConfig, ReadingPosition, SpoilerPolicy, StreamEvent,
};
use kruthi_epub::{
    BookSource, EpubBook, LinkTarget, PageProgressionDirection, Place, PlaceContent,
    ReaderStyle,
};
use kruthi_layout::{
    layout_chapter, resolve_cfi, HighlightAnchor as LayoutAnchor,
    FontFace, FontId, FontSet, GlyphRun, ProportionalMeasurer, Rect, ResolutionTier, TextMeasurer,
    Viewport,
};
use kruthi_store::{
    BookCard, BookIdentity, BookRecord, HighlightAnchor, HighlightRecord, MergeReport, NoteRecord, ReadingProgress, SearchDocument,
    Locator as StoreLocator, SearchHit, Shelf, Store, SyncOp,
};

use crate::adapters::{
    built_context_to_dto, chapter_layout_to_summary, highlight_to_ai, hit_test_to_dto,
    layout_anchor_to_store, metadata_to_dto, page_to_dto, search_hit_to_ai,
    store_anchor_to_layout, stored_picture, store_locator_to_reading_position, toc_to_dtos, usize_to_u32,
};
use crate::anchoring::{anchor_for_position, reading_cost, Finder, Location};
use crate::cache::{
    hash_reader_style, CachedChapter, ChapterLayoutCache, LayoutCacheKey, ViewportKey,
};
use crate::error::KruthiError;
use crate::types::{
    AskBookOptions, BookMetadataDto, BookSummary, ChapterLayoutSummary, CoreLocator,
    HitTestResultDto, IndexStatsDto, LinkTargetDto, NoteTextDto, PageDto, PlaceDto,
    ResolvedHighlightDto, ResolvedLocatorDto,
    SpoilerFreeContextDto, TocEntryDto,
};

struct OpenBookEntry {
    source: Box<dyn BookSource>,
    page_progression_direction: PageProgressionDirection,
    /// Where highlights are in this file. The text cannot change while it is open.
    finder: Mutex<Finder>,
    /// The text of the chapter asked for last. Reading it takes far longer than a frame.
    text: Mutex<Option<(u32, Arc<str>)>>,
}

/// Up to [`POSITION_CONTEXT_CHARS`] on each side of a position in the text of a chapter.
fn text_around(text: &str, char_offset: u32) -> (String, String) {
    let at = text.char_indices().nth(char_offset as usize).map_or(text.len(), |(byte, _)| byte);
    let start = text[..at].char_indices().rev().take(POSITION_CONTEXT_CHARS).last();
    let before = &text[start.map_or(at, |(byte, _)| byte)..at];
    (before.to_string(), text[at..].chars().take(POSITION_CONTEXT_CHARS).collect())
}

/// Where the text that was `before` and `after` a position is now.
fn find_position(
    source: &dyn BookSource,
    finder: &mut Finder,
    position: &StoreLocator,
    before: &str,
    after: &str,
) -> Option<(u32, u32)> {
    let (chapter, offset) = (position.chapter_index as usize, position.char_offset as usize);
    let Some((anchor, offset_in_quote)) = anchor_for_position(chapter, offset, before, after) else {
        // A chapter of pictures has no words to look for.
        return (chapter < source.chapter_count()).then_some(position.position_key());
    };
    let found = finder.locate(source, &anchor)?;
    let offset = (found.start_char + offset_in_quote).min(found.end_char);
    Some((usize_to_u32(found.chapter_index), usize_to_u32(offset)))
}

/// How much text around the reading position is used to find it in a new edition.
const POSITION_CONTEXT_CHARS: usize = 200;

/// How much of a book is indexed for search or read for a question, measured with
/// [`reading_cost`] (256 MiB, more than a large encyclopedia).
const MAX_READING_COST: usize = 256 * 1024 * 1024;

/// The colour of the highlights that are bookmarks.
const BOOKMARK: &str = "bookmark";

/// Unified, `Send`, FFI-ready e-book engine facade.
///
/// Combines lazy EPUB opening, Knuth-Plass pagination with a bounded chapter
/// display-list LRU cache, streaming SQLite + FTS5 indexing, resilient highlight
/// anchoring, HLC sync, and spoiler-free multi-provider AI.
pub struct KruthiEngine {
    store: Store,
    open_books: HashMap<String, OpenBookEntry>,
    measurer: Box<dyn TextMeasurer>,
    layout_cache: ChapterLayoutCache,
    reader_style: ReaderStyle,
}

impl KruthiEngine {
    // ── Lifecycle ────────────────────────────────────────────────────────────

    /// Open a persistent file-backed SQLite store at `db_path`.
    pub fn open(db_path: &str) -> Result<Self, KruthiError> {
        let store = Store::open(db_path)?;
        Ok(Self::from_store(store))
    }

    /// Open a persistent file-backed SQLite store with an explicit sync `device_id`.
    pub fn open_with_device_id(db_path: &str, device_id: &str) -> Result<Self, KruthiError> {
        let store = Store::open_with_device_id(db_path, device_id)?;
        Ok(Self::from_store(store))
    }

    /// Open an ephemeral in-memory SQLite store (ideal for tests or one-off CLI queries).
    pub fn open_in_memory() -> Result<Self, KruthiError> {
        let store = Store::open_in_memory()?;
        Ok(Self::from_store(store))
    }

    /// Open an ephemeral in-memory SQLite store with an explicit sync `device_id`.
    pub fn open_in_memory_with_device_id(device_id: &str) -> Result<Self, KruthiError> {
        let store = Store::open_in_memory_with_device_id(device_id)?;
        Ok(Self::from_store(store))
    }

    fn from_store(store: Store) -> Self {
        Self {
            store,
            open_books: HashMap::new(),
            measurer: Box::new(ProportionalMeasurer),
            layout_cache: ChapterLayoutCache::default(),
            reader_style: ReaderStyle::default(),
        }
    }

    /// Replace the text measurer used for Knuth-Plass typesetting and hit-testing.
    pub fn with_measurer(mut self, measurer: Box<dyn TextMeasurer>) -> Self {
        self.measurer = measurer;
        self.layout_cache.clear();
        self
    }

    /// Set books with real fonts, joining and kerning letters as the fonts say.
    ///
    /// Kannada and other scripts whose letters combine need this. [`Self::page_glyphs`]
    /// then returns what to draw.
    pub fn with_fonts(self, fonts: FontSet) -> Self {
        self.with_measurer(Box::new(fonts))
    }

    /// Configure the bounded chapter display-list LRU cache capacity (clamped to `1..=6`).
    pub fn with_cache_capacity(mut self, capacity: u32) -> Self {
        self.layout_cache.set_capacity(capacity);
        self
    }

    /// Update the active reader typography/theme overrides.
    ///
    /// Cache keys include the hashed [`ReaderStyle`], so subsequent layout calls
    /// cleanly reflect the updated style.
    pub fn set_reader_style(&mut self, style: ReaderStyle) {
        self.reader_style = style;
    }

    /// Current reader style overrides.
    pub fn reader_style(&self) -> &ReaderStyle {
        &self.reader_style
    }

    /// Clear all cached chapter display lists.
    pub fn clear_layout_cache(&mut self) {
        self.layout_cache.clear();
    }

    /// Number of chapters currently held in the bounded display-list LRU cache.
    pub fn layout_cache_len(&self) -> u32 {
        self.layout_cache.len()
    }

    /// Sync device identifier associated with this engine's store.
    pub fn device_id(&self) -> &str {
        self.store.device_id()
    }

    // ── Standalone Fast Inspect ──────────────────────────────────────────────

    /// Lazily inspect an EPUB file's metadata, spine count, and TOC without
    /// opening a SQLite database or parsing any chapter HTML.
    ///
    /// The returned `book_id` is the one a new library entry would get. An existing
    /// entry may keep a different one, which [`Self::open_book`] returns.
    pub fn inspect_epub_file(path: &str) -> Result<BookSummary, KruthiError> {
        let book = EpubBook::open(path)?;
        let book_id = book.content_fingerprint();
        let direction = book.page_progression_direction();
        let chapter_count = book.chapter_count();
        let metadata = metadata_to_dto(&book_id, book.metadata(), chapter_count, direction);
        let toc = toc_to_dtos(book.toc());
        Ok(BookSummary {
            book_id,
            metadata,
            toc,
            chapter_count: usize_to_u32(chapter_count),
            restored: false,
            edition_changed: false,
            indexed: false,
            warnings: book.warnings().to_vec(),
        })
    }

    // ── Books & Library ──────────────────────────────────────────────────────

    /// Lazily open an EPUB from disk (< 20 ms) and register it in the library store.
    ///
    /// The book is recognised by its contents, so a moved or renamed file keeps its
    /// highlights, and a new edition takes over those of the old one. Opening a book
    /// that was deleted restores it.
    ///
    /// Does NOT parse chapters or build the FTS5 index; call [`Self::index_book`]
    /// explicitly when full-text search is desired.
    pub fn open_book(&mut self, path: &str) -> Result<BookSummary, KruthiError> {
        let book = EpubBook::open(path)?;
        let fingerprint = book.content_fingerprint();
        let direction = book.page_progression_direction();
        let meta = book.metadata();
        let existing = self.store.find_same_book(&BookIdentity {
            fingerprint: &fingerprint,
            identifier: meta.identifier.as_deref(),
            title: &meta.title,
            authors: &meta.authors,
            legacy_path_id: Some(&legacy_path_id(path)),
        })?;
        let record = existing
            .unwrap_or_else(|| BookRecord::new(fingerprint.as_str(), "", now_epoch_ms()));
        self.register_open_book(
            record,
            Some(fingerprint),
            Box::new(book),
            Some(path.to_string()),
            direction,
        )
    }

    /// Lazily open an EPUB from an in-memory byte buffer under `book_id`.
    pub fn open_book_bytes(
        &mut self,
        book_id: &str,
        bytes: Vec<u8>,
    ) -> Result<BookSummary, KruthiError> {
        if book_id.trim().is_empty() {
            return Err(KruthiError::InvalidArgument(
                "book_id must not be empty".to_string(),
            ));
        }
        let book = EpubBook::from_bytes(bytes)?;
        let fingerprint = book.content_fingerprint();
        let direction = book.page_progression_direction();
        let record = self.record_for_id(book_id)?;
        self.register_open_book(record, Some(fingerprint), Box::new(book), None, direction)
    }

    /// Register any format-agnostic [`BookSource`] implementation under `book_id`.
    pub fn open_book_source(
        &mut self,
        book_id: &str,
        source: Box<dyn BookSource>,
    ) -> Result<BookSummary, KruthiError> {
        if book_id.trim().is_empty() {
            return Err(KruthiError::InvalidArgument(
                "book_id must not be empty".to_string(),
            ));
        }
        let record = self.record_for_id(book_id)?;
        let fingerprint = source.content_fingerprint();
        self.register_open_book(
            record,
            fingerprint,
            source,
            None,
            PageProgressionDirection::Default,
        )
    }

    /// The stored record for a caller-chosen ID, or a new one.
    fn record_for_id(&self, book_id: &str) -> Result<BookRecord, KruthiError> {
        Ok(self
            .store
            .find_book(book_id)?
            .unwrap_or_else(|| BookRecord::new(book_id, "", now_epoch_ms())))
    }

    /// Bring `record` up to date with the opened file, save it, and keep the book open.
    fn register_open_book(
        &mut self,
        mut record: BookRecord,
        fingerprint: Option<String>,
        source: Box<dyn BookSource>,
        file_path: Option<String>,
        direction: PageProgressionDirection,
    ) -> Result<BookSummary, KruthiError> {
        let now = now_epoch_ms();
        let book_id = record.id.clone();
        let meta = source.metadata();
        let chapter_count = source.chapter_count();
        let chapter_count_u32 = usize_to_u32(chapter_count);

        let restored =
            record.deleted_at.take().is_some() || self.store.is_book_deleted(&book_id)?;
        let opened = self.store.opened_edition(&book_id)?;
        // Another device may have synced the fingerprint of its own file, so what was
        // last opened here comes first.
        let edition_changed = match (opened.as_ref().or(record.file_hash.as_ref()), &fingerprint) {
            (Some(old), Some(new)) => old != new,
            // Saved before fingerprints existed: only an obvious change can be seen.
            _ => record.chapter_count != 0 && record.chapter_count != chapter_count_u32,
        };
        // The search index holds the text of the file last opened here. If that is
        // unknown and another device has opened the book since, it may be out of date.
        let index_outdated = edition_changed || (opened.is_none() && record.file_hash.is_some());
        if index_outdated && self.store.is_indexed(&book_id)? {
            self.carry_over_progress(&book_id, opened, &fingerprint, source.as_ref())?;
            self.store.clear_index(&book_id)?;
        } else if edition_changed {
            self.carry_over_progress(&book_id, None, &fingerprint, source.as_ref())?;
        }
        if edition_changed || restored {
            record.word_count = 0; // Not counted yet.
        }

        record.title = if meta.title.trim().is_empty() {
            book_id.clone()
        } else {
            meta.title.clone()
        };
        record.authors = meta.authors.clone();
        record.language = meta.language.clone();
        record.publisher = meta.publisher.clone();
        record.identifier = meta.identifier.clone();
        record.file_hash = fingerprint.clone().or(record.file_hash);
        record.file_path = file_path.or(record.file_path);
        record.chapter_count = chapter_count_u32;
        record.last_opened_at = Some(now);
        record.updated_at = now;
        if restored {
            self.store.restore_book(&record)?;
        } else {
            self.store.upsert_book(&record)?;
        }
        // Last, so that a crash in between repeats the steps above.
        self.store
            .set_opened_edition(&book_id, fingerprint.as_deref())?;
        let indexed = self.store.is_indexed(&book_id)?;

        let metadata_dto = metadata_to_dto(&book_id, meta, chapter_count, direction);
        let toc = toc_to_dtos(source.toc());
        let warnings = source.warnings().to_vec();

        self.layout_cache.invalidate_book(&book_id);
        self.open_books.insert(
            book_id.clone(),
            OpenBookEntry {
                source,
                page_progression_direction: direction,
                finder: Mutex::default(),
                text: Mutex::default(),
            },
        );

        Ok(BookSummary {
            book_id,
            metadata: metadata_dto,
            toc,
            chapter_count: chapter_count_u32,
            restored,
            edition_changed,
            indexed,
            warnings,
        })
    }

    /// Move the reading position to the same text in a new edition.
    ///
    /// The old text was saved with the position. If it was not, it comes from the search index,
    /// which belongs to the `indexed` edition. If the position is from another edition or its
    /// text is gone, it stays as it is.
    fn carry_over_progress(
        &mut self,
        book_id: &str,
        indexed: Option<String>,
        new_edition: &Option<String>,
        source: &dyn BookSource,
    ) -> Result<(), KruthiError> {
        let Some(mut progress) = self.store.get_reading_progress(book_id)? else {
            return Ok(());
        };
        if progress.edition.is_some() && progress.edition == *new_edition {
            return Ok(());
        }
        let position = &progress.locator;
        let mut near = None;
        if progress.edition.is_some() && !(progress.before.is_empty() && progress.after.is_empty()) {
            near = Some((progress.before.clone(), progress.after.clone()));
        } else if progress.edition.is_none() || progress.edition == indexed {
            // Positions saved before editions were recorded are taken to be from this device.
            near = self.store.indexed_text_around(book_id, position, POSITION_CONTEXT_CHARS)?;
        }
        let Some((before, after)) = near else { return Ok(()) };
        let mut finder = Finder::default();
        if let Some((chapter, offset)) = find_position(source, &mut finder, position, &before, &after) {
            progress.locator = StoreLocator::new(chapter, offset, position.cfi.clone());
            progress.edition.clone_from(new_edition);
            progress.before = before;
            progress.after = after;
            progress.updated_at = now_epoch_ms();
            self.store.set_reading_progress(&progress)?;
        }
        Ok(())
    }

    /// Where a highlight is in the opened file, which may be a newer edition.
    fn find_highlight(entry: &OpenBookEntry, highlight: &HighlightRecord) -> Option<Location> {
        // A panic elsewhere leaves only cached results behind, so they stay usable.
        let mut finder = entry.finder.lock().unwrap_or_else(PoisonError::into_inner);
        let HighlightAnchor { start, exact, prefix, suffix, .. } = &highlight.anchor;
        if exact.is_empty() && stored_picture(start).is_some() {
            let found = find_position(&*entry.source, &mut finder, start, prefix, suffix)?;
            return Some(Location {
                chapter_index: found.0 as usize,
                start_char: found.1 as usize,
                end_char: found.1 as usize,
                tier: ResolutionTier::TextQuote,
                confidence: 1.0,
            });
        }
        finder.locate_highlight(
            entry.source.as_ref(),
            &highlight.id,
            store_anchor_to_layout(&highlight.anchor),
        )
    }

    /// Close an open book and evict its entries from the chapter layout cache.
    pub fn close_book(&mut self, book_id: &str) -> bool {
        self.layout_cache.invalidate_book(book_id);
        self.open_books.remove(book_id).is_some()
    }

    /// Retrieve metadata for a currently open book.
    pub fn book_metadata(&self, book_id: &str) -> Result<BookMetadataDto, KruthiError> {
        let entry = self.open_entry(book_id)?;
        Ok(metadata_to_dto(
            book_id,
            entry.source.metadata(),
            entry.source.chapter_count(),
            entry.page_progression_direction,
        ))
    }

    /// Retrieve the nested table of contents for a currently open book.
    pub fn book_toc(&self, book_id: &str) -> Result<Vec<TocEntryDto>, KruthiError> {
        let entry = self.open_entry(book_id)?;
        Ok(toc_to_dtos(entry.source.toc()))
    }

    /// Return the spine chapter count for a currently open book.
    pub fn chapter_count(&self, book_id: &str) -> Result<u32, KruthiError> {
        let entry = self.open_entry(book_id)?;
        Ok(usize_to_u32(entry.source.chapter_count()))
    }

    /// Read a raw resource (image, font, stylesheet) from an open book container.
    pub fn book_resource(&self, book_id: &str, href: &str) -> Result<Vec<u8>, KruthiError> {
        let entry = self.open_entry(book_id)?;
        Ok(entry.source.read_resource(href)?)
    }

    /// List all non-deleted books registered in the library catalog.
    pub fn list_library(&self) -> Result<Vec<BookRecord>, KruthiError> {
        Ok(self.store.list_books()?)
    }

    /// Fetch a single book's persisted catalog record.
    pub fn get_book_record(&self, book_id: &str) -> Result<Option<BookRecord>, KruthiError> {
        Ok(self.store.get_book(book_id)?)
    }

    /// Soft-delete a book from the library, clear its FTS5 chunks, close it,
    /// and evict its layout cache entries.
    pub fn delete_book(&mut self, book_id: &str) -> Result<bool, KruthiError> {
        self.layout_cache.invalidate_book(book_id);
        self.open_books.remove(book_id);
        Ok(self.store.delete_book(book_id)?)
    }

    /// The cover picture in the book's file, still encoded.
    pub fn book_cover(&self, book_id: &str) -> Result<Option<Vec<u8>>, KruthiError> {
        Ok(self.open_entry(book_id)?.source.cover_image()?.map(|cover| cover.data))
    }

    /// The words the book starts with, after any title page, preface and the like. Only a
    /// guess, as few books say where that is.
    pub fn opening_words(&self, book_id: &str) -> Result<Option<String>, KruthiError> {
        Ok(crate::opening::find(self.open_entry(book_id)?.source.as_ref()))
    }

    // ── Shelves ──────────────────────────────────────────────────────────────

    /// All shelves, in the order they were made.
    pub fn list_shelves(&self) -> Result<Vec<Shelf>, KruthiError> {
        Ok(self.store.list_shelves()?)
    }

    /// Add a shelf, or return the one that already has this name.
    pub fn create_shelf(&mut self, name: &str) -> Result<Shelf, KruthiError> {
        Ok(self.store.create_shelf(name)?)
    }

    /// Rename a shelf. Returns `false` if there is no such shelf.
    pub fn rename_shelf(&mut self, shelf_id: &str, name: &str) -> Result<bool, KruthiError> {
        Ok(self.store.rename_shelf(shelf_id, name)?)
    }

    /// Remove a shelf. Its books stay in the library.
    pub fn delete_shelf(&mut self, shelf_id: &str) -> Result<bool, KruthiError> {
        Ok(self.store.delete_shelf(shelf_id)?)
    }

    /// What the reader chose for a book: its shelf, title, author and cover.
    pub fn book_card(&self, book_id: &str) -> Result<BookCard, KruthiError> {
        Ok(self.store.book_card(book_id)?)
    }

    /// [`Self::book_card`] for every book that has one.
    pub fn list_book_cards(&self) -> Result<Vec<BookCard>, KruthiError> {
        Ok(self.store.list_book_cards()?)
    }

    /// Save what the reader chose for a book.
    pub fn save_book_card(&mut self, card: &BookCard) -> Result<(), KruthiError> {
        Ok(self.store.save_book_card(card)?)
    }

    // ── Layout & Pagination ──────────────────────────────────────────────────

    /// Paginate a chapter, serving from the bounded LRU cache on hit.
    pub fn paginate_chapter(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        viewport: Viewport,
    ) -> Result<ChapterLayoutSummary, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        Ok(chapter_layout_to_summary(
            &cached.layout,
            cached.chapter_title.clone(),
        ))
    }

    /// Perform a cold uncached chapter parse, CSS cascade, Knuth-Plass typesetting,
    /// and pagination, then store the result in the bounded LRU cache.
    pub fn paginate_chapter_uncached(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        viewport: Viewport,
    ) -> Result<ChapterLayoutSummary, KruthiError> {
        let cached = self.layout_chapter_cold(book_id, chapter_index, &viewport)?;
        Ok(chapter_layout_to_summary(
            &cached.layout,
            cached.chapter_title.clone(),
        ))
    }

    /// Return a single paginated page's owned display list.
    ///
    /// Hits the bounded LRU cache in O(1) (< 1 ms) for steady-state page turns.
    pub fn get_page(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
    ) -> Result<PageDto, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        let page_count = usize_to_u32(cached.layout.pages.len());
        let page = cached
            .layout
            .pages
            .get(page_index as usize)
            .ok_or(KruthiError::PageOutOfBounds {
                page_index,
                page_count,
            })?;
        let mut dto = page_to_dto(page);
        let picture = cached.layout.image_at_top(page_index as usize);
        dto.picture = picture.map(|(offset, n)| (usize_to_u32(offset), usize_to_u32(n)));
        Ok(dto)
    }

    /// Glyphs to draw for the text of a page. Each run names the item of
    /// [`Self::get_page`] that it belongs to. Empty without [`Self::with_fonts`].
    pub fn page_glyphs(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
    ) -> Result<Vec<GlyphRun>, KruthiError> {
        Ok(self
            .page_glyphs_shared(book_id, chapter_index, page_index, viewport)?
            .to_vec())
    }

    /// Cached glyphs for a page, shared without cloning on repeated draws.
    pub fn page_glyphs_shared(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
    ) -> Result<Arc<[GlyphRun]>, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        let page_count = usize_to_u32(cached.layout.pages.len());
        cached
            .page_glyphs(page_index as usize, self.measurer.as_ref())
            .ok_or(KruthiError::PageOutOfBounds {
                page_index,
                page_count,
            })
    }

    /// How to draw glyphs of the font `id` in a [`GlyphRun`]: which of the added font files
    /// to use, and at which weight.
    pub fn font_face(&self, id: FontId) -> Option<FontFace> {
        self.measurer.font_face(id)
    }

    /// Hit-test logical page coordinates `(x, y)` against text runs on a page.
    pub fn hit_test(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
        x: f32,
        y: f32,
    ) -> Result<Option<HitTestResultDto>, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        let page_count = usize_to_u32(cached.layout.pages.len());
        let page = cached
            .layout
            .pages
            .get(page_index as usize)
            .ok_or(KruthiError::PageOutOfBounds {
                page_index,
                page_count,
            })?;
        Ok(page
            .hit_test(x, y, self.measurer.as_ref())
            .as_ref()
            .map(hit_test_to_dto))
    }

    /// The character nearest to a point on a page, or `None` if the page has no text.
    pub fn nearest_char(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
        x: f32,
        y: f32,
    ) -> Result<Option<u32>, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        let page = cached.layout.pages.get(page_index as usize);
        Ok(page.and_then(|p| p.nearest_char(x, y, self.measurer.as_ref())).map(usize_to_u32))
    }

    /// The parts of a page that the characters from `start_char` to before `end_char` of its
    /// chapter take up, one for each line. Empty if none of them is on the page.
    pub fn passage_rects(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        page_index: u32,
        viewport: Viewport,
        start_char: u32,
        end_char: u32,
    ) -> Result<Vec<Rect>, KruthiError> {
        let cached = self.get_or_layout_chapter(book_id, chapter_index, &viewport)?;
        let page = cached.layout.pages.get(page_index as usize);
        Ok(page.map_or_else(Vec::new, |p| {
            p.selection_rects(start_char as usize, end_char as usize, self.measurer.as_ref())
        }))
    }

    /// The text of a chapter, which character offsets count along.
    pub fn chapter_text(&self, book_id: &str, chapter_index: u32) -> Result<Arc<str>, KruthiError> {
        let entry = self.open_entry(book_id)?;
        let mut last = entry.text.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((_, text)) = last.as_ref().filter(|(known, _)| *known == chapter_index) {
            return Ok(Arc::clone(text));
        }
        let doc = entry.source.load_chapter(chapter_index as usize, &ReaderStyle::default())?;
        let text: Arc<str> = doc.plain_text.into();
        *last = Some((chapter_index, Arc::clone(&text)));
        Ok(text)
    }

    /// The text of every chapter, to look for words in. One that is empty here may be a chapter
    /// that cannot be read, that is in the book a second time, or that comes after more text
    /// than any real book has.
    pub fn book_text(&self, book_id: &str) -> Result<Vec<String>, KruthiError> {
        let source = &*self.open_entry(book_id)?.source;
        let mut cost_left = MAX_READING_COST;
        let read = |chapter: usize| {
            if cost_left == 0 || source.is_repeated_chapter(chapter) {
                return String::new();
            }
            let text = source.search_document(chapter).map(|doc| doc.plain_text).unwrap_or_default();
            cost_left = cost_left.saturating_sub(reading_cost(source, chapter, text.len()));
            text
        };
        Ok((0..source.chapter_count()).map(read).collect())
    }

    /// The file of a chapter inside the book. A book can list one more than once.
    pub fn chapter_file(&self, book_id: &str, chapter_index: u32) -> Option<&str> {
        self.open_books.get(book_id)?.source.chapter_href(chapter_index as usize)
    }

    /// Resolve a [`CoreLocator`] (supporting CFI or character offset) to a
    /// concrete `(chapter_index, char_offset, page_index)` under `viewport`.
    pub fn resolve_locator(
        &mut self,
        book_id: &str,
        locator: CoreLocator,
        viewport: Viewport,
    ) -> Result<ResolvedLocatorDto, KruthiError> {
        let chapter_count = self.chapter_count(book_id)?;
        if locator.chapter_index >= chapter_count {
            return Err(KruthiError::ChapterOutOfBounds {
                chapter_index: locator.chapter_index,
                chapter_count,
            });
        }

        let resolved_offset = if let Some(cfi) = locator.cfi.as_ref().filter(|_| locator.picture.is_none()) {
            let entry = self.open_entry(book_id)?;
            let doc = entry
                .source
                .load_chapter(locator.chapter_index as usize, &ReaderStyle::default())?;
            match resolve_cfi(cfi, &doc) {
                Ok(off) => usize_to_u32(off),
                Err(_) => locator.char_offset.min(usize_to_u32(doc.total_chars)),
            }
        } else {
            locator.char_offset
        };

        let cached = self.get_or_layout_chapter(book_id, locator.chapter_index, &viewport)?;
        let page_index = match locator.picture {
            Some(n) => cached.layout.page_for_image(resolved_offset as usize, n as usize),
            None => cached.layout.page_for_char_offset(resolved_offset as usize),
        };
        let page_index = page_index.map_or(0, usize_to_u32);

        let href = locator.href.or_else(|| {
            self.open_books
                .get(book_id)
                .and_then(|e| e.source.chapter_href(locator.chapter_index as usize))
                .map(str::to_string)
        });

        Ok(ResolvedLocatorDto {
            chapter_index: locator.chapter_index,
            char_offset: resolved_offset,
            page_index,
            cfi: locator.cfi,
            href,
        })
    }

    /// Where the link at a character leads, such as [`HitTestResultDto::char_offset`].
    ///
    /// Returns `None` if there is no link. If the link refers to a footnote or endnote,
    /// the result has its text too, so that it can be shown on the same page.
    pub fn follow_link(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        char_offset: u32,
        viewport: Viewport,
    ) -> Result<Option<LinkTargetDto>, KruthiError> {
        let target = self.open_entry(book_id)?.source.follow_link(
            chapter_index as usize,
            char_offset as usize,
            &self.reader_style,
        )?;
        Ok(match target {
            None => None,
            Some(LinkTarget::External(url)) => Some(LinkTargetDto::External { url }),
            Some(LinkTarget::Missing(href)) => Some(LinkTargetDto::Missing { href }),
            Some(LinkTarget::Place { place, note }) => Some(LinkTargetDto::Place {
                place: self.find_page(book_id, place, &viewport)?,
                note: note.map(|note| NoteTextDto {
                    label: note.label,
                    text: note.text,
                    is_truncated: note.is_truncated,
                }),
            }),
        })
    }

    /// Where an entry of [`KruthiEngine::book_toc`] leads, including the part of the
    /// chapter it names. `None` if it does not lead to a chapter.
    pub fn resolve_toc_entry(
        &mut self,
        book_id: &str,
        entry: &TocEntryDto,
        viewport: Viewport,
    ) -> Result<Option<PlaceDto>, KruthiError> {
        let source = &self.open_entry(book_id)?.source;
        let Some(chapter_index) = entry.spine_index else {
            return Ok(None);
        };
        let place = source.find_place(
            chapter_index as usize,
            entry.fragment.as_deref(),
            &self.reader_style,
        )?;
        self.find_page(book_id, place, &viewport).map(Some)
    }

    fn find_page(
        &mut self,
        book_id: &str,
        place: Place,
        viewport: &Viewport,
    ) -> Result<PlaceDto, KruthiError> {
        let chapter_index = usize_to_u32(place.spine_index);
        let page_index = if place.content == PlaceContent::ChapterStart {
            // The chapter need not be laid out before the reader goes there.
            Some(0)
        } else {
            let cached = self.get_or_layout_chapter(book_id, chapter_index, viewport)?;
            match place.content {
                PlaceContent::Image(skip) => cached.layout.page_for_image(place.char_offset, skip),
                _ => cached.layout.page_for_char_offset(place.char_offset),
            }
        };
        Ok(PlaceDto {
            chapter_index,
            char_offset: usize_to_u32(place.char_offset),
            page_index: page_index.map_or(0, usize_to_u32),
            picture: match place.content {
                // Before any picture that opens the chapter.
                PlaceContent::ChapterStart => Some(0),
                PlaceContent::Image(skip) => Some(usize_to_u32(skip)),
                PlaceContent::Text => None,
            },
            is_exact: place.is_exact,
        })
    }

    fn get_or_layout_chapter(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        viewport: &Viewport,
    ) -> Result<Arc<CachedChapter>, KruthiError> {
        let key = self.cache_key(book_id, chapter_index, viewport);
        if let Some(hit) = self.layout_cache.get(&key) {
            return Ok(hit);
        }
        self.layout_chapter_cold(book_id, chapter_index, viewport)
    }

    fn layout_chapter_cold(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        viewport: &Viewport,
    ) -> Result<Arc<CachedChapter>, KruthiError> {
        let entry = self.open_entry(book_id)?;
        let chapter_count = entry.source.chapter_count();
        if (chapter_index as usize) >= chapter_count {
            return Err(KruthiError::ChapterOutOfBounds {
                chapter_index,
                chapter_count: usize_to_u32(chapter_count),
            });
        }
        let doc = entry
            .source
            .load_chapter(chapter_index as usize, &self.reader_style)?;
        let chapter_title = doc.title.clone();
        let layout = layout_chapter(&doc, viewport, self.measurer.as_ref());
        let cached = Arc::new(CachedChapter::new(layout, chapter_title));
        let key = self.cache_key(book_id, chapter_index, viewport);
        self.layout_cache.insert(key, Arc::clone(&cached));
        Ok(cached)
    }

    fn cache_key(
        &self,
        book_id: &str,
        chapter_index: u32,
        viewport: &Viewport,
    ) -> LayoutCacheKey {
        LayoutCacheKey {
            book_id: book_id.to_string(),
            chapter_index,
            viewport_key: ViewportKey::from(viewport),
            style_hash: hash_reader_style(&self.reader_style),
        }
    }

    // ── Full-Text Search ─────────────────────────────────────────────────────

    /// Stream-index every chapter of an open book into SQLite FTS5 one chapter
    /// at a time, keeping peak RSS well below the 40 MB budget.
    ///
    /// Unreadable chapters are skipped and listed in [`IndexStatsDto::skipped_chapters`].
    pub fn index_book(&mut self, book_id: &str) -> Result<IndexStatsDto, KruthiError> {
        let entry = self
            .open_books
            .get(book_id)
            .ok_or_else(|| KruthiError::BookNotOpen(book_id.to_string()))?;
        let chapter_count = entry.source.chapter_count();

        let mut first_err: Option<KruthiError> = None;
        let mut skipped_chapters: Vec<u32> = Vec::new();
        let mut total_words: u64 = 0;
        let mut chapters_indexed = 0;

        let mut cost_left = MAX_READING_COST;
        let stream = (0..chapter_count).filter_map(|idx| {
            // A file can be listed many times over. Finding it once is enough.
            if entry.source.is_repeated_chapter(idx) {
                return None;
            }
            if cost_left == 0 {
                skipped_chapters.push(usize_to_u32(idx));
                return None;
            }
            let result = entry.source.search_document(idx);
            let text_len = result.as_ref().map_or(0, |doc| doc.plain_text.len());
            cost_left = cost_left.saturating_sub(reading_cost(&*entry.source, idx, text_len));
            match result {
                Ok(doc) => {
                    chapters_indexed += 1;
                    total_words = total_words
                        .saturating_add(doc.plain_text.split_whitespace().count() as u64);
                    Some(SearchDocument {
                        chapter_index: usize_to_u32(idx),
                        title: doc.title,
                        plain_text: doc.plain_text,
                    })
                }
                Err(err) => {
                    skipped_chapters.push(usize_to_u32(idx));
                    first_err.get_or_insert(err.into());
                    None
                }
            }
        });

        let chunks_indexed = self.store.index_book_chapters_iter(book_id, stream)?;

        // One unreadable chapter must not hide the rest of the book from search,
        // but a book with no readable chapters is an error.
        if let Some(err) = first_err {
            if chapters_indexed == 0 {
                return Err(err);
            }
        }

        let chapter_count_u32 = usize_to_u32(chapter_count);
        if let Some(mut record) = self.store.get_book(book_id)? {
            if record.word_count != total_words || record.chapter_count != chapter_count_u32 {
                record.word_count = total_words;
                record.chapter_count = chapter_count_u32;
                record.updated_at = now_epoch_ms();
                self.store.upsert_book(&record)?;
            }
        }

        Ok(IndexStatsDto {
            book_id: book_id.to_string(),
            chapters_indexed,
            skipped_chapters,
            chunks_indexed,
            word_count: total_words,
        })
    }

    /// Full-text search scoped to a single book, optionally bounded to `chapter_index <= max_chapter`.
    pub fn search_book(
        &self,
        book_id: &str,
        query: &str,
        max_chapter: Option<u32>,
        limit: u32,
    ) -> Result<Vec<SearchHit>, KruthiError> {
        Ok(self
            .store
            .search(query, Some(book_id), max_chapter, limit)?)
    }

    /// Full-text search across the entire indexed library.
    pub fn search_library(&self, query: &str, limit: u32) -> Result<Vec<SearchHit>, KruthiError> {
        Ok(self.store.search(query, None, None, limit)?)
    }

    // ── Reading Progress, Highlights & Notes ─────────────────────────────────

    /// Persist the reader's current reading position and completion percentage (`0.0..=1.0`).
    pub fn set_reading_progress(
        &mut self,
        book_id: &str,
        locator: CoreLocator,
        percentage: f64,
    ) -> Result<ReadingProgress, KruthiError> {
        let near = self.chapter_text(book_id, locator.chapter_index);
        let (before, after) = match near {
            Ok(text) => text_around(&text, locator.char_offset),
            // The book is not open, for example when it is marked as finished.
            Err(_) => match self.store.get_reading_progress(book_id)? {
                Some(known) if known.locator.position_key() == (locator.chapter_index, locator.char_offset) => {
                    (known.before, known.after)
                }
                _ => Default::default(),
            },
        };
        let progress = ReadingProgress {
            before,
            after,
            book_id: book_id.to_string(),
            locator: (&locator).into(),
            percentage,
            updated_at: now_epoch_ms(),
            edition: self.store.opened_edition(book_id)?,
        };
        self.store.set_reading_progress(&progress)?;
        Ok(progress)
    }

    /// Retrieve persisted reading progress for `book_id`.
    pub fn get_reading_progress(
        &self,
        book_id: &str,
    ) -> Result<Option<ReadingProgress>, KruthiError> {
        Ok(self.store.get_reading_progress(book_id)?)
    }

    /// Create a resilient highlight from a character range `[start_char, end_char)`
    /// in an open book chapter, automatically generating CFI and prefix/exact/suffix context.
    pub fn create_highlight_from_range(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        start_char: u32,
        end_char: u32,
        color: &str,
    ) -> Result<HighlightRecord, KruthiError> {
        if start_char >= end_char {
            return Err(KruthiError::InvalidArgument(format!(
                "highlight range must satisfy start_char < end_char (got {start_char}..{end_char})"
            )));
        }
        let entry = self.open_entry(book_id)?;
        let chapter_count = entry.source.chapter_count();
        if (chapter_index as usize) >= chapter_count {
            return Err(KruthiError::ChapterOutOfBounds {
                chapter_index,
                chapter_count: usize_to_u32(chapter_count),
            });
        }
        let doc = entry
            .source
            .load_chapter(chapter_index as usize, &ReaderStyle::default())?;
        if (end_char as usize) > doc.total_chars {
            return Err(KruthiError::InvalidArgument(format!(
                "highlight end_char {end_char} exceeds chapter character length {}",
                doc.total_chars
            )));
        }
        let layout_anchor =
            LayoutAnchor::from_char_range(&doc, start_char as usize, end_char as usize)
                .ok_or_else(|| {
                    KruthiError::InvalidArgument(format!(
                        "could not anchor highlight range {start_char}..{end_char} in chapter {chapter_index}"
                    ))
                })?;
        let store_anchor = layout_anchor_to_store(&layout_anchor);
        let now = now_epoch_ms();
        let record = HighlightRecord {
            id: String::new(),
            book_id: book_id.to_string(),
            anchor: store_anchor,
            color: color.to_string(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
        };
        Ok(self.store.create_highlight(&record)?)
    }

    /// Persist an explicit [`HighlightRecord`].
    pub fn create_highlight(
        &mut self,
        highlight: &HighlightRecord,
    ) -> Result<HighlightRecord, KruthiError> {
        Ok(self.store.create_highlight(highlight)?)
    }

    /// Update an existing [`HighlightRecord`].
    pub fn update_highlight(
        &mut self,
        highlight: &HighlightRecord,
    ) -> Result<HighlightRecord, KruthiError> {
        Ok(self.store.update_highlight(highlight)?)
    }

    /// Fetch a single highlight by ID.
    pub fn get_highlight(
        &self,
        highlight_id: &str,
    ) -> Result<Option<HighlightRecord>, KruthiError> {
        Ok(self.store.get_highlight(highlight_id)?)
    }

    /// List all non-deleted highlights for `book_id`.
    pub fn list_highlights(&self, book_id: &str) -> Result<Vec<HighlightRecord>, KruthiError> {
        let mut all = self.store.list_highlights(book_id)?;
        all.retain(|h| h.color != BOOKMARK);
        Ok(all)
    }

    /// Put a bookmark on the page that begins with these characters.
    ///
    /// It is kept as a highlight of its own kind, so it is found again by its words in another
    /// edition. Take it away with [`Self::delete_highlight`].
    pub fn create_bookmark(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        start_char: u32,
        end_char: u32,
    ) -> Result<HighlightRecord, KruthiError> {
        self.create_highlight_from_range(book_id, chapter_index, start_char, end_char, BOOKMARK)
    }

    /// Put a bookmark on the page that begins with a picture and has no words. `picture` is
    /// [`CoreLocator::picture`].
    pub fn create_picture_bookmark(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        char_offset: u32,
        picture: u32,
    ) -> Result<HighlightRecord, KruthiError> {
        let (prefix, suffix) = text_around(&self.chapter_text(book_id, chapter_index)?, char_offset);
        let place = CoreLocator::new(chapter_index, char_offset).with_picture(Some(picture));
        let now = now_epoch_ms();
        let record = HighlightRecord {
            id: String::new(),
            book_id: book_id.to_string(),
            anchor: HighlightAnchor {
                start: (&place).into(),
                end: (&place).into(),
                prefix,
                exact: String::new(),
                suffix,
            },
            color: BOOKMARK.to_string(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
        };
        Ok(self.store.create_highlight(&record)?)
    }

    /// Bookmarks of a book, in reading order.
    pub fn list_bookmarks(&self, book_id: &str) -> Result<Vec<HighlightRecord>, KruthiError> {
        let mut all = self.store.list_highlights(book_id)?;
        all.retain(|h| h.color == BOOKMARK);
        Ok(all)
    }

    /// Where the bookmarks of an open book are, as in [`Self::resolve_highlights`].
    pub fn resolve_bookmarks(&self, book_id: &str) -> Result<Vec<ResolvedHighlightDto>, KruthiError> {
        self.resolve_all(book_id, self.list_bookmarks(book_id)?)
    }

    /// Change the note on a highlight from the text it had when the change was begun, and return
    /// what is kept. If it was changed elsewhere since, such as in a second window, both are.
    pub fn change_highlight_note(
        &mut self,
        highlight_id: &str,
        before: &str,
        after: &str,
    ) -> Result<String, KruthiError> {
        let book_id = self.store.get_highlight(highlight_id)?.map(|h| h.book_id).unwrap_or_default();
        let notes = self.store.list_notes(&book_id)?;
        let now = notes.into_iter().find(|n| n.highlight_id.as_deref() == Some(highlight_id)).map(|n| n.body);
        let now = now.unwrap_or_default();
        let text = if now == before || now == after || now.is_empty() {
            after.to_string()
        } else if after.is_empty() {
            return Ok(now);
        } else {
            format!("{now} / {after}")
        };
        if text.is_empty() {
            self.delete_highlight_note(highlight_id)?;
        } else {
            self.update_highlight_note(highlight_id, &text)?;
        }
        Ok(text)
    }

    /// Create or update the note attached to `highlight_id`.
    pub fn update_highlight_note(
        &mut self,
        highlight_id: &str,
        note_body: &str,
    ) -> Result<NoteRecord, KruthiError> {
        let hl = self
            .store
            .get_highlight(highlight_id)?
            .ok_or_else(|| KruthiError::NotFound {
                entity: "highlight".to_string(),
                id: highlight_id.to_string(),
            })?;
        let now = now_epoch_ms();
        let notes = self.store.list_notes(&hl.book_id)?;
        if let Some(mut existing) = notes
            .into_iter()
            .find(|n| n.highlight_id.as_deref() == Some(highlight_id))
        {
            existing.body = note_body.to_string();
            existing.updated_at = now;
            return Ok(self.store.update_note(&existing)?);
        }

        let new_note = NoteRecord {
            id: String::new(),
            book_id: hl.book_id,
            highlight_id: Some(hl.id),
            locator: Some(hl.anchor.start),
            body: note_body.to_string(),
            created_at: now,
            updated_at: now,
            deleted_at: None,
        };
        Ok(self.store.create_note(&new_note)?)
    }

    /// Remove the note written on a highlight. Returns whether there was one.
    pub fn delete_highlight_note(&mut self, highlight_id: &str) -> Result<bool, KruthiError> {
        let Some(highlight) = self.store.get_highlight(highlight_id)? else { return Ok(false) };
        let mut found = false;
        for note in self.store.list_notes(&highlight.book_id)? {
            if note.highlight_id.as_deref() == Some(highlight_id) {
                found |= self.store.delete_note(&note.id)?;
            }
        }
        Ok(found)
    }

    /// Change the colour of a highlight.
    pub fn recolor_highlight(&mut self, highlight_id: &str, color: &str) -> Result<(), KruthiError> {
        let highlight = self.store.get_highlight(highlight_id)?;
        let mut highlight = highlight.ok_or_else(|| KruthiError::NotFound {
            entity: "highlight".to_string(),
            id: highlight_id.to_string(),
        })?;
        highlight.color = color.to_string();
        highlight.updated_at = now_epoch_ms();
        self.store.update_highlight(&highlight)?;
        Ok(())
    }

    /// Soft-delete a highlight by ID, together with the note written on it.
    pub fn delete_highlight(&mut self, highlight_id: &str) -> Result<bool, KruthiError> {
        self.delete_highlight_note(highlight_id)?;
        Ok(self.store.delete_highlight(highlight_id)?)
    }

    /// Resolve a persisted highlight's resilient 4-tier anchor against an open book,
    /// following its text to another chapter if a new edition moved it, and
    /// optionally computing its page index and selection rectangles for `viewport`.
    pub fn resolve_highlight(
        &mut self,
        book_id: &str,
        highlight_id: &str,
        viewport: Option<Viewport>,
    ) -> Result<ResolvedHighlightDto, KruthiError> {
        let hl = self
            .store
            .get_highlight(highlight_id)?
            .ok_or_else(|| KruthiError::NotFound {
                entity: "highlight".to_string(),
                id: highlight_id.to_string(),
            })?;
        if hl.book_id != book_id {
            return Err(KruthiError::NotFound {
                entity: "highlight".to_string(),
                id: highlight_id.to_string(),
            });
        }

        let location = Self::find_highlight(self.open_entry(book_id)?, &hl);
        match location {
            Some(Location {
                chapter_index,
                start_char,
                end_char,
                tier,
                confidence,
            }) => {
                let chapter_index = usize_to_u32(chapter_index);
                let (page_index, rects) = if let Some(vp) = viewport {
                    let cached = self.get_or_layout_chapter(book_id, chapter_index, &vp)?;
                    if let Some(p_idx) = cached.layout.page_for_char_offset(start_char) {
                        let rects = cached
                            .layout
                            .pages
                            .get(p_idx)
                            .map(|p| p.selection_rects(start_char, end_char, self.measurer.as_ref()))
                            .unwrap_or_default();
                        (Some(usize_to_u32(p_idx)), rects)
                    } else {
                        (None, Vec::new())
                    }
                } else {
                    (None, Vec::new())
                };

                Ok(ResolvedHighlightDto {
                    highlight_id: hl.id,
                    chapter_index,
                    resolved: true,
                    start_char: Some(usize_to_u32(start_char)),
                    end_char: Some(usize_to_u32(end_char)),
                    picture: stored_picture(&hl.anchor.start),
                    tier: Some(tier),
                    confidence: Some(confidence),
                    page_index,
                    rects,
                })
            }
            None => Ok(ResolvedHighlightDto {
                highlight_id: hl.id,
                chapter_index: hl.anchor.start.chapter_index,
                resolved: false,
                start_char: None,
                end_char: None,
                picture: None,
                tier: None,
                confidence: None,
                page_index: None,
                rects: Vec::new(),
            }),
        }
    }

    /// Find all highlights of an open book, without pages or rectangles.
    ///
    /// Reads each chapter once, however many highlights it has. Only highlights whose words
    /// are not where they were are looked for as [`Self::resolve_highlight`] does.
    pub fn resolve_highlights(&self, book_id: &str) -> Result<Vec<ResolvedHighlightDto>, KruthiError> {
        self.resolve_all(book_id, self.list_highlights(book_id)?)
    }

    fn resolve_all(
        &self,
        book_id: &str,
        highlights: Vec<HighlightRecord>,
    ) -> Result<Vec<ResolvedHighlightDto>, KruthiError> {
        let entry = self.open_entry(book_id)?;
        let mut chapter: Option<(u32, Option<kruthi_epub::ChapterDocument>)> = None;
        let mut found = Vec::new();
        for highlight in highlights {
            let (start, end) = (&highlight.anchor.start, &highlight.anchor.end);
            let index = start.chapter_index;
            if chapter.as_ref().is_none_or(|(known, _)| *known != index) {
                let doc = entry.source.load_chapter(index as usize, &ReaderStyle::default());
                chapter = Some((index, doc.ok()));
            }
            let (from, to) = (start.char_offset, end.char_offset);
            let is_there = end.chapter_index == index
                && chapter.as_ref().and_then(|(_, doc)| doc.as_ref()).is_some_and(|doc| {
                    store_anchor_to_layout(&highlight.anchor).is_at(doc, from as usize, to as usize)
                });
            let location = if is_there {
                Some(Location {
                    chapter_index: index as usize,
                    start_char: from as usize,
                    end_char: to as usize,
                    tier: ResolutionTier::ExactOffset,
                    confidence: 1.0,
                })
            } else {
                Self::find_highlight(entry, &highlight)
            };
            found.push(ResolvedHighlightDto {
                highlight_id: highlight.id,
                chapter_index: location.as_ref().map_or(index, |l| usize_to_u32(l.chapter_index)),
                resolved: location.is_some(),
                start_char: location.as_ref().map(|l| usize_to_u32(l.start_char)),
                end_char: location.as_ref().map(|l| usize_to_u32(l.end_char)),
                picture: stored_picture(&highlight.anchor.start),
                tier: location.as_ref().map(|l| l.tier),
                confidence: location.as_ref().map(|l| l.confidence),
                page_index: None,
                rects: Vec::new(),
            });
        }
        Ok(found)
    }

    /// Create a note.
    pub fn create_note(&mut self, note: &NoteRecord) -> Result<NoteRecord, KruthiError> {
        Ok(self.store.create_note(note)?)
    }

    /// Update an existing note.
    pub fn update_note(&mut self, note: &NoteRecord) -> Result<NoteRecord, KruthiError> {
        Ok(self.store.update_note(note)?)
    }

    /// Fetch a single note by ID.
    pub fn get_note(&self, note_id: &str) -> Result<Option<NoteRecord>, KruthiError> {
        Ok(self.store.get_note(note_id)?)
    }

    /// List all non-deleted notes for `book_id`.
    pub fn list_notes(&self, book_id: &str) -> Result<Vec<NoteRecord>, KruthiError> {
        Ok(self.store.list_notes(book_id)?)
    }

    /// Soft-delete a note by ID.
    pub fn delete_note(&mut self, note_id: &str) -> Result<bool, KruthiError> {
        Ok(self.store.delete_note(note_id)?)
    }

    // ── Local-First Sync ─────────────────────────────────────────────────────

    /// Export append-only HLC-ordered sync operations strictly newer than `since_hlc`.
    pub fn export_sync_ops(&self, since_hlc: Option<&str>) -> Result<Vec<SyncOp>, KruthiError> {
        Ok(self.store.export_sync_ops(since_hlc)?)
    }

    /// Merge remote sync operations idempotently using LWW HLC ordering and tombstones.
    pub fn merge_sync_ops(&mut self, ops: &[SyncOp]) -> Result<MergeReport, KruthiError> {
        Ok(self.store.merge_sync_ops(ops)?)
    }

    // ── Spoiler-Free AI ──────────────────────────────────────────────────────

    /// Assemble spoiler-free book context strictly bounded to the reader's current
    /// reading position (unless `options.allow_spoilers` is explicitly `true`).
    pub fn build_spoiler_free_context(
        &self,
        book_id: &str,
        options: &AskBookOptions,
    ) -> Result<SpoilerFreeContextDto, KruthiError> {
        let built = self.assemble_context(book_id, options)?;
        Ok(built_context_to_dto(&built))
    }

    /// Dynamically query available models from the configured AI provider.
    pub fn list_ai_models(&self, config: ProviderConfig) -> Result<Vec<ModelInfo>, KruthiError> {
        let provider = build_provider(config)?;
        Ok(provider.list_models()?)
    }

    /// Ask a question about an open book with spoiler-free context enforcement.
    pub fn ask_book(
        &self,
        book_id: &str,
        config: ProviderConfig,
        question: &str,
        options: &AskBookOptions,
    ) -> Result<ChatResponse, KruthiError> {
        let mut effective = options.clone();
        if effective.search_query.is_none() && !question.trim().is_empty() {
            effective.search_query = Some(question.to_string());
        }
        let ctx = self.assemble_context(book_id, &effective)?;
        let mut req = ctx.build_chat_request(&effective.model, question);
        if let Some(max_tokens) = effective.max_tokens {
            req = req.with_max_tokens(max_tokens);
        }
        if let Some(temp) = effective.temperature {
            req = req.with_temperature(temp);
        }
        let provider = build_provider(config)?;
        Ok(provider.complete(&req)?)
    }

    /// Ask a question about an open book with streaming SSE delivery and early cancellation.
    pub fn ask_book_stream(
        &self,
        book_id: &str,
        config: ProviderConfig,
        question: &str,
        options: &AskBookOptions,
        on_event: &mut dyn FnMut(StreamEvent) -> ControlFlow<()>,
    ) -> Result<ChatResponse, KruthiError> {
        let mut effective = options.clone();
        if effective.search_query.is_none() && !question.trim().is_empty() {
            effective.search_query = Some(question.to_string());
        }
        let ctx = self.assemble_context(book_id, &effective)?;
        let mut req = ctx.build_chat_request(&effective.model, question);
        if let Some(max_tokens) = effective.max_tokens {
            req = req.with_max_tokens(max_tokens);
        }
        if let Some(temp) = effective.temperature {
            req = req.with_temperature(temp);
        }
        let provider = build_provider(config)?;
        Ok(provider.stream(&req, on_event)?)
    }

    fn assemble_context(
        &self,
        book_id: &str,
        options: &AskBookOptions,
    ) -> Result<BuiltContext, KruthiError> {
        let entry = self.open_entry(book_id)?;
        let chapter_count = entry.source.chapter_count();

        let policy = if options.allow_spoilers {
            SpoilerPolicy::AllowFullBook
        } else if let Some(ref loc) = options.reading_locator {
            SpoilerPolicy::StrictUpTo(ReadingPosition::from(loc))
        } else if let Some(progress) = self.store.get_reading_progress(book_id)? {
            SpoilerPolicy::StrictUpTo(store_locator_to_reading_position(&progress.locator))
        } else {
            // Fail-closed: if no reading progress exists yet, allow 0 chars read.
            SpoilerPolicy::StrictUpTo(ReadingPosition::new(0, 0))
        };

        let max_context_chars = options.max_context_chars as usize;
        let mut chapters = Vec::new();
        if chapter_count > 0 {
            let max_ch = match policy {
                SpoilerPolicy::StrictUpTo(pos) => (pos.chapter_index as usize).min(chapter_count - 1),
                SpoilerPolicy::AllowFullBook => chapter_count - 1,
            };

            // Walk backwards from the active boundary chapter so we never load all
            // 100 chapters into RAM on a large stress book.
            let mut accumulated_chars = 0usize;
            let mut cost_left = MAX_READING_COST;
            let mut first_err = None;
            for idx in (0..=max_ch).rev() {
                if cost_left == 0 {
                    break;
                }
                if idx != max_ch && entry.source.is_repeated_chapter(idx) {
                    continue;
                }
                let result = entry.source.search_document(idx);
                let text_len = result.as_ref().map_or(0, |doc| doc.plain_text.len());
                cost_left = cost_left.saturating_sub(reading_cost(&*entry.source, idx, text_len));
                let doc = match result {
                    Ok(doc) => doc,
                    // One unreadable chapter must not rule out questions about the rest.
                    Err(err) => {
                        first_err.get_or_insert(err);
                        continue;
                    }
                };
                let effective_len = match policy {
                    SpoilerPolicy::StrictUpTo(pos) if idx == pos.chapter_index as usize => {
                        (pos.char_offset as usize).min(doc.plain_text.chars().count())
                    }
                    _ => doc.plain_text.chars().count(),
                };
                accumulated_chars = accumulated_chars.saturating_add(effective_len);
                chapters.push(ChapterContext {
                    chapter_index: usize_to_u32(idx),
                    title: doc.title,
                    plain_text: doc.plain_text,
                });
                if accumulated_chars >= max_context_chars {
                    break;
                }
            }
            if let Some(err) = first_err.filter(|_| chapters.is_empty()) {
                return Err(err.into());
            }
            chapters.reverse();
        }

        // Retrieve FTS5 search hits. Under `StrictUpTo(pos)`, restrict FTS5 retrieval to
        // strictly earlier chapters (`pos.chapter_index.checked_sub(1)`) because FTS5
        // `snippet()` extracts a ~24-token window anywhere inside a ~750-word chunk while
        // reporting the chunk's starting `char_offset`, which could otherwise leak unread
        // text past `pos.char_offset` in the current chapter (whose read prefix
        // `[0, pos.char_offset)` is already included directly in `chapters`).
        let mut ai_hits = Vec::new();
        if options.max_search_hits > 0 {
            if let Some(ref query) = options.search_query {
                if !query.trim().is_empty() {
                    let search_max_chapter = match policy {
                        SpoilerPolicy::StrictUpTo(pos) => {
                            pos.chapter_index.checked_sub(1).map(Some)
                        }
                        SpoilerPolicy::AllowFullBook => Some(None),
                    };
                    if let Some(max_chapter) = search_max_chapter {
                        let hits = self.store.search(
                            query,
                            Some(book_id),
                            max_chapter,
                            options.max_search_hits,
                        )?;
                        ai_hits = hits.into_iter().map(search_hit_to_ai).collect();
                    }
                }
            }
        }

        // Retrieve highlights and attach any associated notes.
        let highlights = self.list_highlights(book_id)?;
        let notes = self.store.list_notes(book_id)?;
        let mut notes_by_hl: HashMap<String, Vec<String>> = HashMap::new();
        for note in notes {
            if let Some(hl_id) = note.highlight_id {
                notes_by_hl.entry(hl_id).or_default().push(note.body);
            }
        }
        let mut ai_highlights = Vec::new();
        let mut unplaced_highlights = 0;
        for mut hl in highlights {
            // Judge spoilers by where the text is now, not where an older edition had it.
            match Self::find_highlight(entry, &hl) {
                Some(found) => {
                    let chapter = usize_to_u32(found.chapter_index);
                    let start = usize_to_u32(found.start_char);
                    hl.anchor.start = StoreLocator::new(chapter, start, None);
                    hl.anchor.end = StoreLocator::new(chapter, usize_to_u32(found.end_char), None);
                }
                None if matches!(policy, SpoilerPolicy::StrictUpTo(_)) => {
                    unplaced_highlights += 1;
                    continue;
                }
                None => {}
            }
            let attached = notes_by_hl.get(&hl.id).map(|bodies| bodies.join("\n"));
            ai_highlights.push(highlight_to_ai(&hl, attached));
        }

        let meta = entry.source.metadata();
        let builder = ContextBuilder::with_policy(policy)
            .book_metadata(Some(&meta.title), meta.authors.first().map(String::as_str))
            .max_context_chars(max_context_chars)
            .chapters(chapters)
            .search_hits(ai_hits)
            .highlights(ai_highlights);

        let mut built = builder.build();
        built.excluded_future_highlights = built
            .excluded_future_highlights
            .saturating_add(unplaced_highlights);
        if let SpoilerPolicy::StrictUpTo(pos) = policy {
            if chapter_count > 0 {
                let skipped_future =
                    chapter_count.saturating_sub((pos.chapter_index as usize).saturating_add(1));
                built.excluded_future_chapters =
                    built.excluded_future_chapters.saturating_add(skipped_future);
            }
        }
        Ok(built)
    }

    fn open_entry(&self, book_id: &str) -> Result<&OpenBookEntry, KruthiError> {
        self.open_books
            .get(book_id)
            .ok_or_else(|| KruthiError::BookNotOpen(book_id.to_string()))
    }
}

/// The ID that earlier versions gave to a book without a publisher identifier.
fn legacy_path_id(path: &str) -> String {
    let canonical = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());
    format!("file:{canonical}")
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
