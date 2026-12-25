//! Unified Table of Contents parser: EPUB 3 Nav -> EPUB 2 NCX -> spine fallback.

use std::cell::Cell;
use std::io::{Read, Seek};

use serde::{Deserialize, Serialize};

use crate::container::{parent_dir, resolve_relative_path, split_href, EpubContainer};
use crate::dom::{parse_html, DomArena, NodeId, NodeKind};
use crate::error::EpubError;
use crate::limits::{check_attributes, check_namespaces, MAX_TOC_ENTRIES};
use crate::opf::OpfPackage;
use crate::text::{with_xml, Parsed};
use crate::warnings::Warnings;

/// Maximum allowed nesting depth when parsing EPUB 3 Nav or EPUB 2 NCX TOC trees.
const MAX_TOC_DEPTH: usize = 64;

/// A nested Table of Contents entry with resolved archive href, optional `#fragment`,
/// and resolved `spine_index`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntry {
    pub title: String,
    pub href: String,
    pub fragment: Option<String>,
    pub spine_index: Option<usize>,
    pub children: Vec<TocEntry>,
}

/// What the readers below need to resolve links and stay within limits.
struct TocContext<'a> {
    /// Folder that links are relative to.
    dir: &'a str,
    opf: &'a OpfPackage,
    entries_left: Cell<usize>,
}

impl<'a> TocContext<'a> {
    fn new(path: &'a str, opf: &'a OpfPackage) -> Self {
        Self {
            dir: parent_dir(path),
            opf,
            entries_left: Cell::new(MAX_TOC_ENTRIES),
        }
    }

    /// Count one more entry, unless there are too many already. Called before reading
    /// what is inside it, so that a parent is never dropped for its children.
    fn take_entry(&self) -> bool {
        let left = self.entries_left.get();
        self.entries_left.set(left.saturating_sub(1));
        left > 0
    }
}

/// Parse the book's Table of Contents using the canonical priority order:
/// 1. EPUB 3 Navigation Document (`<nav epub:type="toc">`)
/// 2. EPUB 2 NCX (`<navMap>`)
/// 3. Spine fallback
///
/// A damaged table of contents never prevents a book from opening: it is reported
/// in `warnings` and the next source is used.
pub fn parse_toc<R: Read + Seek>(
    container: &EpubContainer<R>,
    opf: &OpfPackage,
    warnings: &mut Warnings,
) -> Vec<TocEntry> {
    // 1. EPUB 3 Nav
    if let Some(ref nav_path) = opf.nav_href {
        if let Ok(nav_text) = container.read_text(nav_path) {
            let entries = parse_epub3_nav(nav_path, &nav_text, opf);
            if !entries.is_empty() {
                return entries;
            }
        }
        warnings.push("the EPUB 3 table of contents could not be used");
    }

    // 2. EPUB 2 NCX
    if let Some(ref ncx_id) = opf.ncx_id {
        if let Some(ncx_item) = opf.manifest.get(ncx_id) {
            let parsed = container
                .read_text(&ncx_item.href)
                .and_then(|text| parse_ncx(&ncx_item.href, &text, opf));
            match parsed {
                Ok(ncx) => {
                    if !ncx.value.is_empty() {
                        if ncx.repaired {
                            warnings.push("the table of contents was damaged and repaired");
                        }
                        return ncx.value;
                    }
                    warnings.push("the table of contents is empty");
                }
                Err(err) => warnings.push(&format!("could not read the table of contents: {err}")),
            }
        }
    }

    // 3. Spine fallback
    spine_fallback_toc(opf)
}

/// Parse an EPUB 3 Nav document (`roxmltree` fast-path with `html5ever` fallback).
fn parse_epub3_nav(nav_path: &str, nav_text: &str, opf: &OpfPackage) -> Vec<TocEntry> {
    let is_safe_xml = check_attributes(nav_text).and_then(|()| check_namespaces(nav_text));
    if is_safe_xml.is_ok() {
        if let Ok(doc) = roxmltree::Document::parse(nav_text) {
            let entries = parse_epub3_nav_xml(&doc, &TocContext::new(nav_path, opf));
            if !entries.is_empty() {
                return entries;
            }
        }
    }

    // Fallback for HTML5-only Nav docs (void <meta>/<link>, &nbsp; entities, etc.)
    match parse_html(nav_text) {
        Ok(arena) => parse_epub3_nav_html(&arena, &TocContext::new(nav_path, opf)),
        Err(_) => Vec::new(),
    }
}

