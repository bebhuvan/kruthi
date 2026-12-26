//! EPUB 2 & 3 OPF package parser (metadata, manifest, spine, 3-step cover resolution).

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::container::{parent_dir, resolve_relative_path};
use crate::error::EpubError;
use crate::limits::{MAX_MANIFEST_ITEMS, MAX_SPINE_ITEMS};
use crate::text::with_xml;
use crate::warnings::Warnings;

/// EPUB specification major version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EpubVersion {
    V2,
    V3,
}

/// Spine reading progression direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PageProgressionDirection {
    #[default]
    Default,
    Ltr,
    Rtl,
}

/// Book-level metadata extracted from the OPF `<metadata>` element.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    pub title: String,
    pub authors: Vec<String>,
    pub language: Option<String>,
    pub identifier: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub subjects: Vec<String>,
    pub date: Option<String>,
    pub modified: Option<String>,
    pub rights: Option<String>,
    pub version: Option<EpubVersion>,
    pub cover_href: Option<String>,
    pub cover_media_type: Option<String>,
    /// Extra OPF2 `<meta name content>` and OPF3 `<meta property>` entries.
    pub extra: BTreeMap<String, String>,
}

/// An item declared in the OPF `<manifest>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestItem {
    pub id: String,
    /// Normalized archive-relative path.
    pub href: String,
    /// Raw href string as written in the OPF.
    pub raw_href: String,
    pub media_type: String,
    /// Whitespace-separated EPUB 3 `properties` tokens.
    pub properties: Vec<String>,
}

/// A reading-order item declared in the OPF `<spine>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpineItem {
    pub idref: String,
    /// Normalized archive-relative path resolved from the manifest.
    pub href: String,
    pub media_type: String,
    pub linear: bool,
}

/// Parsed OPF package document.
#[derive(Debug, Clone)]
pub struct OpfPackage {
    pub version: EpubVersion,
    pub opf_path: String,
    pub opf_dir: String,
    pub metadata: Metadata,
    pub manifest: HashMap<String, ManifestItem>,
    pub spine: Vec<SpineItem>,
    pub page_progression_direction: PageProgressionDirection,
    pub ncx_id: Option<String>,
    pub nav_href: Option<String>,
    /// Normalized archive path -> spine index (O(1) lookup for TOC & internal links).
    pub href_to_spine: HashMap<String, usize>,
    /// Lowercased normalized archive path -> spine index (case-insensitive fallback).
    pub href_lower_to_spine: HashMap<String, usize>,
}

impl OpfPackage {
    /// Resolve a normalized archive path to its spine index (exact, then case-insensitive).
    pub fn spine_index_for_href(&self, href: &str) -> Option<usize> {
        self.href_to_spine
            .get(href)
            .copied()
            .or_else(|| self.href_lower_to_spine.get(&href.to_lowercase()).copied())
    }
}

/// Longest media type kept. Real ones are far shorter, and every chapter has a copy.
const MAX_MEDIA_TYPE_BYTES: usize = 256;

/// Parse an OPF XML document into an [`OpfPackage`].
///
/// Damaged XML is repaired where possible, and unusable manifest or spine entries
/// are skipped. Both are reported in `warnings`.
pub fn parse_opf(
    opf_path: &str,
    opf_xml: &str,
    warnings: &mut Warnings,
) -> Result<OpfPackage, EpubError> {
    let parsed = with_xml(opf_path, opf_xml, |doc| read_package(opf_path, doc))?;
    if parsed.repaired {
        warnings.push("the package file was damaged and repaired");
    }
    let (package, skipped) = parsed.value;
    for note in skipped.into_vec() {
        warnings.push(&note);
    }
    Ok(package)
}

