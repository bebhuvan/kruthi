//! HTML5 DOM -> Book Document IR conversion with exact single-pass offset accounting.

use std::ops::Range;
use std::sync::Arc;

use crate::container::{parent_dir, resolve_relative_path, split_href};
use crate::css::{parse_stylesheet, root_block_style, CascadeIndex, Display, Stylesheet};
use crate::dom::{parse_html, DomArena, ElementData, NodeId, NodeKind};
use crate::error::EpubError;
use crate::ir::{
    Block, BlockKind, BreakBehavior, ChapterDocument, ComputedBlockStyle, ComputedInlineStyle,
    Inline, ReaderStyle, WhiteSpace,
};
use crate::links::{url_scheme, PlaceContent};
use crate::limits::{
    MAX_CHAPTER_CHARS, MAX_LINE_BREAKS, MAX_LINKED_STYLESHEETS, MAX_LINK_BYTES, MAX_LINK_LEN,
    MAX_PARAGRAPH_COST, MAX_STYLE_COST, WIDE_CHAR_COST,
};

/// First of the East Asian characters that a line can break after.
const FIRST_WIDE_CHAR: char = '\u{2E80}';

/// Maximum DOM nesting depth traversed during HTML5-to-IR extraction.
const MAX_DOM_DEPTH: usize = 256;

/// Convert raw chapter HTML5/XHTML into a style-resolved [`ChapterDocument`] IR.
///
/// `resolve_stylesheet` is called for each `<link rel="stylesheet" href="...">`
/// with the raw `href` attribute so the caller (`EpubBook`) can resolve and cache
/// parsed [`Stylesheet`]s across chapters.
///
/// Fails only if the chapter exceeds one of the [`crate::limits`].
pub fn html_to_chapter_document<F>(
    spine_index: usize,
    chapter_href: &str,
    html: &str,
    reader_style: &ReaderStyle,
    resolve_stylesheet: F,
) -> Result<ChapterDocument, EpubError>
where
    F: FnMut(&str) -> Option<Arc<Stylesheet>>,
{
    let arena = parse_html(html)?;
    let mut tracker = Tracker::default();
    extract_document(&arena, spine_index, chapter_href, reader_style, &mut tracker, resolve_stylesheet)
}

/// What to find while the text of a chapter is extracted.
#[derive(Default)]
enum Wanted {
    #[default]
    Nothing,
    /// The first content from these nodes, which are marked `true`.
    ContentOf(Vec<bool>),
    /// The text node with the character at this offset.
    NodeAt(usize),
}

/// Relates elements to places in the text of their chapter.
#[derive(Default)]
pub(crate) struct Tracker {
    wanted: Wanted,
    found: Option<Content>,
    /// Where the last image was, and how many there have been at that offset.
    images: (usize, usize),
}

/// A piece of a chapter's visible content.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Content {
    pub node: NodeId,
    pub char_offset: usize,
    pub kind: PlaceContent,
}

impl Tracker {
    /// Find the first visible content at or after `target`, which may itself be empty
    /// or hidden.
    pub fn content_from(arena: &DomArena, target: NodeId) -> Self {
        let mut is_wanted = vec![false; arena.nodes.len()];
        let mut reached = false;
        for node in arena.descendants(arena.document) {
            reached |= node == target;
            is_wanted[node] = reached;
        }
        // A drawing is visited as a whole.
        for node in arena.ancestors(target) {
            is_wanted[node] |= arena.element(node).is_some_and(|el| el.tag() == "svg");
        }
        Self {
            wanted: Wanted::ContentOf(is_wanted),
            ..Self::default()
        }
    }

    pub fn node_at(char_offset: usize) -> Self {
        Self {
            wanted: Wanted::NodeAt(char_offset),
            ..Self::default()
        }
    }

    pub fn found(&self) -> Option<Content> {
        self.found
    }

    /// Note that a node added these characters, or an image if there are none.
    fn visit(&mut self, node: NodeId, chars: Range<usize>, starts_with_space: bool) {
        if self.found.is_some() {
            return;
        }
        let kind = if chars.is_empty() {
            let (offset, count) = self.images;
            let earlier = if offset == chars.start { count } else { 0 };
            self.images = (chars.start, earlier + 1);
            PlaceContent::Image(earlier)
        } else {
            PlaceContent::Text
        };
        let content_start = chars.start + usize::from(starts_with_space);
        let is_match = match &self.wanted {
            Wanted::Nothing => false,
            Wanted::ContentOf(is_wanted) => {
                is_wanted[node] && (chars.is_empty() || content_start < chars.end)
            }
            Wanted::NodeAt(offset) => chars.contains(offset),
        };
        if is_match {
            self.found = Some(Content {
                node,
                char_offset: content_start,
                kind,
            });
        }
    }
}

