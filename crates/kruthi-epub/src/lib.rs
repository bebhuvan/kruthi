//! `kruthi-epub`: Ultra-lean, high-performance EPUB 2 & 3 reader, HTML5 -> Document IR,
//! book CSS cascade, format-agnostic `BookSource` trait, and synthetic/stress EPUB generator.

pub mod container;
pub mod css;
pub mod dom;
pub mod error;
pub mod fingerprint;
pub mod html;
pub mod ir;
pub mod limits;
pub mod opf;
pub mod protection;
pub mod source;
pub mod synth;
pub mod text;
pub mod toc;
pub mod warnings;

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;
use std::sync::{Arc, Mutex};

pub use error::EpubError;
pub use ir::{
    Block, BlockKind, BreakBehavior, ChapterDocument, Color, ComputedBlockStyle,
    ComputedInlineStyle, FontFamily, FontStyle, FontWeight, Inline, ReaderStyle, TextAlign,
    WhiteSpace,
};
pub use opf::{EpubVersion, ManifestItem, Metadata, OpfPackage, PageProgressionDirection, SpineItem};
pub use source::{BookSource, CoverImage, SearchDocument};
pub use synth::{
    generate_sample_epub, generate_stress_epub, write_stress_epub, StressConfig, STRESS_SENTINELS,
};
pub use toc::TocEntry;

use crate::container::{parent_dir, resolve_relative_path, EpubContainer};
use crate::css::{parse_stylesheet, Stylesheet};
use crate::fingerprint::content_fingerprint;
use crate::html::html_to_chapter_document;
use crate::opf::parse_opf;
use crate::protection::{check_chapters, encrypted_files, is_encrypted};
use crate::toc::parse_toc;
use crate::warnings::Warnings;

/// An opened EPUB 2 or EPUB 3 book with lazy on-demand chapter loading and
/// per-book cached CSS stylesheets.
pub struct EpubBook<R: Read + Seek> {
    container: EpubContainer<R>,
    opf: OpfPackage,
    toc: Vec<TocEntry>,
    warnings: Vec<String>,
    /// Lazily populated CSS stylesheet cache (`normalized archive path -> Arc<Stylesheet>`).
    css_cache: Mutex<CssCache>,
}

/// Parsed stylesheets, or `None` for those that could not be read.
#[derive(Default)]
struct CssCache {
    sheets: HashMap<String, Option<Arc<Stylesheet>>>,
    /// Sum of [`Stylesheet::cost`] and the size of the paths.
    cost: usize,
}

impl EpubBook<File> {
    /// Open an EPUB file from disk lazily (< 20 ms even on 100-chapter books).
    pub fn open(path: impl AsRef<Path>) -> Result<Self, EpubError> {
        let file = File::open(path)?;
        Self::from_reader(file)
    }
}

impl EpubBook<Cursor<Vec<u8>>> {
    /// Open an EPUB from an in-memory byte buffer lazily.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, EpubError> {
        Self::from_reader(Cursor::new(bytes))
    }
}

impl<R: Read + Seek> EpubBook<R> {
    /// Open an EPUB from any `Read + Seek` reader.
    ///
    /// Only the ZIP central directory, `mimetype`, `META-INF/container.xml`,
    /// `META-INF/encryption.xml`, the OPF package, and the TOC (Nav/NCX) are read on open.
    pub fn from_reader(reader: R) -> Result<Self, EpubError> {
        let container = EpubContainer::new(reader)?;
        let mut warnings = Warnings::default();
        container.check_mimetype(&mut warnings);
        let opf_path = container.parse_container_xml(&mut warnings)?;

        let encrypted = encrypted_files(&container, &mut warnings);
        if is_encrypted(&container, &encrypted, &opf_path) {
            return Err(EpubError::DrmProtected);
        }
        let opf_xml = container.read_text(&opf_path)?;
        let opf = parse_opf(&opf_path, &opf_xml, &mut warnings)?;
        check_chapters(&container, &encrypted, &opf, &mut warnings)?;
        let toc = parse_toc(&container, &opf, &mut warnings);

        Ok(Self {
            container,
            opf,
            toc,
            warnings: warnings.into_vec(),
            css_cache: Mutex::default(),
        })
    }

    /// Book metadata extracted from OPF.
    pub fn metadata(&self) -> &Metadata {
        &self.opf.metadata
    }

    /// Parsed Table of Contents (EPUB 3 Nav -> EPUB 2 NCX -> spine fallback).
    pub fn toc(&self) -> &[TocEntry] {
        &self.toc
    }

    /// Defects found while opening the book that were worked around.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// Hash of the book's contents that stays the same when the file is moved,
    /// renamed, or given new metadata. Computed on each call.
    pub fn content_fingerprint(&self) -> String {
        content_fingerprint(&self.container, &self.opf)
    }

    /// Reading-order spine items.
    pub fn spine(&self) -> &[SpineItem] {
        &self.opf.spine
    }

    /// Full OPF manifest keyed by item ID.
    pub fn manifest(&self) -> &HashMap<String, ManifestItem> {
        &self.opf.manifest
    }

    /// EPUB specification major version.
    pub fn version(&self) -> EpubVersion {
        self.opf.version
    }

    /// Page progression direction from `<spine>`.
    pub fn page_progression_direction(&self) -> PageProgressionDirection {
        self.opf.page_progression_direction
    }