fn read_package(
    opf_path: &str,
    doc: &roxmltree::Document<'_>,
) -> Result<(OpfPackage, Warnings), EpubError> {
    let mut warnings = Warnings::default();
    let root = doc.root_element();
    if root.tag_name().name() != "package" {
        return Err(EpubError::InvalidOpf(format!(
            "expected <package> root element, found <{}>",
            root.tag_name().name()
        )));
    }

    let version = match root.attribute("version") {
        Some(v) if v.trim().starts_with('3') => EpubVersion::V3,
        _ => EpubVersion::V2,
    };
    let unique_id_attr = root.attribute("unique-identifier").map(str::trim);
    let opf_dir = parent_dir(opf_path).to_string();

    // 1. Metadata
    let mut metadata = Metadata {
        version: Some(version),
        ..Metadata::default()
    };
    let mut cover_meta_id: Option<String> = None;

    if let Some(meta_node) = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "metadata")
    {
        // First pass: `<meta>` tags, including which titles are marked as the main one.
        let mut main_title_ids: HashSet<&str> = HashSet::new();
        // Very old books have one more level, `<dc-metadata>` and `<x-metadata>`.
        let is_group = |n: &roxmltree::Node<'_, '_>| n.tag_name().name().ends_with("-metadata");
        let entries: Vec<_> = meta_node
            .children()
            .flat_map(|n| if is_group(&n) { n.children().collect() } else { vec![n] })
            .filter(roxmltree::Node::is_element)
            .collect();
        for child in &entries {
            if child.tag_name().name() == "meta" {
                // EPUB 2: <meta name="..." content="..."/>
                if let (Some(name), Some(content)) =
                    (child.attribute("name"), child.attribute("content"))
                {
                    let name_t = name.trim();
                    let content_t = content.trim();
                    if name_t.eq_ignore_ascii_case("cover") && !content_t.is_empty() {
                        cover_meta_id = Some(content_t.to_string());
                    } else if !name_t.is_empty() && !content_t.is_empty() {
                        metadata
                            .extra
                            .entry(name_t.to_string())
                            .or_insert_with(|| content_t.to_string());
                    }
                }
                // EPUB 3: <meta property="..." refines="#...">value</meta>
                if let Some(prop) = child.attribute("property") {
                    let prop_t = prop.trim();
                    let val = child.text().unwrap_or("").trim();
                    if let Some(refines_attr) = child.attribute("refines") {
                        let target = refines_attr.trim().trim_start_matches('#');
                        if prop_t == "title-type" && val.eq_ignore_ascii_case("main") {
                            main_title_ids.insert(target);
                        }
                    } else if prop_t == "dcterms:modified" && !val.is_empty() {
                        metadata.modified = Some(val.to_string());
                    } else if !prop_t.is_empty() && !val.is_empty() {
                        metadata
                            .extra
                            .entry(prop_t.to_string())
                            .or_insert_with(|| val.to_string());
                    }
                }
            }
        }

        // Second pass: Dublin Core elements.
        let mut titles: Vec<(Option<String>, String)> = Vec::new();
        let mut identifiers: Vec<(Option<String>, String)> = Vec::new();

        for child in &entries {
            let local = child.tag_name().name().to_ascii_lowercase();
            let text = child.text().unwrap_or("").trim();
            if text.is_empty() {
                continue;
            }
            match local.as_str() {
                "title" => {
                    let id = child.attribute("id").map(str::to_owned);
                    titles.push((id, text.to_string()));
                }
                "creator" => metadata.authors.push(text.to_string()),
                "language" if metadata.language.is_none() => {
                    metadata.language = Some(text.to_string());
                }
                "identifier" => {
                    let id = child.attribute("id").map(str::to_owned);
                    identifiers.push((id, text.to_string()));
                }
                "publisher" if metadata.publisher.is_none() => {
                    metadata.publisher = Some(text.to_string());
                }
                "description" if metadata.description.is_none() => {
                    metadata.description = Some(text.to_string());
                }
                "subject" => metadata.subjects.push(text.to_string()),
                "date" if metadata.date.is_none() => {
                    metadata.date = Some(text.to_string());
                }
                "rights" if metadata.rights.is_none() => {
                    metadata.rights = Some(text.to_string());
                }
                _ => {}
            }
        }

        // Pick main title if refined with `title-type == "main"`, else first.
        if let Some((_, main_title)) = titles
            .iter()
            .find(|(id, _)| id.as_deref().is_some_and(|id| main_title_ids.contains(id)))
        {
            metadata.title = main_title.clone();
        } else if let Some((_, first_title)) = titles.into_iter().next() {
            metadata.title = first_title;
        }

        // Pick identifier matching package `unique-identifier`, else first.
        if let Some(uid) = unique_id_attr {
            if let Some((_, matched)) = identifiers
                .iter()
                .find(|(id_opt, _)| id_opt.as_deref() == Some(uid))
            {
                metadata.identifier = Some(matched.clone());
            }
        }
        if metadata.identifier.is_none() {
            if let Some((_, first_id)) = identifiers.into_iter().next() {
                metadata.identifier = Some(first_id);
            }
        }
    }

    // 2. Manifest
    let manifest_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "manifest")
        .ok_or_else(|| EpubError::InvalidOpf("missing <manifest> element".to_string()))?;

    let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
    let mut nav_href: Option<String> = None;
    let mut fallback_ncx_id: Option<String> = None;
    let mut pages: Vec<String> = Vec::new();

    for child in manifest_node.children().filter(|n| n.is_element()) {
        if child.tag_name().name() != "item" {
            continue;
        }
        if manifest.len() >= MAX_MANIFEST_ITEMS {
            warnings.push("the package lists too many files; the rest were skipped");
            break;
        }
        let id = match child.attribute("id") {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => continue,
        };
        let raw_href = match child.attribute("href") {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => continue,
        };
        let media_type = child
            .attribute("media-type")
            .map(str::trim)
            .filter(|m| m.len() <= MAX_MEDIA_TYPE_BYTES)
            .unwrap_or("")
            .to_string();
        let properties: Vec<String> = child
            .attribute("properties")
            .map(|p| p.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();

        let Ok(href) = resolve_relative_path(&opf_dir, &raw_href) else {
            warnings.push(&format!("skipped file '{id}' with an invalid path"));
            continue;
        };
        if properties.iter().any(|p| p == "nav") && nav_href.is_none() {
            nav_href = Some(href.clone());
        }
        if media_type.eq_ignore_ascii_case("application/x-dtbncx+xml") && fallback_ncx_id.is_none()
        {
            fallback_ncx_id = Some(id.clone());
        }

        let is_page = matches!(media_type.as_str(), "application/xhtml+xml" | "text/html" | "text/x-oeb1-document");
        if is_page && !properties.iter().any(|p| p == "nav") {
            pages.push(id.clone());
        }

        manifest.insert(
            id.clone(),
            ManifestItem {
                id,
                href,
                raw_href,
                media_type,
                properties,
            },
        );
    }

    // 3. Spine
    let spine_node = root
        .children()
        .find(|n| n.is_element() && n.tag_name().name() == "spine")
        .ok_or_else(|| EpubError::InvalidOpf("missing <spine> element".to_string()))?;

    let ncx_id = spine_node
        .attribute("toc")
        .map(|s| s.trim().to_string())
        .filter(|id| manifest.contains_key(id))
        .or(fallback_ncx_id);

    let page_progression_direction = match spine_node
        .attribute("page-progression-direction")
        .map(str::trim)
    {
        Some(v) if v.eq_ignore_ascii_case("ltr") => PageProgressionDirection::Ltr,
        Some(v) if v.eq_ignore_ascii_case("rtl") => PageProgressionDirection::Rtl,
        _ => PageProgressionDirection::Default,
    };

    let mut spine = Vec::new();
    let mut skipped_chapters = false;
    let mut href_to_spine = HashMap::new();
    let mut href_lower_to_spine = HashMap::new();

    let mut listed: Vec<(&str, bool)> = spine_node
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "itemref")
        .filter_map(|n| Some((n.attribute("idref")?.trim(), n.attribute("linear"))))
        .filter(|(idref, _)| !idref.is_empty())
        .map(|(idref, linear)| (idref, !linear.is_some_and(|v| v.trim().eq_ignore_ascii_case("no"))))
        .collect();
    if listed.is_empty() && !pages.is_empty() {
        warnings.push("the book does not say in which order its chapters are");
        listed = pages.iter().map(|id| (id.as_str(), true)).collect();
    }

    for (idref, linear) in listed {
        if spine.len() >= MAX_SPINE_ITEMS {
            warnings.push("the book lists too many chapters; the rest were skipped");
            break;
        }
        let Some(item) = manifest.get(idref) else {
            warnings.push(&format!("skipped chapter '{idref}', which is not in the book"));
            skipped_chapters = true;
            continue;
        };
        let idx = spine.len();
        href_to_spine.entry(item.href.clone()).or_insert(idx);
        href_lower_to_spine
            .entry(item.href.to_lowercase())
            .or_insert(idx);

        spine.push(SpineItem {
            idref: idref.to_string(),
            href: item.href.clone(),
            media_type: item.media_type.clone(),
            linear,
        });
    }

    if spine.is_empty() && skipped_chapters {
        return Err(EpubError::InvalidOpf(
            "none of the chapters listed in the package exist".to_string(),
        ));
    }

    // 4. 3-step cover resolution
    if let Some(cover_item) = resolve_cover_item(&manifest, cover_meta_id.as_deref()) {
        metadata.cover_href = Some(cover_item.href.clone());
        metadata.cover_media_type = Some(cover_item.media_type.clone());
    }

    let package = OpfPackage {
        version,
        opf_path: opf_path.to_string(),
        opf_dir,
        metadata,
        manifest,
        spine,
        page_progression_direction,
        ncx_id,
        nav_href,
        href_to_spine,
        href_lower_to_spine,
    };
    Ok((package, warnings))
}