/// Convert a parsed chapter, see [`html_to_chapter_document`].
pub(crate) fn extract_document<F>(
    arena: &DomArena,
    spine_index: usize,
    chapter_href: &str,
    reader_style: &ReaderStyle,
    tracker: &mut Tracker,
    mut resolve_stylesheet: F,
) -> Result<ChapterDocument, EpubError>
where
    F: FnMut(&str) -> Option<Arc<Stylesheet>>,
{
    let chapter_dir = parent_dir(chapter_href);

    // 1. Collect <title>, <link rel="stylesheet">, and <style> elements in document order.
    let mut head_title: Option<String> = None;
    let mut sheets = ChapterSheets::default();

    collect_head_assets(
        arena,
        arena.document,
        0,
        &mut head_title,
        &mut sheets,
        &mut resolve_stylesheet,
    );

    let sheet_refs: Vec<&Stylesheet> = sheets.sheets.iter().map(|sheet| &**sheet).collect();
    let cascade = CascadeIndex::from_stylesheets(&sheet_refs);

    // 2. Find <body> (or fall back to document root).
    let body_id = find_body(arena, arena.document).unwrap_or(arena.document);

    // 3. Extract blocks with single-pass PlainTextBuilder.
    let root_block = root_block_style(reader_style);
    let root_inline = ComputedInlineStyle::from_block(&root_block);
    let mut builder = PlainTextBuilder::new(arena.text_len());
    let mut scratch = Vec::with_capacity(32);

    let mut ctx = ExtractCtx {
        arena,
        cascade: &cascade,
        reader_style,
        chapter_dir,
        builder: &mut builder,
        scratch: &mut scratch,
        tracker,
        first_heading_title: None,
        holds_blocks: nodes_with_blocks(arena),
    };

    // Compute <body> style if body is an element (so body-level font/color/align inherit!)
    let (body_block_style, body_inline_style) = if matches!(arena.nodes[body_id].kind, NodeKind::Element(_)) {
        let (disp, blk, inl) = ctx.cascade.compute_style(
            ctx.arena,
            body_id,
            &root_block,
            &root_inline,
            ctx.reader_style,
            false,
            ctx.scratch,
        );
        if disp == Display::None {
            return Ok(ChapterDocument {
                spine_index,
                href: chapter_href.to_string(),
                title: head_title,
                blocks: Vec::new(),
                plain_text: String::new(),
                total_chars: 0,
            });
        }
        (blk, inl)
    } else {
        (root_block, root_inline)
    };

    let blocks = ctx.extract_container_children(body_id, &body_block_style, &body_inline_style, 0);
    let first_heading = ctx.first_heading_title;

    let title = head_title
        .filter(|t| !t.is_empty())
        .or(first_heading);

    if let Some(reason) = builder.exceeded {
        return Err(EpubError::LimitExceeded(reason));
    }
    let total_chars = builder.char_count;
    let plain_text = builder.buf;

    Ok(ChapterDocument {
        spine_index,
        href: chapter_href.to_string(),
        title,
        blocks,
        plain_text,
        total_chars,
    })
}

/// The book styles of one chapter, in document order.
#[derive(Default)]
struct ChapterSheets {
    sheets: Vec<Arc<Stylesheet>>,
    links: usize,
    /// Sum of [`Stylesheet::cost`].
    cost: usize,
}

impl ChapterSheets {
    fn is_full(&self) -> bool {
        self.cost > MAX_STYLE_COST
    }

    /// Count one more link, and tell whether to follow it.
    fn accepts_link(&mut self) -> bool {
        self.links += 1;
        self.links <= MAX_LINKED_STYLESHEETS && !self.is_full()
    }

    /// Add a sheet, unless that passes the limit. Everything after it is left out too.
    fn push(&mut self, sheet: Arc<Stylesheet>) {
        self.cost += sheet.cost();
        if !self.is_full() {
            self.sheets.push(sheet);
        }
    }
}

fn collect_head_assets<F>(
    arena: &DomArena,
    node_id: NodeId,
    depth: usize,
    head_title: &mut Option<String>,
    sheets: &mut ChapterSheets,
    resolve_stylesheet: &mut F,
) where
    F: FnMut(&str) -> Option<Arc<Stylesheet>>,
{
    if depth >= MAX_DOM_DEPTH {
        return;
    }
    if let NodeKind::Element(ref el) = arena.nodes[node_id].kind {
        match el.tag() {
            "title" if head_title.is_none() => {
                let mut t = String::new();
                arena.collect_text(node_id, &mut t);
                let trimmed = collapse_ascii_ws(&t);
                if !trimmed.is_empty() {
                    *head_title = Some(trimmed);
                }
                return;
            }
            "link" => {
                let is_css = el.attr("rel").is_some_and(|r| {
                    r.split_whitespace()
                        .any(|tok| tok.eq_ignore_ascii_case("stylesheet"))
                });
                if is_css && sheets.accepts_link() {
                    if let Some(sheet) = el.attr("href").and_then(resolve_stylesheet) {
                        sheets.push(sheet);
                    }
                }
                return;
            }
            "style" => {
                let mut css_text = String::new();
                arena.collect_text(node_id, &mut css_text);
                if !css_text.trim().is_empty() && !sheets.is_full() {
                    sheets.push(Arc::new(parse_stylesheet(&css_text)));
                }
                return;
            }
            "script" | "template" => return,
            _ => {}
        }
    }

    for &child in &arena.nodes[node_id].children {
        collect_head_assets(
            arena,
            child,
            depth + 1,
            head_title,
            sheets,
            resolve_stylesheet,
        );
    }
}

fn find_body(arena: &DomArena, root: NodeId) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(node_id) = stack.pop() {
        if let NodeKind::Element(ref el) = arena.nodes[node_id].kind {
            if el.tag() == "body" {
                return Some(node_id);
            }
        }
        for &child in arena.nodes[node_id].children.iter().rev() {
            stack.push(child);
        }
    }
    None
}

/// Single-pass canonical plain-text builder guaranteeing exact `char_offset` / `byte_offset`.
struct PlainTextBuilder {
    buf: String,
    char_count: usize,
    line_breaks: usize,
    /// Size of the current paragraph, see [`MAX_PARAGRAPH_COST`].
    paragraph_cost: usize,
    link_bytes: usize,
    /// The limit that was passed, if any. Nothing is added after that.
    exceeded: Option<&'static str>,
}

