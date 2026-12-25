//! Unified, FFI-ready [`KruthiEngine`] facade orchestrating `kruthi-epub`,
//! `kruthi-layout`, `kruthi-store`, and `kruthi-ai`.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kruthi_ai::{
    build_provider, BuiltContext, ChapterContext, ChatResponse, ContextBuilder, ModelInfo,
    ProviderConfig, ReadingPosition, SpoilerPolicy, StreamEvent,
};
use kruthi_epub::{BookSource, EpubBook, PageProgressionDirection, ReaderStyle};
use kruthi_layout::{
    layout_chapter, resolve_anchor, resolve_cfi, AnchorResolution, HighlightAnchor as LayoutAnchor,
    ProportionalMeasurer, TextMeasurer, Viewport,
};
use kruthi_store::{
    BookRecord, HighlightRecord, MergeReport, NoteRecord, ReadingProgress, SearchDocument,
    SearchHit, Store, SyncOp,
};

use crate::adapters::{
    built_context_to_dto, chapter_layout_to_summary, highlight_to_ai, hit_test_to_dto,
    layout_anchor_to_store, metadata_to_dto, page_to_dto, search_hit_to_ai,
    store_anchor_to_layout, store_locator_to_reading_position, toc_to_dtos, usize_to_u32,
};
use crate::cache::{
    hash_reader_style, CachedChapter, ChapterLayoutCache, LayoutCacheKey, ViewportKey,
};
use crate::error::KruthiError;
use crate::types::{
    AskBookOptions, BookMetadataDto, BookSummary, ChapterLayoutSummary, CoreLocator,
    HitTestResultDto, IndexStatsDto, PageDto, ResolvedHighlightDto, ResolvedLocatorDto,
    SpoilerFreeContextDto, TocEntryDto,
};