/// 3-step deterministic cover image resolution:
/// 1. EPUB 3 `properties="cover-image"`
/// 2. EPUB 2 `<meta name="cover" content="id-or-href">`
/// 3. Heuristic: `image/*` item whose id or href contains `"cover"`
fn resolve_cover_item<'a>(
    manifest: &'a HashMap<String, ManifestItem>,
    cover_meta_id: Option<&str>,
) -> Option<&'a ManifestItem> {
    // Sort keys once for deterministic selection if multiple candidates exist.
    let mut items: Vec<&ManifestItem> = manifest.values().collect();
    items.sort_by(|a, b| a.id.cmp(&b.id));

    // Step 1: EPUB 3 `cover-image` property
    if let Some(item) = items
        .iter()
        .copied()
        .find(|it| it.properties.iter().any(|p| p == "cover-image"))
    {
        return Some(item);
    }

    // Step 2: EPUB 2 `<meta name="cover" content="..."/>`
    if let Some(meta_id) = cover_meta_id {
        if let Some(item) = manifest.get(meta_id) {
            return Some(item);
        }
        // Tolerance for buggy EPUB 2 files that put an href instead of a manifest id
        if let Some(item) = items.iter().copied().find(|it| {
            it.media_type.starts_with("image/")
                && (it.raw_href == meta_id || it.href.ends_with(meta_id))
        }) {
            return Some(item);
        }
    }

    // Step 3: Heuristic fallback
    items.iter().copied().find(|it| {
        it.media_type.starts_with("image/")
            && (it.id.to_ascii_lowercase().contains("cover")
                || it.href.to_ascii_lowercase().contains("cover"))
    })
}
