//! Lazy random-access EPUB ZIP container with strict path hygiene.

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::sync::Mutex;

use zip::ZipArchive;

use crate::error::EpubError;
use crate::limits::{MAX_PATH_BYTES, MAX_TEXT_BYTES};
use crate::text::{decode_text, with_xml};
use crate::warnings::Warnings;

/// Cap pre-allocation from untrusted ZIP central directory size headers (16 MiB).
const MAX_PREALLOC_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum allowed decompressed size of a single ZIP archive entry (64 MiB).
pub const MAX_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

/// Lazy random-access EPUB container backed by a ZIP archive.
///
/// Only the ZIP Central Directory is indexed on open; individual entries are
/// decompressed on demand. Wrapping `ZipArchive<R>` in a [`Mutex`] allows `&self`
/// access across [`crate::source::BookSource`] while keeping `EpubContainer<R>`
/// `Send + Sync` whenever `R: Read + Seek + Send`.
pub struct EpubContainer<R: Read + Seek> {
    archive: Mutex<ZipArchive<R>>,
    /// Normalized archive path -> ZIP entry index (O(1) exact lookup).
    exact_index: HashMap<String, usize>,
    /// Lowercased normalized archive path -> ZIP entry index (O(1) fallback).
    lower_index: HashMap<String, usize>,
}

impl<R: Read + Seek> EpubContainer<R> {
    /// Open a ZIP archive lazily, indexing only the Central Directory.
    pub fn new(reader: R) -> Result<Self, EpubError> {
        let archive = ZipArchive::new(reader)?;
        let len = archive.len();
        let mut exact_index = HashMap::with_capacity(len);
        let mut lower_index = HashMap::with_capacity(len);

        for idx in 0..len {
            if let Some(Ok(raw_name)) = archive.name_for_index(idx) {
                if let Ok(norm) = normalize_archive_path(&raw_name) {
                    if !norm.is_empty() {
                        let decoded_norm = if raw_name.contains('%') {
                            match percent_decode(&raw_name).and_then(|d| normalize_archive_path(&d))
                            {
                                Ok(dn) => Some(dn),
                                Err(_) => continue,
                            }
                        } else {
                            None
                        };

                        exact_index.entry(norm.clone()).or_insert(idx);
                        lower_index.entry(norm.to_lowercase()).or_insert(idx);

                        if let Some(dn) = decoded_norm {
                            if !dn.is_empty() && dn != norm {
                                exact_index.entry(dn.clone()).or_insert(idx);
                                lower_index.entry(dn.to_lowercase()).or_insert(idx);
                            }
                        }
                    }
                }
            }
        }

        Ok(Self {
            archive: Mutex::new(archive),
            exact_index,
            lower_index,
        })
    }

    /// Number of entries in the ZIP archive.
    pub fn len(&self) -> usize {
        self.exact_index.len()
    }

    /// Returns true if the archive has no indexed entries.
    pub fn is_empty(&self) -> bool {
        self.exact_index.is_empty()
    }

    /// Check whether an entry exists (using normalized exact or case-insensitive lookup).
    pub fn has_entry(&self, path: &str) -> bool {
        self.resolve_entry_index(path).is_ok()
    }

    /// Report a problem with the `mimetype` entry, if there is one.
    ///
    /// The entry only labels the file, and many readable books have it wrong, so it
    /// never prevents opening. `META-INF/container.xml` decides whether this is an EPUB.
    pub fn check_mimetype(&self, warnings: &mut Warnings) {
        let found = match self.read_text("mimetype") {
            Ok(text) => text,
            Err(EpubError::MissingEntry(_)) => {
                return warnings.push("the mimetype file is missing");
            }
            Err(err) => {
                return warnings.push(&format!("the mimetype file is unreadable: {err}"));
            }
        };
        let found = found.trim();
        if found != "application/epub+zip" {
            warnings.push(&format!("expected mimetype 'application/epub+zip', found '{found}'"));
        }
    }

    /// Parse `META-INF/container.xml` and return the normalized path to the OPF package file.
    pub fn parse_container_xml(&self, warnings: &mut Warnings) -> Result<String, EpubError> {
        const PATH: &str = "META-INF/container.xml";
        let xml = self.read_text(PATH)?;
        let parsed = with_xml(PATH, &xml, find_package_path)?;
        if parsed.repaired {
            warnings.push("the container file was damaged and repaired");
        }
        resolve_relative_path("", &parsed.value)
    }

    /// Resolve a path to a ZIP entry index with exact -> case-insensitive -> percent-decoded fallback.
    pub fn resolve_entry_index(&self, path: &str) -> Result<usize, EpubError> {
        let norm = normalize_archive_path(path)?;
        let decoded_norm = if path.contains('%') {
            let decoded = percent_decode(&norm)?;
            Some(normalize_archive_path(&decoded)?)
        } else {
            None
        };
        if let Some(&idx) = self.exact_index.get(&norm) {
            return Ok(idx);
        }
        let lower = norm.to_lowercase();
        if let Some(&idx) = self.lower_index.get(&lower) {
            return Ok(idx);
        }
        // Fallback: percent-decode if the caller passed a raw encoded path
        if let Some(ref dn) = decoded_norm {
            if dn != &norm {
                if let Some(&idx) = self.exact_index.get(dn) {
                    return Ok(idx);
                }
                if let Some(&idx) = self.lower_index.get(&dn.to_lowercase()) {
                    return Ok(idx);
                }
            }
        }
        Err(EpubError::MissingEntry(norm))
    }

