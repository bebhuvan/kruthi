//! Lazy random-access EPUB ZIP container with strict path hygiene.

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::sync::Mutex;

use zip::ZipArchive;

use crate::error::EpubError;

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

    /// Validate the `mimetype` entry if present.
    ///
    /// If `mimetype` exists, it must equal `"application/epub+zip"` (after UTF-8 BOM
    /// stripping and ASCII whitespace trimming). If absent, it is tolerated so long as
    /// `META-INF/container.xml` exists.
    pub fn validate_mimetype(&self) -> Result<(), EpubError> {
        let bytes = match self.read_bytes("mimetype") {
            Ok(bytes) => bytes,
            Err(EpubError::MissingEntry(_)) => return Ok(()),
            Err(e) => return Err(e),
        };
        let stripped = strip_utf8_bom(&bytes);
        let text = std::str::from_utf8(stripped).map_err(|source| EpubError::Utf8 {
            path: "mimetype".to_string(),
            source,
        })?;
        let trimmed = text.trim();
        if trimmed != "application/epub+zip" {
            return Err(EpubError::InvalidMimetype(trimmed.to_string()));
        }
        Ok(())
    }

    /// Parse `META-INF/container.xml` and return the normalized path to the OPF package file.
    pub fn parse_container_xml(&self) -> Result<String, EpubError> {
        let xml = self.read_utf8("META-INF/container.xml")?;
        let doc = roxmltree::Document::parse(&xml).map_err(|e| EpubError::XmlParse {
            path: "META-INF/container.xml".to_string(),
            message: e.to_string(),
        })?;

        let mut preferred: Option<&str> = None;
        let mut fallback: Option<&str> = None;

        for node in doc.descendants() {
            if node.is_element() && node.tag_name().name() == "rootfile" {
                let full_path = match node.attribute("full-path") {
                    Some(p) if !p.trim().is_empty() => p.trim(),
                    _ => continue,
                };
                if fallback.is_none() {
                    fallback = Some(full_path);
                }
                let media_type = node.attribute("media-type");
                let is_opf = media_type.is_none()
                    || media_type.is_some_and(|m| m.eq_ignore_ascii_case("application/oebps-package+xml"));
                if is_opf && preferred.is_none() {
                    preferred = Some(full_path);
                }
            }
        }

        let opf_raw = preferred
            .or(fallback)
            .ok_or_else(|| EpubError::InvalidOpf("no <rootfile> found in META-INF/container.xml".to_string()))?;

        resolve_relative_path("", opf_raw)
    }

    /// Resolve a path to a ZIP entry index with exact -> case-insensitive -> percent-decoded fallback.
    fn resolve_entry_index(&self, path: &str) -> Result<usize, EpubError> {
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

    /// Decompress and return the raw bytes of an archive entry, bounded by [`MAX_ENTRY_BYTES`].
    pub fn read_bytes(&self, path: &str) -> Result<Vec<u8>, EpubError> {
        let idx = self.resolve_entry_index(path)?;
        let mut archive = self.archive.lock().map_err(|_| EpubError::LockPoisoned)?;
        let entry = archive.by_index(idx)?;
        let cap = entry.size().min(MAX_PREALLOC_BYTES) as usize;
        let mut buf = Vec::with_capacity(cap);
        let mut limited = entry.take(MAX_ENTRY_BYTES + 1);
        limited.read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX_ENTRY_BYTES {
            return Err(EpubError::EntryTooLarge {
                path: path.to_string(),
                limit: MAX_ENTRY_BYTES,
            });
        }
        Ok(buf)
    }

    /// Read an entry as strict UTF-8 after stripping any leading UTF-8 BOM.
    pub fn read_utf8(&self, path: &str) -> Result<String, EpubError> {
        let bytes = self.read_bytes(path)?;
        let stripped = strip_utf8_bom(&bytes);
        std::str::from_utf8(stripped)
            .map(str::to_owned)
            .map_err(|source| EpubError::Utf8 {
                path: path.to_string(),
                source,
            })
    }

    /// Read an entry as UTF-8 (lossy fallback for stray non-UTF-8 bytes in HTML/CSS)
    /// after stripping any leading UTF-8 BOM.
    pub fn read_utf8_lossy(&self, path: &str) -> Result<String, EpubError> {
        let bytes = self.read_bytes(path)?;
        if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            Ok(String::from_utf8_lossy(&bytes[3..]).into_owned())
        } else {
            match String::from_utf8(bytes) {
                Ok(s) => Ok(s),
                Err(e) => Ok(String::from_utf8_lossy(e.as_bytes()).into_owned()),
            }
        }
    }
}

/// Strip a leading UTF-8 BOM (`0xEF 0xBB 0xBF`) if present.
#[inline]
pub fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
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
