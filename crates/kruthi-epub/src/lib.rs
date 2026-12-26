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
pub mod links;
pub mod opf;
pub mod pictures;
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
use std::sync::{Arc, Mutex, PoisonError};

pub use error::EpubError;
pub use ir::{
    Block, BlockKind, BreakBehavior, ChapterDocument, Color, ComputedBlockStyle,
    ComputedInlineStyle, FontFamily, FontStyle, FontWeight, Inline, ReaderStyle, Spacing, TextAlign,
    WhiteSpace,
};
pub use links::{LinkTarget, Note, Place, PlaceContent};
pub use opf::{EpubVersion, ManifestItem, Metadata, OpfPackage, PageProgressionDirection, SpineItem};
pub use source::{BookSource, CoverImage, SearchDocument};
pub use synth::{
    generate_sample_epub, generate_stress_epub, write_stress_epub, StressConfig, STRESS_SENTINELS,
};
pub use toc::TocEntry;

use crate::container::{parent_dir, resolve_relative_path, split_href, EpubContainer};
use crate::css::{parse_stylesheet, Stylesheet};
use crate::fingerprint::content_fingerprint;
use crate::dom::{parse_html, DomArena};
use crate::html::{extract_document, html_to_chapter_document, Tracker};
use crate::links::{find_fragment, link_around, missing, outside_target, Reference};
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
    /// Sizes of the pictures in chapters that were loaded, or `None` for those without one.
    picture_sizes: Mutex<HashMap<String, Option<(u32, u32)>>>,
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
            picture_sizes: Mutex::default(),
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

    /// Where the link at a character of a chapter leads. `None` if no link is there.
    pub fn follow_link(
        &self,
        spine_index: usize,
        char_offset: usize,
        reader_style: &ReaderStyle,
    ) -> Result<Option<LinkTarget>, EpubError> {
        let source_href = self.spine_href(spine_index)?;
        let source = self.parse_chapter(spine_index)?;
        let mut tracker = Tracker::node_at(char_offset);
        self.track(&source, spine_index, reader_style, &mut tracker)?;
        let Some((link, raw_href)) = tracker
            .found()
            .and_then(|content| link_around(&source, content.node))
        else {
            return Ok(None);
        };

        if let Some(target) = outside_target(raw_href) {
            return Ok(Some(target));
        }
        let Some((target_index, fragment)) = self.resolve_link(spine_index, raw_href) else {
            return Ok(Some(missing(raw_href)));
        };
        let other_chapter = if target_index == spine_index {
            None
        } else {
            Some(self.parse_chapter(target_index)?)
        };
        let chapter = other_chapter.as_ref().unwrap_or(&source);
        let place = self.place_in(chapter, target_index, fragment, reader_style)?;
        let note = fragment
            .and_then(|fragment| find_fragment(chapter, fragment))
            .and_then(|target| {
                Reference::new(&source, link)?.find_note(chapter, target, |href| {
                    let (index, fragment) = self.resolve_link(target_index, href)?;
                    let is_source = self.spine_href(index).ok()? == source_href;
                    fragment.filter(|_| is_source).map(str::to_owned)
                })
            });
        Ok(Some(LinkTarget::Place { place, note }))
    }

    /// Where the element named by `fragment` is in a chapter, for example from
    /// [`TocEntry::fragment`], which has no `#`. Without a fragment this is the start.
    pub fn find_place(
        &self,
        spine_index: usize,
        fragment: Option<&str>,
        reader_style: &ReaderStyle,
    ) -> Result<Place, EpubError> {
        self.spine_href(spine_index)?;
        let fragment = fragment.filter(|fragment| !fragment.is_empty());
        if fragment.is_none() {
            return Ok(chapter_start(spine_index, true));
        }
        let chapter = self.parse_chapter(spine_index)?;
        self.place_in(&chapter, spine_index, fragment, reader_style)
    }

    fn place_in(
        &self,
        chapter: &DomArena,
        spine_index: usize,
        fragment: Option<&str>,
        reader_style: &ReaderStyle,
    ) -> Result<Place, EpubError> {
        let Some(fragment) = fragment else {
            return Ok(chapter_start(spine_index, true));
        };
        let Some(target) = find_fragment(chapter, fragment) else {
            // By convention this is the start of the page.
            return Ok(chapter_start(spine_index, fragment.eq_ignore_ascii_case("top")));
        };
        let mut tracker = Tracker::content_from(chapter, target);
        let doc = self.track(chapter, spine_index, reader_style, &mut tracker)?;
        let content = tracker.found();
        Ok(Place {
            spine_index,
            char_offset: content.map_or(doc.total_chars, |content| content.char_offset),
            content: content.map_or(PlaceContent::Text, |content| content.kind),
            is_exact: true,
        })
    }

    /// The chapter and fragment that a link in chapter `from` leads to.
    fn resolve_link<'h>(&self, from: usize, raw_href: &'h str) -> Option<(usize, Option<&'h str>)> {
        if outside_target(raw_href).is_some() {
            return None;
        }
        let (path, fragment) = split_href(raw_href.trim());
        let source_href = self.chapter_href(from)?;
        if path.is_empty() {
            return Some((from, fragment));
        }
        let path = resolve_relative_path(parent_dir(source_href), path).ok()?;
        // The same file can be in the reading order more than once.
        let index = if path == source_href {
            from
        } else {
            self.opf.spine_index_for_href(&path)?
        };
        Some((index, fragment))
    }

    fn spine_href(&self, spine_index: usize) -> Result<&str, EpubError> {
        self.chapter_href(spine_index)
            .ok_or(EpubError::SpineIndexOutOfBounds {
                index: spine_index,
                len: self.opf.spine.len(),
            })
    }

    fn parse_chapter(&self, spine_index: usize) -> Result<DomArena, EpubError> {
        parse_html(&self.container.read_text(self.spine_href(spine_index)?)?)
    }

    /// Extract the text of a chapter to find something in it.
    fn track(
        &self,
        chapter: &DomArena,
        spine_index: usize,
        reader_style: &ReaderStyle,
        tracker: &mut Tracker,
    ) -> Result<ChapterDocument, EpubError> {
        let href = self.spine_href(spine_index)?;
        extract_document(chapter, spine_index, href, reader_style, tracker, |rel_href| {
            self.load_cached_stylesheet(parent_dir(href), rel_href)
        })
    }

    /// Lazily parse and return the style-resolved [`ChapterDocument`] for `spine_index`.
    pub fn load_chapter(
        &self,
        spine_index: usize,
        reader_style: &ReaderStyle,
    ) -> Result<ChapterDocument, EpubError> {
        let href = self.spine_href(spine_index)?;
        let html_text = self.container.read_text(href)?;
        let chapter_dir = parent_dir(href);

        let mut doc = html_to_chapter_document(
            spine_index,
            href,
            &html_text,
            reader_style,
            |rel_href| self.load_cached_stylesheet(chapter_dir, rel_href),
        )?;

        self.size_pictures(&mut doc.blocks);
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

    /// Give every picture the shape it has, at the size that the book asks for, if any.
    fn size_pictures(&self, blocks: &mut [Block]) {
        for block in blocks {
            if let BlockKind::Image { src, width, height, .. } = &mut block.kind {
                self.size_picture(src, width, height);
            }
            for inline in &mut block.inlines {
                if let Inline::Image { src, width, height, .. } = inline {
                    self.size_picture(src, width, height);
                }
            }
            self.size_pictures(&mut block.children);
        }
    }

    fn size_picture(&self, src: &str, width: &mut Option<u32>, height: &mut Option<u32>) {
        let mut sizes = self.picture_sizes.lock().unwrap_or_else(PoisonError::into_inner);
        let size = match sizes.get(src) {
            Some(size) => *size,
            None => {
                let head = self.container.read_head(src, pictures::HEAD_BYTES).unwrap_or_default();
                let size = pictures::size(&head);
                sizes.insert(src.to_string(), size);
                size
            }
        };
        if let Some(size) = size {
            let (w, h) = pictures::shown(size, *width, *height);
            (*width, *height) = (Some(w), Some(h));
        }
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

fn chapter_start(spine_index: usize, is_exact: bool) -> Place {
    Place {
        spine_index,
        is_exact,
        ..Place::default()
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

    fn follow_link(
        &self,
        spine_index: usize,
        char_offset: usize,
        reader_style: &ReaderStyle,
    ) -> Result<Option<LinkTarget>, EpubError> {
        EpubBook::follow_link(self, spine_index, char_offset, reader_style)
    }

    fn find_place(
        &self,
        spine_index: usize,
        fragment: Option<&str>,
        reader_style: &ReaderStyle,
    ) -> Result<Place, EpubError> {
        EpubBook::find_place(self, spine_index, fragment, reader_style)
    }

    fn read_resource(&self, path: &str) -> Result<Vec<u8>, EpubError> {
        EpubBook::read_resource(self, path)
    }

    fn cover_image(&self) -> Result<Option<CoverImage>, EpubError> {
        EpubBook::cover_image(self)
    }
}