fn parse_epub3_nav_xml(
    doc: &roxmltree::Document<'_>,
    ctx: &TocContext<'_>,
) -> Vec<TocEntry> {
    let nav_elements: Vec<roxmltree::Node<'_, '_>> = doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("nav"))
        .collect();

    let toc_nav = nav_elements
        .iter()
        .copied()
        .find(|n| {
            n.attributes().any(|a| {
                a.name().eq_ignore_ascii_case("type")
                    && a.value()
                        .split_whitespace()
                        .any(|tok| tok.eq_ignore_ascii_case("toc"))
            })
        })
        .or_else(|| {
            nav_elements.iter().copied().find(|n| {
                n.attribute("role")
                    .is_some_and(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("doc-toc")))
            })
        })
        .or_else(|| {
            nav_elements
                .iter()
                .copied()
                .find(|n| n.attribute("id").is_some_and(|id| id.eq_ignore_ascii_case("toc")))
        })
        .or_else(|| nav_elements.first().copied());

    let Some(nav) = toc_nav else {
        return Vec::new();
    };

    let Some(ol) = nav
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("ol"))
    else {
        return Vec::new();
    };

    parse_nav_ol_xml(ol, ctx, 0)
}

fn parse_nav_ol_xml(
    ol: roxmltree::Node<'_, '_>,
    ctx: &TocContext<'_>,
    depth: usize,
) -> Vec<TocEntry> {
    if depth >= MAX_TOC_DEPTH {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for li in ol
        .children()
        .filter(|n| n.is_element() && n.tag_name().name().eq_ignore_ascii_case("li"))
    {
        if !ctx.take_entry() {
            break;
        }
        let mut title = String::new();
        let mut href = String::new();
        let mut fragment = None;
        let mut spine_index = None;
        let mut children = Vec::new();

        for child in li.children().filter(|n| n.is_element()) {
            let tag = child.tag_name().name();
            if tag.eq_ignore_ascii_case("a") && title.is_empty() {
                title = collapse_whitespace(&collect_xml_text(child));
                if let Some(raw_href) = child.attribute("href") {
                    let (resolved, frag, sp_idx) = resolve_toc_href(ctx, raw_href);
                    href = resolved;
                    fragment = frag;
                    spine_index = sp_idx;
                }
            } else if tag.eq_ignore_ascii_case("span") && title.is_empty() {
                title = collapse_whitespace(&collect_xml_text(child));
            } else if tag.eq_ignore_ascii_case("ol") {
                children.extend(parse_nav_ol_xml(child, ctx, depth + 1));
            }
        }

        if !title.is_empty() || !children.is_empty() {
            entries.push(TocEntry {
                title,
                href,
                fragment,
                spine_index,
                children,
            });
        }
    }
    entries
}

fn parse_epub3_nav_html(arena: &DomArena, ctx: &TocContext<'_>) -> Vec<TocEntry> {
    let mut nav_nodes = Vec::new();
    for (id, node) in arena.nodes.iter().enumerate() {
        if let NodeKind::Element(ref el) = node.kind {
            if el.tag() == "nav" {
                nav_nodes.push(id);
            }
        }
    }

    let toc_nav = nav_nodes
        .iter()
        .copied()
        .find(|&id| {
            if let NodeKind::Element(ref el) = arena.nodes[id].kind {
                el.attr("epub:type")
                    .or_else(|| el.attr("type"))
                    .is_some_and(|v| v.split_whitespace().any(|t| t.eq_ignore_ascii_case("toc")))
            } else {
                false
            }
        })
        .or_else(|| {
            nav_nodes.iter().copied().find(|&id| {
                if let NodeKind::Element(ref el) = arena.nodes[id].kind {
                    el.attr("role")
                        .is_some_and(|r| r.split_whitespace().any(|t| t.eq_ignore_ascii_case("doc-toc")))
                } else {
                    false
                }
            })
        })
        .or_else(|| {
            nav_nodes.iter().copied().find(|&id| {
                if let NodeKind::Element(ref el) = arena.nodes[id].kind {
                    el.id.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("toc"))
                } else {
                    false
                }
            })
        })
        .or_else(|| nav_nodes.first().copied());

    let Some(nav_id) = toc_nav else {
        return Vec::new();
    };

    let Some(ol_id) = find_descendant_tag(arena, nav_id, "ol") else {
        return Vec::new();
    };

    parse_nav_ol_html(arena, ol_id, ctx, 0)
}

fn find_descendant_tag(arena: &DomArena, root: NodeId, tag: &str) -> Option<NodeId> {
    let mut stack: Vec<NodeId> = arena.nodes[root].children.iter().copied().rev().collect();
    while let Some(id) = stack.pop() {
        if let NodeKind::Element(ref el) = arena.nodes[id].kind {
            if el.tag() == tag {
                return Some(id);
            }
        }
        for &child in arena.nodes[id].children.iter().rev() {
            stack.push(child);
        }
    }
    None
}