    /// Number of chapters in the spine.
    pub fn chapter_count(&self) -> usize {
        self.opf.spine.len()
    }

    /// Archive-relative href for a spine chapter.
    pub fn chapter_href(&self, spine_index: usize) -> Option<&str> {
        self.opf.spine.get(spine_index).map(|s| s.href.as_str())
    }

    /// Read raw bytes of any resource inside the EPUB archive.
    pub fn read_resource(&self, path: &str) -> Result<Vec<u8>, EpubError> {
        self.container.read_bytes(path)
    }

    /// Read the resolved cover image if present.
    pub fn cover_image(&self) -> Result<Option<CoverImage>, EpubError> {
        let Some(ref href) = self.opf.metadata.cover_href else {
            return Ok(None);
        };
        let data = self.container.read_bytes(href)?;
        let media_type = self
            .opf
            .metadata
            .cover_media_type
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());
        Ok(Some(CoverImage { media_type, data }))
    }

    /// Lazily parse and return the style-resolved [`ChapterDocument`] for `spine_index`.
    pub fn load_chapter(
        &self,
        spine_index: usize,
        reader_style: &ReaderStyle,
    ) -> Result<ChapterDocument, EpubError> {
        let len = self.opf.spine.len();
        let spine_item = self
            .opf
            .spine
            .get(spine_index)
            .ok_or(EpubError::SpineIndexOutOfBounds {
                index: spine_index,
                len,
            })?;

        let html_text = self.container.read_text(&spine_item.href)?;
        let chapter_dir = parent_dir(&spine_item.href);

        let mut doc = html_to_chapter_document(
            spine_index,
            &spine_item.href,
            &html_text,
            reader_style,
            |rel_href| self.load_cached_stylesheet(chapter_dir, rel_href),
        )?;

        if doc.title.is_none() {
            doc.title = find_toc_title_for_spine(&self.toc, spine_index);
        }
        if let Some(title) = &mut doc.title {
            if let Some((end, _)) = title.char_indices().nth(limits::MAX_TITLE_CHARS) {
                title.truncate(end);
            }
            title.shrink_to_fit();
        }

        Ok(doc)
    }

    fn load_cached_stylesheet(&self, chapter_dir: &str, rel_href: &str) -> Option<Arc<Stylesheet>> {
        let norm_path = resolve_relative_path(chapter_dir, rel_href).ok()?;

        if let Ok(cache) = self.css_cache.lock() {
            if let Some(sheet) = cache.sheets.get(&norm_path) {
                return sheet.clone();
            }
        }

        let css_text = self.container.read_text(&norm_path).ok();
        let parsed = css_text.map(|css| Arc::new(parse_stylesheet(&css)));

        if let Ok(mut cache) = self.css_cache.lock() {
            // Every entry costs something, including missing and empty sheets.
            let cost = 1 + norm_path.len() / 32 + parsed.as_ref().map_or(0, |sheet| sheet.cost());
            if cache.cost + cost > 2 * limits::MAX_STYLE_COST {
                *cache = CssCache::default();
            }
            if cache.sheets.insert(norm_path, parsed.clone()).is_none() {
                cache.cost += cost;
            }
        }
        parsed
    }
}

fn find_toc_title_for_spine(entries: &[TocEntry], spine_index: usize) -> Option<String> {
    for entry in entries {
        if entry.spine_index == Some(spine_index) && !entry.title.is_empty() {
            return Some(entry.title.clone());
        }
        if let Some(found) = find_toc_title_for_spine(&entry.children, spine_index) {
            return Some(found);
        }
    }
    None
}

impl<R: Read + Seek + Send> BookSource for EpubBook<R> {
    fn metadata(&self) -> &Metadata {
        EpubBook::metadata(self)
    }

    fn toc(&self) -> &[TocEntry] {
        EpubBook::toc(self)
    }

    fn content_fingerprint(&self) -> Option<String> {
        Some(EpubBook::content_fingerprint(self))
    }

    fn warnings(&self) -> &[String] {
        EpubBook::warnings(self)
    }

    fn chapter_count(&self) -> usize {
        EpubBook::chapter_count(self)
    }

    fn chapter_href(&self, spine_index: usize) -> Option<&str> {
        EpubBook::chapter_href(self, spine_index)
    }

    fn is_repeated_chapter(&self, spine_index: usize) -> bool {
        EpubBook::chapter_href(self, spine_index)
            .and_then(|href| self.opf.href_to_spine.get(href))
            .is_some_and(|&first| first != spine_index)
    }

    fn chapter_file_size(&self, spine_index: usize) -> u64 {
        EpubBook::chapter_href(self, spine_index)
            .and_then(|href| self.container.checksum(href))
            .map_or(0, |(_, size)| size)
    }

    fn load_chapter(
        &self,
        spine_index: usize,
        reader_style: &ReaderStyle,
    ) -> Result<ChapterDocument, EpubError> {
        EpubBook::load_chapter(self, spine_index, reader_style)
    }

    fn read_resource(&self, path: &str) -> Result<Vec<u8>, EpubError> {
        EpubBook::read_resource(self, path)
    }

    fn cover_image(&self) -> Result<Option<CoverImage>, EpubError> {
        EpubBook::cover_image(self)
    }
}