struct OpenBookEntry {
    source: Box<dyn BookSource>,
    page_progression_direction: PageProgressionDirection,
}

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
    pub fn inspect_epub_file(path: &str) -> Result<BookSummary, KruthiError> {
        let book = EpubBook::open(path)?;
        let book_id = derive_book_id(book.metadata().identifier.as_deref(), path);
        let direction = book.page_progression_direction();
        let chapter_count = book.chapter_count();
        let metadata = metadata_to_dto(&book_id, book.metadata(), chapter_count, direction);
        let toc = toc_to_dtos(book.toc());
        Ok(BookSummary {
            book_id,
            metadata,
            toc,
            chapter_count: usize_to_u32(chapter_count),
            warnings: book.warnings().to_vec(),
        })
    }

    // ── Books & Library ──────────────────────────────────────────────────────

    /// Lazily open an EPUB from disk (< 20 ms) and register it in the library store.
    ///
    /// Does NOT parse chapters or build the FTS5 index; call [`Self::index_book`]
    /// explicitly when full-text search is desired.
    pub fn open_book(&mut self, path: &str) -> Result<BookSummary, KruthiError> {
        let book = EpubBook::open(path)?;
        let book_id = derive_book_id(book.metadata().identifier.as_deref(), path);
        let direction = book.page_progression_direction();
        self.register_open_book(book_id, Box::new(book), Some(path.to_string()), direction)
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
        let direction = book.page_progression_direction();
        self.register_open_book(book_id.to_string(), Box::new(book), None, direction)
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
        self.register_open_book(
            book_id.to_string(),
            source,
            None,
            PageProgressionDirection::Default,
        )
    }

    fn register_open_book(
        &mut self,
        book_id: String,
        source: Box<dyn BookSource>,
        file_path: Option<String>,
        direction: PageProgressionDirection,
    ) -> Result<BookSummary, KruthiError> {
        let now = now_epoch_ms();
        let meta = source.metadata();
        let chapter_count = source.chapter_count();
        let chapter_count_u32 = usize_to_u32(chapter_count);

        let existing = self.store.get_book(&book_id)?;
        let mut record = match existing {
            Some(mut rec) => {
                rec.title = meta.title.clone();
                rec.authors = meta.authors.clone();
                rec.language = meta.language.clone();
                rec.publisher = meta.publisher.clone();
                rec.identifier = meta.identifier.clone();
                if file_path.is_some() {
                    rec.file_path = file_path;
                }
                rec.chapter_count = chapter_count_u32;
                rec.last_opened_at = Some(now);
                rec.updated_at = now;
                rec
            }
            None => {
                let mut rec = BookRecord::new(book_id.clone(), meta.title.clone(), now);
                rec.authors = meta.authors.clone();
                rec.language = meta.language.clone();
                rec.publisher = meta.publisher.clone();
                rec.identifier = meta.identifier.clone();
                rec.format = "epub".to_string();
                rec.file_path = file_path;
                rec.chapter_count = chapter_count_u32;
                rec.last_opened_at = Some(now);
                rec
            }
        };
        if record.title.trim().is_empty() {
            record.title = book_id.clone();
        }
        self.store.upsert_book(&record)?;

        let metadata_dto = metadata_to_dto(&book_id, meta, chapter_count, direction);
        let toc = toc_to_dtos(source.toc());
        let warnings = source.warnings().to_vec();

        self.layout_cache.invalidate_book(&book_id);
        self.open_books.insert(
            book_id.clone(),
            OpenBookEntry {
                source,
                page_progression_direction: direction,
            },
        );

        Ok(BookSummary {
            book_id,
            metadata: metadata_dto,
            toc,
            chapter_count: chapter_count_u32,
            warnings,
        })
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
        Ok(page_to_dto(page))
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

        let resolved_offset = if let Some(ref cfi) = locator.cfi {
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
        let page_index = cached
            .layout
            .page_for_char_offset(resolved_offset as usize)
            .map(usize_to_u32)
            .unwrap_or(0);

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
        let cached = Arc::new(CachedChapter {
            layout,
            chapter_title,
        });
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

        let stream = (0..chapter_count).filter_map(|idx| match entry.source.search_document(idx) {
            Ok(doc) => {
                total_words =
                    total_words.saturating_add(doc.plain_text.split_whitespace().count() as u64);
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
        });

        let chunks_indexed = self.store.index_book_chapters_iter(book_id, stream)?;

        // One unreadable chapter must not hide the rest of the book from search,
        // but a book with no readable chapters is an error.
        if let Some(err) = first_err {
            if skipped_chapters.len() == chapter_count {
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
            chapters_indexed: chapter_count_u32 - usize_to_u32(skipped_chapters.len()),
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
        let progress = ReadingProgress {
            book_id: book_id.to_string(),
            locator: (&locator).into(),
            percentage,
            updated_at: now_epoch_ms(),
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
        Ok(self.store.list_highlights(book_id)?)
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

    /// Soft-delete a highlight by ID.
    pub fn delete_highlight(&mut self, highlight_id: &str) -> Result<bool, KruthiError> {
        Ok(self.store.delete_highlight(highlight_id)?)
    }

    /// Resolve a persisted highlight's resilient 4-tier anchor against an open book,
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

        let chapter_index = hl.anchor.start.chapter_index;
        let doc = {
            let entry = self.open_entry(book_id)?;
            let chapter_count = entry.source.chapter_count();
            if (chapter_index as usize) >= chapter_count {
                return Err(KruthiError::ChapterOutOfBounds {
                    chapter_index,
                    chapter_count: usize_to_u32(chapter_count),
                });
            }
            entry
                .source
                .load_chapter(chapter_index as usize, &ReaderStyle::default())?
        };

        let layout_anchor = store_anchor_to_layout(&hl.anchor);
        match resolve_anchor(&layout_anchor, &doc) {
            AnchorResolution::Resolved {
                start_char,
                end_char,
                tier,
                confidence,
            } => {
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
                    tier: Some(tier),
                    confidence: Some(confidence),
                    page_index,
                    rects,
                })
            }
            AnchorResolution::Unresolved => Ok(ResolvedHighlightDto {
                highlight_id: hl.id,
                chapter_index,
                resolved: false,
                start_char: None,
                end_char: None,
                tier: None,
                confidence: None,
                page_index: None,
                rects: Vec::new(),
            }),
        }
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
            for idx in (0..=max_ch).rev() {
                let doc = entry.source.search_document(idx)?;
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
        let highlights = self.store.list_highlights(book_id)?;
        let notes = self.store.list_notes(book_id)?;
        let mut notes_by_hl: HashMap<String, Vec<String>> = HashMap::new();
        for note in notes {
            if let Some(hl_id) = note.highlight_id {
                notes_by_hl.entry(hl_id).or_default().push(note.body);
            }
        }
        let ai_highlights = highlights
            .iter()
            .map(|hl| {
                let attached = notes_by_hl.get(&hl.id).map(|bodies| bodies.join("\n"));
                highlight_to_ai(hl, attached)
            })
            .collect();

        let meta = entry.source.metadata();
        let builder = ContextBuilder::with_policy(policy)
            .book_metadata(Some(&meta.title), meta.authors.first().map(String::as_str))
            .max_context_chars(max_context_chars)
            .chapters(chapters)
            .search_hits(ai_hits)
            .highlights(ai_highlights);

        let mut built = builder.build();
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

fn derive_book_id(identifier: Option<&str>, path: &str) -> String {
    if let Some(id) = identifier {
        let trimmed = id.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let canonical = std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| {
            Path::new(path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.to_string())
        });
    format!("file:{canonical}")
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