fn parse_nav_ol_html(
    arena: &DomArena,
    ol_id: NodeId,
    ctx: &TocContext<'_>,
    depth: usize,
) -> Vec<TocEntry> {
    if depth >= MAX_TOC_DEPTH {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for &li_id in &arena.nodes[ol_id].children {
        let is_li = matches!(
            arena.nodes[li_id].kind,
            NodeKind::Element(ref el) if el.tag() == "li"
        );
        if !is_li {
            continue;
        }

        if !ctx.take_entry() {
            break;
        }
        let mut title = String::new();
        let mut href = String::new();
        let mut fragment = None;
        let mut spine_index = None;
        let mut children = Vec::new();

        for &child_id in &arena.nodes[li_id].children {
            if let NodeKind::Element(ref el) = arena.nodes[child_id].kind {
                if el.tag() == "a" && title.is_empty() {
                    let mut raw = String::new();
                    arena.collect_text(child_id, &mut raw);
                    title = collapse_whitespace(&raw);
                    if let Some(raw_href) = el.attr("href") {
                        let (resolved, frag, sp_idx) = resolve_toc_href(ctx, raw_href);
                        href = resolved;
                        fragment = frag;
                        spine_index = sp_idx;
                    }
                } else if el.tag() == "span" && title.is_empty() {
                    let mut raw = String::new();
                    arena.collect_text(child_id, &mut raw);
                    title = collapse_whitespace(&raw);
                } else if el.tag() == "ol" {
                    children.extend(parse_nav_ol_html(arena, child_id, ctx, depth + 1));
                }
            }
        }

        if !title.is_empty() || !children.is_empty() {
            entries.push(TocEntry {
                title,
                href,
                fragment,
                spine_index,
                children,
            });
        }
    }
    entries
}

/// Parse an EPUB 2 NCX document (`<navMap>`).
pub fn parse_ncx(
    ncx_path: &str,
    ncx_xml: &str,
    opf: &OpfPackage,
) -> Result<Parsed<Vec<TocEntry>>, EpubError> {
    with_xml(ncx_path, ncx_xml, |doc| {
        let ctx = &TocContext::new(ncx_path, opf);
        Ok(doc
            .descendants()
            .find(|n| n.is_element() && n.tag_name().name() == "navMap")
            .map(|nav_map| parse_nav_points(nav_map, ctx, 0))
            .unwrap_or_default())
    })
}

fn parse_nav_points(
    parent: roxmltree::Node<'_, '_>,
    ctx: &TocContext<'_>,
    depth: usize,
) -> Vec<TocEntry> {
    if depth >= MAX_TOC_DEPTH {
        return Vec::new();
    }
    let mut entries = Vec::new();
    for np in parent
        .children()
        .filter(|n| n.is_element() && n.tag_name().name() == "navPoint")
    {
        if !ctx.take_entry() {
            break;
        }
        let title = np
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "navLabel")
            .and_then(|label| {
                label
                    .children()
                    .find(|n| n.is_element() && n.tag_name().name() == "text")
            })
            .map(|t| collapse_whitespace(&collect_xml_text(t)))
            .unwrap_or_default();

        let (href, fragment, spine_index) = np
            .children()
            .find(|n| n.is_element() && n.tag_name().name() == "content")
            .and_then(|c| c.attribute("src"))
            .map(|src| resolve_toc_href(ctx, src))
            .unwrap_or_else(|| (String::new(), None, None));

        let children = parse_nav_points(np, ctx, depth + 1);

        if !title.is_empty() || !children.is_empty() {
            entries.push(TocEntry {
                title,
                href,
                fragment,
                spine_index,
                children,
            });
        }
    }
    entries
}

fn spine_fallback_toc(opf: &OpfPackage) -> Vec<TocEntry> {
    let has_linear = opf.spine.iter().any(|s| s.linear);
    let mut out = Vec::new();
    let mut num = 1usize;
    for (idx, item) in opf.spine.iter().enumerate() {
        if has_linear && !item.linear {
            continue;
        }
        out.push(TocEntry {
            title: format!("Chapter {num}"),
            href: item.href.clone(),
            fragment: None,
            spine_index: Some(idx),
            children: Vec::new(),
        });
        num += 1;
    }
    out
}

fn resolve_toc_href(
    ctx: &TocContext<'_>,
    raw_href: &str,
) -> (String, Option<String>, Option<usize>) {
    let (_, frag) = split_href(raw_href);
    let fragment = frag.map(str::to_owned);
    match resolve_relative_path(ctx.dir, raw_href) {
        Ok(norm) => {
            let sp_idx = ctx.opf.spine_index_for_href(&norm);
            (norm, fragment, sp_idx)
        }
        Err(_) => (String::new(), fragment, None),
    }
}

fn collect_xml_text(node: roxmltree::Node<'_, '_>) -> String {
    let mut out = String::new();
    for desc in node.descendants() {
        if desc.is_text() {
            if let Some(t) = desc.text() {
                out.push_str(t);
            }
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_ws = false;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                in_ws = true;
            }
        } else {
            if in_ws {
                out.push(' ');
                in_ws = false;
            }
            out.push(ch);
        }
    }
    out
}