impl PlainTextBuilder {
    fn new(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            char_count: 0,
            line_breaks: 0,
            paragraph_cost: 0,
            link_bytes: 0,
            exceeded: None,
        }
    }

    fn ensure_block_separator(&mut self) {
        self.paragraph_cost = 0;
        if !self.buf.is_empty() && !self.buf.ends_with('\n') {
            self.buf.push('\n');
            self.char_count += 1;
            self.check_limits();
        }
    }

    #[inline]
    fn push_str(&mut self, s: &str) -> (usize, usize) {
        let byte_offset = self.buf.len();
        let char_offset = self.char_count;
        self.buf.push_str(s);
        let (chars, wide) = if s.is_ascii() {
            (s.len(), 0)
        } else {
            let wide = s.chars().filter(|&c| c >= FIRST_WIDE_CHAR).count();
            (s.chars().count(), wide)
        };
        self.char_count += chars;
        self.paragraph_cost += chars + wide * (WIDE_CHAR_COST - 1);
        self.line_breaks += s.bytes().filter(|&b| b == b'\n').count();
        self.check_limits();
        (char_offset, byte_offset)
    }

    fn check_limits(&mut self) {
        if self.exceeded.is_some() {
            return;
        }
        self.exceeded = if self.char_count > MAX_CHAPTER_CHARS {
            Some("the chapter has too much text")
        } else if self.paragraph_cost > MAX_PARAGRAPH_COST {
            Some("a paragraph has too much text")
        } else if self.line_breaks > MAX_LINE_BREAKS {
            Some("the chapter has too many line breaks")
        } else {
            None
        };
    }

    /// Keep a link target, unless it is too long or they add up to too much.
    fn keep_link(&mut self, link: String) -> Option<Arc<str>> {
        if link.len() > MAX_LINK_LEN {
            return None;
        }
        self.link_bytes += link.len();
        (self.link_bytes <= MAX_LINK_BYTES).then(|| link.into())
    }
}

struct InlineState {
    at_block_start: bool,
    pending_space: bool,
    /// A block inside the line has begun or ended, so what follows starts a new line.
    pending_break: bool,
    white_space: WhiteSpace,
}

impl InlineState {
    fn new(white_space: WhiteSpace) -> Self {
        Self {
            at_block_start: true,
            pending_space: false,
            pending_break: false,
            white_space,
        }
    }

    fn start_line(&mut self) {
        self.pending_break |= !self.at_block_start;
        self.pending_space = false;
        self.at_block_start = true;
    }
}

struct ExtractCtx<'a> {
    arena: &'a DomArena,
    cascade: &'a CascadeIndex<'a>,
    reader_style: &'a ReaderStyle,
    chapter_dir: &'a str,
    builder: &'a mut PlainTextBuilder,
    scratch: &'a mut Vec<usize>,
    tracker: &'a mut Tracker,
    first_heading_title: Option<String>,
    /// For each node, whether there is a block of text somewhere inside it.
    holds_blocks: Vec<bool>,
}

/// Marks every node that has a block of text inside it.
fn nodes_with_blocks(arena: &DomArena) -> Vec<bool> {
    let mut holds = vec![false; arena.nodes.len()];
    for (id, node) in arena.nodes.iter().enumerate() {
        let is_block = arena.element(id).is_some_and(|el| is_text_block(el.tag()));
        if let Some(parent) = node.parent.filter(|_| is_block) {
            // Those above a marked node are marked already.
            let above = arena.ancestors(parent).take_while(|&id| !std::mem::replace(&mut holds[id], true));
            above.for_each(drop);
        }
    }
    holds
}

impl<'a> ExtractCtx<'a> {
    /// Whether an element is taken apart into blocks. Links stay in one piece.
    fn is_container(&self, node_id: NodeId, el: &ElementData) -> bool {
        is_block_tag(el.tag()) || self.holds_blocks[node_id] && !(el.tag() == "a" && el.has_attr("href"))
    }

    /// The text of what is nested too deeply to be read any other way.
    fn push_flat(&mut self, node_id: NodeId, style: &ComputedBlockStyle, inline: &ComputedInlineStyle, out: &mut Vec<Block>) {
        let mut text = String::new();
        self.arena.collect_text(node_id, &mut text);
        if text.trim().is_empty() || self.builder.exceeded.is_some() {
            return;
        }
        self.builder.ensure_block_separator();
        let (char_offset, byte_offset) = (self.builder.char_count, self.builder.buf.len());
        let mut inlines = Vec::new();
        self.push_text_run(&text, inline, None, &mut InlineState::new(WhiteSpace::Normal), &mut inlines);
        out.push(Block {
            id: None,
            kind: BlockKind::Paragraph,
            style: style.clone(),
            inlines,
            children: Vec::new(),
            char_offset,
            byte_offset,
            char_len: self.builder.char_count - char_offset,
        });
    }

    fn start_new_line(&mut self, state: &mut InlineState, out_inlines: &mut Vec<Inline>) {
        if std::mem::take(&mut state.pending_break) {
            let (char_offset, byte_offset) = self.builder.push_str("\n");
            out_inlines.push(Inline::LineBreak { char_offset, byte_offset });
        }
    }

    /// Extract child blocks from a container node, flushing consecutive inline children
    /// as anonymous paragraphs to preserve exact document order.
    fn extract_container_children(
        &mut self,
        parent_id: NodeId,
        parent_block: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        depth: usize,
    ) -> Vec<Block> {
        if depth >= MAX_DOM_DEPTH {
            let mut blocks = Vec::new();
            self.push_flat(parent_id, parent_block, parent_inline, &mut blocks);
            return blocks;
        }
        let arena = self.arena;
        self.extract_children(&arena.nodes[parent_id].children, parent_block, parent_inline, depth)
    }

    fn extract_children(
        &mut self,
        children: &[NodeId],
        parent_block: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        depth: usize,
    ) -> Vec<Block> {
        let mut blocks = Vec::new();
        let mut pending_inlines: Vec<NodeId> = Vec::new();

        for &child_id in children {
            match &self.arena.nodes[child_id].kind {
                NodeKind::Comment | NodeKind::Doctype | NodeKind::Document => continue,
                NodeKind::Text(_) => {
                    pending_inlines.push(child_id);
                }
                NodeKind::Element(el) => {
                    if is_skipped_tag(el.tag()) || el.has_attr("hidden") {
                        continue;
                    }
                    if self.is_container(child_id, el) {
                        self.flush_anonymous_inlines(
                            &mut pending_inlines,
                            parent_block,
                            parent_inline,
                            &mut blocks,
                            depth,
                        );
                        self.extract_block_element(
                            child_id,
                            parent_block,
                            parent_inline,
                            &mut blocks,
                            depth + 1,
                        );
                    } else {
                        pending_inlines.push(child_id);
                    }
                }
            }
        }

        self.flush_anonymous_inlines(
            &mut pending_inlines,
            parent_block,
            parent_inline,
            &mut blocks,
            depth,
        );

        blocks
    }