    /// Checksum and size of an entry from the ZIP directory, without decompressing it.
    pub fn checksum(&self, path: &str) -> Option<(u32, u64)> {
        let idx = self.resolve_entry_index(path).ok()?;
        let mut archive = self.archive.lock().ok()?;
        let entry = archive.by_index_raw(idx).ok()?;
        Some((entry.crc32(), entry.size()))
    }

    /// Decompress and return the raw bytes of an archive entry, bounded by [`MAX_ENTRY_BYTES`].
    pub fn read_bytes(&self, path: &str) -> Result<Vec<u8>, EpubError> {
        self.read_up_to(path, MAX_ENTRY_BYTES)
    }

    fn read_up_to(&self, path: &str, limit: u64) -> Result<Vec<u8>, EpubError> {
        let idx = self.resolve_entry_index(path)?;
        let mut archive = self.archive.lock().map_err(|_| EpubError::LockPoisoned)?;
        let entry = archive.by_index(idx)?;
        let cap = entry.size().min(MAX_PREALLOC_BYTES) as usize;
        let mut buf = Vec::with_capacity(cap);
        let mut limited = entry.take(limit + 1);
        limited.read_to_end(&mut buf)?;
        if buf.len() as u64 > limit {
            return Err(EpubError::EntryTooLarge {
                path: path.to_string(),
                limit,
            });
        }
        Ok(buf)
    }

    /// Only the first bytes of an entry.
    pub fn read_head(&self, path: &str, most: u64) -> Result<Vec<u8>, EpubError> {
        let idx = self.resolve_entry_index(path)?;
        let mut archive = self.archive.lock().map_err(|_| EpubError::LockPoisoned)?;
        let mut buf = Vec::new();
        archive.by_index(idx)?.take(most).read_to_end(&mut buf)?;
        Ok(buf)
    }

    /// Read an entry as text in whatever encoding it uses, bounded by
    /// [`MAX_TEXT_BYTES`]. See [`decode_text`].
    pub fn read_text(&self, path: &str) -> Result<String, EpubError> {
        self.read_up_to(path, MAX_TEXT_BYTES).map(decode_text)
    }
}

fn find_package_path(doc: &roxmltree::Document<'_>) -> Result<String, EpubError> {
    let mut fallback: Option<&str> = None;
    for node in doc.descendants() {
        if !node.is_element() || node.tag_name().name() != "rootfile" {
            continue;
        }
        let full_path = match node.attribute("full-path") {
            Some(p) if !p.trim().is_empty() => p.trim(),
            _ => continue,
        };
        let is_opf = node
            .attribute("media-type")
            .is_none_or(|m| m.eq_ignore_ascii_case("application/oebps-package+xml"));
        if is_opf {
            return Ok(full_path.to_string());
        }
        fallback = fallback.or(Some(full_path));
    }
    fallback.map(str::to_string).ok_or_else(|| {
        EpubError::InvalidOpf("no <rootfile> found in META-INF/container.xml".to_string())
    })
}

/// Split an href into `(path_without_query, Option<fragment>)`.
pub fn split_href(href: &str) -> (&str, Option<&str>) {
    let (before_hash, fragment) = match href.split_once('#') {
        Some((p, f)) => (p, if f.is_empty() { None } else { Some(f) }),
        None => (href, None),
    };
    let path_only = match before_hash.split_once('?') {
        Some((p, _)) => p,
        None => before_hash,
    };
    (path_only, fragment)
}

/// Percent-decode `%HH` byte sequences into UTF-8.
///
/// Malformed `%` sequences (not followed by two ASCII hex digits) are passed
/// through literally to tolerate sloppy real-world EPUB hrefs.
pub fn percent_decode(input: &str) -> Result<String, EpubError> {
    if !input.contains('%') {
        return Ok(input.to_string());
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).map_err(|_| EpubError::InvalidPath(input.to_string()))
}

#[inline]
fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Normalize an archive-internal path and strictly reject traversal above root (`..`) or NUL bytes.
pub fn normalize_archive_path(path: &str) -> Result<String, EpubError> {
    if path.contains('\0') {
        return Err(EpubError::InvalidPath(path.to_string()));
    }
    let replaced = path.replace('\\', "/");
    let trimmed = replaced.trim_start_matches('/');
    let mut stack: Vec<&str> = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return Err(EpubError::InvalidPath(path.to_string()));
                }
            }
            s => stack.push(s),
        }
    }
    Ok(stack.join("/"))
}

/// Resolve a relative (or archive-root-relative) `href` against `base_dir`,
/// stripping `#fragment` and `?query`, percent-decoding, and normalizing safely.
pub fn resolve_relative_path(base_dir: &str, href: &str) -> Result<String, EpubError> {
    let (raw_path, _frag) = split_href(href);
    if base_dir.len() + raw_path.len() > MAX_PATH_BYTES {
        let start: String = raw_path.chars().take(100).collect();
        return Err(EpubError::InvalidPath(format!("{start}...")));
    }
    let decoded = percent_decode(raw_path)?;
    if decoded.starts_with('/') || base_dir.is_empty() {
        normalize_archive_path(&decoded)
    } else {
        let joined = format!("{base_dir}/{decoded}");
        normalize_archive_path(&joined)
    }
}

/// Return the parent directory of a normalized archive path (or `""` if at root).
#[inline]
pub fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
}
