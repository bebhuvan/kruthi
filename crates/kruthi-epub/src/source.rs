//! Format-agnostic `BookSource` trait so future formats (e.g. PDF) plug in cleanly.

use serde::{Deserialize, Serialize};

use crate::error::EpubError;
use crate::ir::{ChapterDocument, ReaderStyle};
use crate::links::{LinkTarget, Place};
use crate::opf::Metadata;
use crate::toc::TocEntry;

/// Plain-text search payload for a single chapter/section.
///
/// `plain_text` maintains 100% `char_offset` parity with [`ChapterDocument::plain_text`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchDocument {
    pub chapter_index: usize,
    pub title: Option<String>,
    pub plain_text: String,
}

/// Decoded cover image payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverImage {
    pub media_type: String,
    pub data: Vec<u8>,
}

/// Format-agnostic interface for any book source (EPUB 2/3 in v1; PDF in v2).
pub trait BookSource: Send {
    fn metadata(&self) -> &Metadata;
    fn toc(&self) -> &[TocEntry];
    /// Hash of the contents, used to recognise the same book in another file.
    fn content_fingerprint(&self) -> Option<String> {
        None
    }
    /// Defects found while opening the book that were worked around.
    fn warnings(&self) -> &[String] {
        &[]
    }
    fn chapter_count(&self) -> usize;
    fn chapter_href(&self, spine_index: usize) -> Option<&str>;
    /// Whether this chapter is the same file as an earlier one in the reading order.
    fn is_repeated_chapter(&self, _spine_index: usize) -> bool {
        false
    }
    /// Size of the chapter's file, or 0 if it is not known.
    fn chapter_file_size(&self, _spine_index: usize) -> u64 {
        0
    }
    fn load_chapter(
        &self,
        spine_index: usize,
        reader_style: &ReaderStyle,
    ) -> Result<ChapterDocument, EpubError>;
    /// Where the link at a character of a chapter leads. `None` if no link is there.
    fn follow_link(
        &self,
        _spine_index: usize,
        _char_offset: usize,
        _reader_style: &ReaderStyle,
    ) -> Result<Option<LinkTarget>, EpubError> {
        Ok(None)
    }
    /// Where the element named by `fragment` is in a chapter, or the chapter's start.
    fn find_place(
        &self,
        spine_index: usize,
        fragment: Option<&str>,
        _reader_style: &ReaderStyle,
    ) -> Result<Place, EpubError> {
        Ok(Place {
            spine_index,
            is_exact: fragment.is_none_or(str::is_empty),
            ..Place::default()
        })
    }
    fn read_resource(&self, path: &str) -> Result<Vec<u8>, EpubError>;
    fn cover_image(&self) -> Result<Option<CoverImage>, EpubError>;

    /// Extract canonical plain text for full-text indexing.
    ///
    /// Uses `load_chapter` with default style so `SearchDocument::plain_text`
    /// has 100% identical `char_offset` alignment with `ChapterDocument::plain_text`.
    fn search_document(&self, spine_index: usize) -> Result<SearchDocument, EpubError> {
        let doc = self.load_chapter(spine_index, &ReaderStyle::default())?;
        Ok(SearchDocument {
            chapter_index: spine_index,
            title: doc.title,
            plain_text: doc.plain_text,
        })
    }
}