    fn flush_anonymous_inlines(
        &mut self,
        pending: &mut Vec<NodeId>,
        parent_block: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        out_blocks: &mut Vec<Block>,
        depth: usize,
    ) {
        if pending.is_empty() || depth >= MAX_DOM_DEPTH {
            pending.clear();
            return;
        }
        let nodes = std::mem::take(pending);
        if !self.has_meaningful_inline_content(&nodes, parent_block.white_space, depth) {
            return;
        }
        self.builder.ensure_block_separator();
        let start_char = self.builder.char_count;
        let start_byte = self.builder.buf.len();
        let mut inlines = Vec::new();
        let mut state = InlineState::new(parent_block.white_space);

        for nid in nodes {
            self.collect_inline_node(
                nid,
                parent_block,
                parent_inline,
                None,
                &mut state,
                &mut inlines,
                depth + 1,
            );
        }

        if !inlines.is_empty() {
            let char_len = self.builder.char_count - start_char;
            out_blocks.push(Block {
                id: None,
                kind: BlockKind::Paragraph,
                style: parent_block.clone(),
                inlines,
                children: Vec::new(),
                char_offset: start_char,
                byte_offset: start_byte,
                char_len,
            });
        }
    }

    fn has_meaningful_inline_content(&self, nodes: &[NodeId], ws: WhiteSpace, depth: usize) -> bool {
        if depth >= MAX_DOM_DEPTH {
            return true;
        }
        for &nid in nodes {
            match &self.arena.nodes[nid].kind {
                NodeKind::Text(t) => {
                    if matches!(ws, WhiteSpace::Pre | WhiteSpace::PreWrap) {
                        if !t.is_empty() {
                            return true;
                        }
                    } else if t.chars().any(|c| !is_ascii_ws(c)) {
                        return true;
                    }
                }
                NodeKind::Element(el) => {
                    if is_skipped_tag(el.tag()) || el.has_attr("hidden") {
                        continue;
                    }
                    if matches!(el.tag(), "img" | "br") {
                        return true;
                    }
                    if self.has_meaningful_inline_content(
                        &self.arena.nodes[nid].children,
                        ws,
                        depth + 1,
                    ) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    fn extract_block_element(
        &mut self,
        node_id: NodeId,
        parent_block: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        out_blocks: &mut Vec<Block>,
        depth: usize,
    ) {
        if depth >= MAX_DOM_DEPTH {
            return self.push_flat(node_id, parent_block, parent_inline, out_blocks);
        }
        if self.builder.exceeded.is_some() {
            return;
        }
        let NodeKind::Element(ref el) = self.arena.nodes[node_id].kind else {
            return;
        };
        let tag = el.tag();
        let is_heading_or_fig = matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "figure" | "figcaption");

        let (display, style, inline_style) = self.cascade.compute_style(
            self.arena,
            node_id,
            parent_block,
            parent_inline,
            self.reader_style,
            is_heading_or_fig,
            self.scratch,
        );

        if display == Display::None {
            return;
        }

        let elem_id = el.id.clone();

        match tag {
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                let level = tag.as_bytes()[1] - b'0';
                self.extract_leaf_text_block(
                    node_id,
                    elem_id,
                    BlockKind::Heading { level },
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
                if self.first_heading_title.is_none() && (level == 1 || level == 2) {
                    if let Some(last) = out_blocks.last() {
                        let text: String = last
                            .inlines
                            .iter()
                            .filter_map(|i| match i {
                                Inline::Text { text, .. } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect();
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            self.first_heading_title = Some(trimmed.to_string());
                        }
                    }
                }
            }
            "p" => {
                self.extract_leaf_text_block(
                    node_id,
                    elem_id,
                    BlockKind::Paragraph,
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "pre" => {
                let mut pre_style = style;
                if matches!(pre_style.white_space, WhiteSpace::Normal) {
                    pre_style.white_space = WhiteSpace::Pre;
                }
                self.extract_leaf_text_block(
                    node_id,
                    elem_id,
                    BlockKind::Preformatted,
                    pre_style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "hr" => {
                let char_offset = self.builder.char_count;
                let byte_offset = self.builder.buf.len();
                out_blocks.push(Block {
                    id: elem_id,
                    kind: BlockKind::ThematicBreak,
                    style,
                    inlines: Vec::new(),
                    children: Vec::new(),
                    char_offset,
                    byte_offset,
                    char_len: 0,
                });
            }
            "img" => {
                if let Some(img_block) = self.build_image_block(el, elem_id, style) {
                    self.tracker.visit(node_id, img_block.char_offset..img_block.char_offset, false);
                    out_blocks.push(img_block);
                }
            }
            "svg" => {
                if let Some(img_block) = self.extract_svg_image_block(node_id, elem_id, style) {
                    self.tracker.visit(node_id, img_block.char_offset..img_block.char_offset, false);
                    out_blocks.push(img_block);
                }
            }
            "blockquote" => {
                self.extract_nested_block(
                    node_id,
                    elem_id,
                    BlockKind::Blockquote,
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "ul" | "ol" => {
                let ordered = tag == "ol";
                let start = el
                    .attr("start")
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(1);
                let start_char = self.builder.char_count;
                let start_byte = self.builder.buf.len();
                let mut item_blocks = Vec::new();
                let mut item_num = start;
                // What is in the list but in none of its items. Many books nest lists so.
                let mut others = Vec::new();
                for &child_id in &self.arena.nodes[node_id].children {
                    if let NodeKind::Element(ref child_el) = self.arena.nodes[child_id].kind {
                        if child_el.tag() == "li" {
                            let between = std::mem::take(&mut others);
                            item_blocks.extend(self.extract_children(&between, &style, &inline_style, depth + 1));
                            let marker = if ordered {
                                let m = format!("{item_num}.");
                                item_num = item_num.saturating_add(1);
                                Some(m)
                            } else {
                                Some("\u{2022}".to_string())
                            };
                            let (li_disp, li_style, li_inline) = self.cascade.compute_style(
                                self.arena,
                                child_id,
                                &style,
                                &inline_style,
                                self.reader_style,
                                false,
                                self.scratch,
                            );
                            if li_disp == Display::None || child_el.has_attr("hidden") {
                                continue;
                            }
                            self.extract_nested_block(
                                child_id,
                                child_el.id.clone(),
                                BlockKind::ListItem {
                                    marker: marker.filter(|_| li_style.list_markers),
                                },
                                li_style,
                                &li_inline,
                                &mut item_blocks,
                                depth + 1,
                            );
                            continue;
                        }
                    }
                    others.push(child_id);
                }
                item_blocks.extend(self.extract_children(&others, &style, &inline_style, depth + 1));
                if !item_blocks.is_empty() {
                    let first_char = item_blocks[0].char_offset;
                    let first_byte = item_blocks[0].byte_offset;
                    let char_len = self.builder.char_count - first_char;
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::List { ordered, start },
                        style,
                        inlines: Vec::new(),
                        children: item_blocks,
                        char_offset: first_char,
                        byte_offset: first_byte,
                        char_len,
                    });
                } else if elem_id.is_some() {
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::List { ordered, start },
                        style,
                        inlines: Vec::new(),
                        children: Vec::new(),
                        char_offset: start_char,
                        byte_offset: start_byte,
                        char_len: 0,
                    });
                }
            }
            "li" => {
                self.extract_nested_block(
                    node_id,
                    elem_id,
                    BlockKind::ListItem {
                        marker: style.list_markers.then(|| "\u{2022}".to_string()),
                    },
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "figure" => {
                self.extract_nested_block(
                    node_id,
                    elem_id,
                    BlockKind::Figure,
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "figcaption" => {
                self.extract_leaf_text_block(
                    node_id,
                    elem_id,
                    BlockKind::Figcaption,
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "aside" => {
                let is_footnote = is_footnote_aside(el);
                self.extract_nested_block(
                    node_id,
                    elem_id,
                    BlockKind::Aside { is_footnote },
                    style,
                    &inline_style,
                    out_blocks,
                    depth + 1,
                );
            }
            "table" => {
                self.extract_captions(node_id, &style, &inline_style, out_blocks, depth + 1);
                let start_char = self.builder.char_count;
                let start_byte = self.builder.buf.len();
                let mut rows = Vec::new();
                self.collect_table_rows(node_id, &style, &inline_style, false, &mut rows, depth + 1);
                if !rows.is_empty() {
                    let first_char = rows[0].char_offset;
                    let first_byte = rows[0].byte_offset;
                    let char_len = self.builder.char_count - first_char;
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::Table,
                        style,
                        inlines: Vec::new(),
                        children: rows,
                        char_offset: first_char,
                        byte_offset: first_byte,
                        char_len,
                    });
                } else if elem_id.is_some() {
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::Table,
                        style,
                        inlines: Vec::new(),
                        children: Vec::new(),
                        char_offset: start_char,
                        byte_offset: start_byte,
                        char_len: 0,
                    });
                }
            }
            _ => {
                // Structural wrappers: div, section, article, main, header, footer, nav, etc.
                let mut children =
                    self.extract_container_children(node_id, &style, &inline_style, depth + 1);
                let has_meaningful_box = elem_id.is_some()
                    || style.break_before != BreakBehavior::Auto
                    || style.break_after != BreakBehavior::Auto
                    || style.break_inside_avoid
                    || style.background_color.is_some()
                    || style.margin_top_em != 0.0
                    || style.margin_bottom_em != 0.0
                    || style.margin_left_em != 0.0
                    || style.margin_right_em != 0.0
                    || style.padding_top_em != 0.0
                    || style.padding_bottom_em != 0.0
                    || style.padding_left_em != 0.0
                    || style.padding_right_em != 0.0;

                if !has_meaningful_box {
                    out_blocks.append(&mut children);
                } else if !children.is_empty() {
                    let first_char = children[0].char_offset;
                    let first_byte = children[0].byte_offset;
                    let char_len = self.builder.char_count - first_char;
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::Container,
                        style,
                        inlines: Vec::new(),
                        children,
                        char_offset: first_char,
                        byte_offset: first_byte,
                        char_len,
                    });
                } else if elem_id.is_some() || style.break_before == BreakBehavior::Always {
                    let char_offset = self.builder.char_count;
                    let byte_offset = self.builder.buf.len();
                    out_blocks.push(Block {
                        id: elem_id,
                        kind: BlockKind::Container,
                        style,
                        inlines: Vec::new(),
                        children: Vec::new(),
                        char_offset,
                        byte_offset,
                        char_len: 0,
                    });
                }
            }
        }
    }

    /// Set the titles of a table above it, and keep them on the same page.
    fn extract_captions(
        &mut self,
        table: NodeId,
        table_style: &ComputedBlockStyle,
        table_inline: &ComputedInlineStyle,
        out_blocks: &mut Vec<Block>,
        depth: usize,
    ) {
        for &child_id in &self.arena.nodes[table].children {
            let Some(el) = self.arena.element(child_id) else { continue };
            if el.tag() != "caption" || el.has_attr("hidden") {
                continue;
            }
            let (display, mut style, inline) = self.cascade.compute_style(
                self.arena,
                child_id,
                table_style,
                table_inline,
                self.reader_style,
                true,
                self.scratch,
            );
            if display == Display::None {
                continue;
            }
            style.break_after = BreakBehavior::Avoid;
            self.extract_nested_block(
                child_id,
                el.id.clone(),
                BlockKind::Container,
                style,
                &inline,
                out_blocks,
                depth,
            );
        }
    }

    fn collect_table_rows(
        &mut self,
        node_id: NodeId,
        table_style: &ComputedBlockStyle,
        table_inline: &ComputedInlineStyle,
        in_thead: bool,
        out_rows: &mut Vec<Block>,
        depth: usize,
    ) {
        if depth >= MAX_DOM_DEPTH {
            return;
        }
        for &child_id in &self.arena.nodes[node_id].children {
            if self.builder.exceeded.is_some() {
                return;
            }
            let NodeKind::Element(ref el) = self.arena.nodes[child_id].kind else {
                continue;
            };
            if el.has_attr("hidden") {
                continue;
            }
            match el.tag() {
                "thead" | "tbody" | "tfoot" => {
                    let (sec_disp, sec_style, sec_inline) = self.cascade.compute_style(
                        self.arena,
                        child_id,
                        table_style,
                        table_inline,
                        self.reader_style,
                        false,
                        self.scratch,
                    );
                    if sec_disp == Display::None {
                        continue;
                    }
                    let is_thead = el.tag() == "thead";
                    self.collect_table_rows(
                        child_id,
                        &sec_style,
                        &sec_inline,
                        is_thead,
                        out_rows,
                        depth + 1,
                    );
                }
                "tr" => {
                    let (tr_disp, tr_style, tr_inline) = self.cascade.compute_style(
                        self.arena,
                        child_id,
                        table_style,
                        table_inline,
                        self.reader_style,
                        false,
                        self.scratch,
                    );
                    if tr_disp == Display::None {
                        continue;
                    }
                    let mut cells = Vec::new();
                    let mut all_headers = true;
                    for &cell_id in &self.arena.nodes[child_id].children {
                        if let NodeKind::Element(ref cell_el) = self.arena.nodes[cell_id].kind {
                            if matches!(cell_el.tag(), "td" | "th") && !cell_el.has_attr("hidden") {
                                let is_header = in_thead || cell_el.tag() == "th";
                                if !is_header {
                                    all_headers = false;
                                }
                                let colspan = cell_el
                                    .attr("colspan")
                                    .and_then(|s| s.trim().parse::<u16>().ok())
                                    .unwrap_or(1)
                                    .max(1);
                                let rowspan = cell_el
                                    .attr("rowspan")
                                    .and_then(|s| s.trim().parse::<u16>().ok())
                                    .unwrap_or(1)
                                    .max(1);
                                let (c_disp, c_style, c_inline) = self.cascade.compute_style(
                                    self.arena,
                                    cell_id,
                                    &tr_style,
                                    &tr_inline,
                                    self.reader_style,
                                    false,
                                    self.scratch,
                                );
                                if c_disp == Display::None {
                                    continue;
                                }
                                self.extract_nested_block(
                                    cell_id,
                                    cell_el.id.clone(),
                                    BlockKind::TableCell {
                                        is_header,
                                        colspan,
                                        rowspan,
                                    },
                                    c_style,
                                    &c_inline,
                                    &mut cells,
                                    depth + 1,
                                );
                            }
                        }
                    }
                    if !cells.is_empty() {
                        let first_char = cells[0].char_offset;
                        let first_byte = cells[0].byte_offset;
                        let char_len = self.builder.char_count - first_char;
                        out_rows.push(Block {
                            id: el.id.clone(),
                            kind: BlockKind::TableRow {
                                is_header: in_thead || all_headers,
                            },
                            style: tr_style,
                            inlines: Vec::new(),
                            children: cells,
                            char_offset: first_char,
                            byte_offset: first_byte,
                            char_len,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_nested_block(
        &mut self,
        node_id: NodeId,
        elem_id: Option<String>,
        kind: BlockKind,
        style: ComputedBlockStyle,
        inline_style: &ComputedInlineStyle,
        out_blocks: &mut Vec<Block>,
        depth: usize,
    ) {
        if depth >= MAX_DOM_DEPTH {
            return self.push_flat(node_id, &style, inline_style, out_blocks);
        }
        let has_block_child = self.arena.nodes[node_id].children.iter().any(|&c| {
            matches!(
                self.arena.nodes[c].kind,
                NodeKind::Element(ref e) if self.is_container(c, e)
            )
        });

        if has_block_child {
            let start_char = self.builder.char_count;
            let start_byte = self.builder.buf.len();
            let children = self.extract_container_children(node_id, &style, inline_style, depth + 1);
            if !children.is_empty() {
                let first_char = children[0].char_offset;
                let first_byte = children[0].byte_offset;
                let char_len = self.builder.char_count - first_char;
                out_blocks.push(Block {
                    id: elem_id,
                    kind,
                    style,
                    inlines: Vec::new(),
                    children,
                    char_offset: first_char,
                    byte_offset: first_byte,
                    char_len,
                });
            } else if elem_id.is_some() || style.break_before == BreakBehavior::Always {
                out_blocks.push(Block {
                    id: elem_id,
                    kind,
                    style,
                    inlines: Vec::new(),
                    children: Vec::new(),
                    char_offset: start_char,
                    byte_offset: start_byte,
                    char_len: 0,
                });
            }
        } else {
            self.extract_leaf_text_block(
                node_id,
                elem_id,
                kind,
                style,
                inline_style,
                out_blocks,
                depth + 1,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn extract_leaf_text_block(
        &mut self,
        node_id: NodeId,
        elem_id: Option<String>,
        kind: BlockKind,
        style: ComputedBlockStyle,
        inline_style: &ComputedInlineStyle,
        out_blocks: &mut Vec<Block>,
        depth: usize,
    ) {
        if depth >= MAX_DOM_DEPTH {
            return self.push_flat(node_id, &style, inline_style, out_blocks);
        }
        self.builder.ensure_block_separator();
        let start_char = self.builder.char_count;
        let start_byte = self.builder.buf.len();
        let mut inlines = Vec::new();
        let mut state = InlineState::new(style.white_space);

        for &child_id in &self.arena.nodes[node_id].children {
            self.collect_inline_node(
                child_id,
                &style,
                inline_style,
                None,
                &mut state,
                &mut inlines,
                depth + 1,
            );
        }

        let char_len = self.builder.char_count - start_char;
        if !inlines.is_empty() || elem_id.is_some() || style.break_before == BreakBehavior::Always {
            out_blocks.push(Block {
                id: elem_id,
                kind,
                style,
                inlines,
                children: Vec::new(),
                char_offset: start_char,
                byte_offset: start_byte,
                char_len,
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_inline_node(
        &mut self,
        node_id: NodeId,
        block_style: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        current_link: Option<&Arc<str>>,
        state: &mut InlineState,
        out_inlines: &mut Vec<Inline>,
        depth: usize,
    ) {
        if self.builder.exceeded.is_some() {
            return;
        }
        if depth >= MAX_DOM_DEPTH {
            let mut text = String::new();
            self.arena.collect_text(node_id, &mut text);
            return self.push_text_run(&text, parent_inline, current_link, state, out_inlines);
        }
        match &self.arena.nodes[node_id].kind {
            NodeKind::Text(raw) => {
                let (start, start_byte) = (self.builder.char_count, self.builder.buf.len());
                self.push_text_run(raw, parent_inline, current_link, state, out_inlines);
                let end = self.builder.char_count;
                // The space before a word can come from an earlier element, and be on an
                // earlier page.
                if end > start {
                    let has_space = self.builder.buf[start_byte..].starts_with([' ', '\n']);
                    self.tracker.visit(node_id, start..end, has_space);
                }
            }
            NodeKind::Element(el) => {
                if is_skipped_tag(el.tag()) || el.has_attr("hidden") {
                    return;
                }
                let (disp, child_block, child_inline) = self.cascade.compute_style(
                    self.arena,
                    node_id,
                    block_style,
                    parent_inline,
                    self.reader_style,
                    false,
                    self.scratch,
                );
                if disp == Display::None {
                    return;
                }

                match el.tag() {
                    "br" => {
                        self.start_new_line(state, out_inlines);
                        state.pending_space = false;
                        state.at_block_start = true;
                        let (char_offset, byte_offset) = self.builder.push_str("\n");
                        // A place named just before a break is on the next line.
                        self.tracker.visit(node_id, char_offset..char_offset + 1, true);
                        out_inlines.push(Inline::LineBreak {
                            char_offset,
                            byte_offset,
                        });
                    }
                    "img" => {
                        if let Some(src) = el.attr("src") {
                            self.start_new_line(state, out_inlines);
                            let resolved = resolve_relative_path(self.chapter_dir, src)
                                .unwrap_or_else(|_| src.to_string());
                            let alt = el.attr("alt").unwrap_or("").to_string();
                            let width = el.attr("width").and_then(pixels);
                            let height = el.attr("height").and_then(pixels);
                            let char_offset = self.builder.char_count;
                            let byte_offset = self.builder.buf.len();
                            self.tracker.visit(node_id, char_offset..char_offset, false);
                            out_inlines.push(Inline::Image {
                                src: resolved,
                                alt,
                                width,
                                height,
                                char_offset,
                                byte_offset,
                            });
                            state.at_block_start = false;
                        }
                    }
                    "svg" => {
                        if let Some(img_el) = find_svg_image(self.arena, node_id) {
                            if let Some(raw_src) = img_el
                                .attr("href")
                                .or_else(|| img_el.attr("xlink:href"))
                            {
                                self.start_new_line(state, out_inlines);
                                let resolved = resolve_relative_path(self.chapter_dir, raw_src)
                                    .unwrap_or_else(|_| raw_src.to_string());
                                let width = img_el.attr("width").and_then(pixels);
                                let height =
                                    img_el.attr("height").and_then(pixels);
                                let char_offset = self.builder.char_count;
                                let byte_offset = self.builder.buf.len();
                                self.tracker.visit(node_id, char_offset..char_offset, false);
                                out_inlines.push(Inline::Image {
                                    src: resolved,
                                    alt: String::new(),
                                    width,
                                    height,
                                    char_offset,
                                    byte_offset,
                                });
                                state.at_block_start = false;
                            }
                        }
                    }
                    _ => {
                        let resolved_link = if el.tag() == "a" {
                            el.attr("href")
                                .map(|h| resolve_link_href(self.chapter_dir, h))
                                .and_then(|link| self.builder.keep_link(link))
                        } else {
                            None
                        };
                        let link_ref = resolved_link.as_ref().or(current_link);
                        let starts_line = disp.starts_line() || disp == Display::Floating && is_block_tag(el.tag());
                        if starts_line {
                            state.start_line();
                        }
                        let prev_ws = state.white_space;
                        state.white_space = child_block.white_space;
                        for &c in &self.arena.nodes[node_id].children {
                            self.collect_inline_node(
                                c,
                                &child_block,
                                &child_inline,
                                link_ref,
                                state,
                                out_inlines,
                                depth + 1,
                            );
                        }
                        state.white_space = prev_ws;
                        if starts_line {
                            state.start_line();
                        }
                    }
                }
            }
            NodeKind::Comment | NodeKind::Doctype | NodeKind::Document => {}
        }
    }

    fn push_text_run(
        &mut self,
        raw: &str,
        style: &ComputedInlineStyle,
        link: Option<&Arc<str>>,
        state: &mut InlineState,
        out_inlines: &mut Vec<Inline>,
    ) {
        let normalized = match state.white_space {
            WhiteSpace::Pre | WhiteSpace::PreWrap => {
                if raw.is_empty() {
                    return;
                }
                state.at_block_start = false;
                state.pending_space = false;
                if raw.contains('\r') {
                    raw.replace("\r\n", "\n").replace('\r', "\n")
                } else {
                    raw.to_string()
                }
            }
            WhiteSpace::Normal | WhiteSpace::NoWrap => {
                let mut chunk = String::with_capacity(raw.len());
                for ch in raw.chars() {
                    if is_ascii_ws(ch) {
                        if !state.at_block_start {
                            state.pending_space = true;
                        }
                    } else {
                        if state.pending_space {
                            chunk.push(' ');
                            state.pending_space = false;
                        }
                        chunk.push(ch);
                        state.at_block_start = false;
                    }
                }
                chunk
            }
        };

        if normalized.is_empty() {
            return;
        }

        self.start_new_line(state, out_inlines);
        let (char_offset, byte_offset) = self.builder.push_str(&normalized);
        // Letters are joined and spaced within one piece, so a `<span>` that changes nothing
        // must not divide a word.
        if let Some(Inline::Text { text, style: last_style, link: last_link, byte_offset: from, .. }) =
            out_inlines.last_mut()
        {
            let is_same_link = match (last_link, link) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            if is_same_link && last_style == style && *from + text.len() == byte_offset {
                text.push_str(&normalized);
                return;
            }
        }
        out_inlines.push(Inline::Text {
            text: normalized,
            style: style.clone(),
            link: link.cloned(),
            char_offset,
            byte_offset,
        });
    }

    fn build_image_block(
        &self,
        el: &ElementData,
        elem_id: Option<String>,
        style: ComputedBlockStyle,
    ) -> Option<Block> {
        let raw_src = el.attr("src")?;
        let src = resolve_relative_path(self.chapter_dir, raw_src)
            .unwrap_or_else(|_| raw_src.to_string());
        let alt = el.attr("alt").unwrap_or("").to_string();
        let width = el.attr("width").and_then(pixels);
        let height = el.attr("height").and_then(pixels);
        let char_offset = self.builder.char_count;
        let byte_offset = self.builder.buf.len();
        Some(Block {
            id: elem_id,
            kind: BlockKind::Image {
                src,
                alt,
                width,
                height,
            },
            style,
            inlines: Vec::new(),
            children: Vec::new(),
            char_offset,
            byte_offset,
            char_len: 0,
        })
    }

    fn extract_svg_image_block(
        &self,
        svg_id: NodeId,
        elem_id: Option<String>,
        style: ComputedBlockStyle,
    ) -> Option<Block> {
        // Look for descendant <image href="..." / xlink:href="..."> (standard EPUB cover wrapper).
        let img_el = find_svg_image(self.arena, svg_id)?;
        let raw_src = img_el
            .attr("href")
            .or_else(|| img_el.attr("xlink:href"))?;
        let src = resolve_relative_path(self.chapter_dir, raw_src)
            .unwrap_or_else(|_| raw_src.to_string());
        let width = img_el.attr("width").and_then(pixels);
        let height = img_el.attr("height").and_then(pixels);
        let char_offset = self.builder.char_count;
        let byte_offset = self.builder.buf.len();
        Some(Block {
            id: elem_id,
            kind: BlockKind::Image {
                src,
                alt: String::new(),
                width,
                height,
            },
            style,
            inlines: Vec::new(),
            children: Vec::new(),
            char_offset,
            byte_offset,
            char_len: 0,
        })
    }
}

fn find_svg_image(arena: &DomArena, root: NodeId) -> Option<&ElementData> {
    let mut stack = vec![root];
    while let Some(node_id) = stack.pop() {
        if let NodeKind::Element(ref el) = arena.nodes[node_id].kind {
            if el.tag() == "image" {
                return Some(el);
            }
        }
        for &c in arena.nodes[node_id].children.iter().rev() {
            stack.push(c);
        }
    }
    None
}

/// A length such as `600` or `600px`. Others depend on the page, and are left to the size of
/// the picture itself.
fn pixels(value: &str) -> Option<u32> {
    let value = value.trim();
    value.strip_suffix("px").unwrap_or(value).trim_end().parse().ok().filter(|&n| n > 0)
}

fn resolve_link_href(chapter_dir: &str, raw_href: &str) -> String {
    let trimmed = raw_href.trim();
    if trimmed.starts_with('#') || url_scheme(trimmed).is_some() {
        return trimmed.to_string();
    }
    let (path_part, frag) = split_href(trimmed);
    match resolve_relative_path(chapter_dir, path_part) {
        Ok(norm) => match frag {
            Some(f) => format!("{norm}#{f}"),
            None => norm,
        },
        Err(_) => trimmed.to_string(),
    }
}

fn is_footnote_aside(el: &ElementData) -> bool {
    if let Some(epub_type) = el.attr("epub:type").or_else(|| el.attr("type")) {
        for tok in epub_type.split_whitespace() {
            let lower = tok.to_ascii_lowercase();
            if matches!(lower.as_str(), "footnote" | "endnote" | "note" | "rearnote") {
                return true;
            }
        }
    }
    if let Some(role) = el.attr("role") {
        for tok in role.split_whitespace() {
            if tok.eq_ignore_ascii_case("doc-footnote") || tok.eq_ignore_ascii_case("doc-endnote") {
                return true;
            }
        }
    }
    false
}

#[inline]
fn is_ascii_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C')
}

fn collapse_ascii_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending = false;
    for ch in s.chars() {
        if is_ascii_ws(ch) {
            if !out.is_empty() {
                pending = true;
            }
        } else {
            if pending {
                out.push(' ');
                pending = false;
            }
            out.push(ch);
        }
    }
    out
}

pub(crate) fn is_skipped_tag(tag: &str) -> bool {
    matches!(
        tag,
        "head"
            | "title"
            | "meta"
            | "link"
            | "script"
            | "style"
            | "noscript"
            | "form"
            | "input"
            | "button"
            | "select"
            | "textarea"
            | "iframe"
            | "object"
            | "embed"
            | "applet"
            | "canvas"
            | "audio"
            | "video"
            | "template"
    )
}

/// Whether a tag starts a new paragraph. Pictures are part of the text around them.
pub(crate) fn is_text_block(tag: &str) -> bool {
    is_block_tag(tag) && !matches!(tag, "img" | "svg")
}

pub(crate) fn is_block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "h1" | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "p"
            | "div"
            | "section"
            | "article"
            | "main"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "blockquote"
            | "ul"
            | "ol"
            | "li"
            | "dl"
            | "dt"
            | "dd"
            | "pre"
            | "hr"
            | "figure"
            | "figcaption"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "tr"
            | "td"
            | "th"
            | "img"
            | "svg"
            | "address"
            | "center"
            | "fieldset"
            | "legend"
            | "caption"
            | "details"
            | "summary"
    )
}
