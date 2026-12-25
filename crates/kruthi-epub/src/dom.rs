//! Lean arena-backed `html5ever` `TreeSink` (no `markup5ever_rcdom`).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::interface::ElemName;
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, Attribute, LocalName, Namespace, ParseOpts, QualName};

use crate::error::EpubError;
use crate::limits::{check_attributes, MAX_DOM_BYTES, MAX_DOM_WORK};
use crate::text::expand_self_closing_tags;

/// Bytes given to the parser at a time. The limits are checked in between, and a few
/// tags can create thousands of elements, so this is small.
const FEED_BYTES: usize = 128;

/// Approximate memory for one class name.
const CLASS_BYTES: usize = 40;

/// Work to compare two elements or attributes, relative to looking at a tag name.
const COMPARE_WORK: usize = 16;

/// Index into [`DomArena::nodes`].
pub type NodeId = usize;

/// Flat, cache-friendly HTML5 DOM arena.
#[derive(Debug)]
pub struct DomArena {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
    /// For each node, the element before it with the same parent.
    previous_elements: Vec<Option<NodeId>>,
}

impl DomArena {
    /// Get a node by ID.
    #[inline]
    pub fn node(&self, id: NodeId) -> &DomNode {
        &self.nodes[id]
    }

    /// The element before `id` with the same parent.
    pub fn previous_element(&self, id: NodeId) -> Option<NodeId> {
        self.previous_elements[id]
    }

    /// `root` and everything under it, in document order.
    pub fn descendants(&self, root: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = vec![root];
        std::iter::from_fn(move || {
            let id = stack.pop()?;
            stack.extend(self.nodes[id].children.iter().rev());
            Some(id)
        })
    }

    /// `node`, its parent, and so on up to the document.
    pub fn ancestors(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(Some(node), |&id| self.nodes[id].parent)
    }

    /// The element at `node`, if it is one.
    pub fn element(&self, node: NodeId) -> Option<&ElementData> {
        match &self.nodes[node].kind {
            NodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    /// Size of all text, in bytes.
    pub fn text_len(&self) -> usize {
        let text = self.nodes.iter().map(|node| match &node.kind {
            NodeKind::Text(text) => text.len(),
            _ => 0,
        });
        text.sum()
    }

    /// Collect all descendant text under `node_id` into `out` iteratively.
    pub fn collect_text(&self, node_id: NodeId, out: &mut String) {
        let mut stack = vec![node_id];
        while let Some(id) = stack.pop() {
            match &self.nodes[id].kind {
                NodeKind::Text(t) => out.push_str(t),
                NodeKind::Document | NodeKind::Element(_) => {
                    for &child in self.nodes[id].children.iter().rev() {
                        stack.push(child);
                    }
                }
                NodeKind::Comment | NodeKind::Doctype => {}
            }
        }
    }
}

/// A single node in [`DomArena`].
#[derive(Debug)]
pub struct DomNode {
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub kind: NodeKind,
}

/// Payload of a [`DomNode`].
#[derive(Debug)]
pub enum NodeKind {
    Document,
    Element(ElementData),
    Text(String),
    Comment,
    Doctype,
}

/// Element tag, ID, classes, and raw attributes.
#[derive(Debug)]
pub struct ElementData {
    pub qual_name: QualName,
    pub id: Option<String>,
    pub classes: Vec<String>,
    /// Small flat list of `(local_name, value)`; typical HTML elements have 0-3 attrs.
    pub attrs: Vec<(String, String)>,
    pub template_contents: Option<NodeId>,
}

impl ElementData {
    /// Lowercased HTML tag name.
    #[inline]
    pub fn tag(&self) -> &str {
        &self.qual_name.local
    }

    /// Case-insensitive attribute lookup by local name.
    #[inline]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Returns true if an attribute with the given local name exists.
    #[inline]
    pub fn has_attr(&self, name: &str) -> bool {
        self.attrs.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    /// Returns true if the element has the given CSS class (exact match).
    #[inline]
    pub fn has_class(&self, class: &str) -> bool {
        self.classes.iter().any(|c| c == class)
    }
}

/// Owned `ElemName` wrapper around `QualName` so `RefCell` borrows are released
/// immediately inside `TreeSink::elem_name`, preventing runtime `BorrowMutError` panics.
#[derive(Debug)]
pub struct ArenaElemName(pub QualName);

impl ElemName for ArenaElemName {
    #[inline]
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    #[inline]
    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

/// The different names in a `class` attribute.
fn split_classes(value: &str) -> Vec<String> {
    let mut classes: Vec<&str> = value.split_ascii_whitespace().collect();
    if classes.len() > 1 {
        classes.sort_unstable();
        classes.dedup();
    }
    classes.into_iter().map(str::to_owned).collect()
}

/// Whether the parser reopens this element when it is not closed properly.
fn is_formatting_tag(tag: &str) -> bool {
    matches!(
        tag,
        "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike"
            | "strong" | "tt" | "u"
    )
}

/// Custom `html5ever` `TreeSink` writing directly into a flat `Vec<DomNode>`.
pub struct ArenaSink {
    nodes: RefCell<Vec<DomNode>>,
    /// How deep each node was when it was added.
    depths: RefCell<Vec<u32>>,
    quirks_mode: Cell<QuirksMode>,
    usage: Rc<Usage>,
}

/// What parsing has used so far, shared with the loop that feeds the parser because
/// the parser itself offers no way to stop.
#[derive(Debug, Default)]
struct Usage {
    bytes: Cell<usize>,
    work: Cell<usize>,
}

impl Usage {
    fn add_bytes(&self, bytes: usize) {
        self.bytes.set(self.bytes.get().saturating_add(bytes));
    }

    fn add_work(&self, steps: usize) {
        self.work.set(self.work.get().saturating_add(steps));
    }

    /// Count the copies made of one attribute.
    fn add_attribute(&self, attr: &Attribute) {
        let name = &attr.name.local;
        let classes = if (**name).eq_ignore_ascii_case("class") {
            attr.value.split_ascii_whitespace().count()
        } else {
            0
        };
        let text = name.len() + 2 * attr.value.len();
        self.add_bytes(size_of::<(String, String)>() + text + classes * CLASS_BYTES);
    }

    fn is_exceeded(&self) -> bool {
        self.bytes.get() > MAX_DOM_BYTES || self.work.get() > MAX_DOM_WORK
    }
}

impl ArenaSink {
    pub fn with_capacity(cap: usize) -> Self {
        let mut nodes = Vec::with_capacity(cap.max(16));
        nodes.push(DomNode {
            parent: None,
            children: Vec::new(),
            kind: NodeKind::Document,
        });
        Self {
            nodes: RefCell::new(nodes),
            depths: RefCell::new(vec![0]),
            usage: Rc::default(),
            quirks_mode: Cell::new(QuirksMode::NoQuirks),
        }
    }

    fn alloc(&self, kind: NodeKind) -> NodeId {
        self.usage.add_bytes(size_of::<DomNode>());
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
        self.depths.borrow_mut().push(0);
        nodes.push(DomNode {
            parent: None,
            children: Vec::new(),
            kind,
        });
        id
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = DomArena;
    type ElemName<'a>
        = ArenaElemName
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        let nodes = self.nodes.into_inner();
        let mut previous_elements = vec![None; nodes.len()];
        for node in &nodes {
            let mut previous = None;
            for &child in &node.children {
                previous_elements[child] = previous;
                if matches!(nodes[child].kind, NodeKind::Element(_)) {
                    previous = Some(child);
                }
            }
        }
        DomArena { nodes, document: 0, previous_elements }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        // The parser asks for names while it walks its stack of open elements.
        self.usage.add_work(1);
        let nodes = self.nodes.borrow();
        match &nodes[*target].kind {
            NodeKind::Element(el) => ArenaElemName(el.qual_name.clone()),
            _ => ArenaElemName(QualName::new(
                None,
                Namespace::from(""),
                LocalName::from(""),
            )),
        }
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let is_template = &*name.local == "template";
        let template_contents = if is_template {
            Some(self.alloc(NodeKind::Document))
        } else {
            None
        };

        let mut id_attr: Option<String> = None;
        let mut classes: Vec<String> = Vec::new();
        let mut attr_vec = Vec::new();

        // The parser can repeat an element many times over, so past the limit only its
        // name is kept.
        for attr in &attrs {
            self.usage.add_attribute(attr);
        }
        let attrs = if self.usage.is_exceeded() {
            Vec::new()
        } else {
            attrs
        };
        for attr in attrs {
            let local = attr.name.local.to_string();
            let val = attr.value.to_string();
            if local.eq_ignore_ascii_case("id") && !val.is_empty() {
                id_attr = Some(val.clone());
            } else if local.eq_ignore_ascii_case("class") {
                classes = split_classes(&val);
            }
            attr_vec.push((local, val));
        }

        self.alloc(NodeKind::Element(ElementData {
            qual_name: name,
            id: id_attr,
            classes,
            attrs: attr_vec,
            template_contents,
        }))
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.alloc(NodeKind::Comment)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendText(text) => {
                let mut nodes = self.nodes.borrow_mut();
                if let Some(&last_id) = nodes[*parent].children.last() {
                    if let NodeKind::Text(ref mut existing) = nodes[last_id].kind {
                        existing.push_str(&text);
                        return;
                    }
                }
                drop(nodes);
                let new_id = self.alloc(NodeKind::Text(text.to_string()));
                let mut nodes = self.nodes.borrow_mut();
                nodes[new_id].parent = Some(*parent);
                nodes[*parent].children.push(new_id);
            }
            NodeOrText::AppendNode(id) => {
                self.remove_from_parent(&id);
                let mut nodes = self.nodes.borrow_mut();
                let depth = self.depths.borrow()[*parent].saturating_add(1);
                self.depths.borrow_mut()[id] = depth;
                if let NodeKind::Element(el) = &nodes[id].kind {
                    // The parser compares it, attributes included, with the other open
                    // formatting elements.
                    if is_formatting_tag(el.tag()) {
                        let steps = COMPARE_WORK * (1 + el.attrs.len());
                        self.usage.add_work((depth as usize).saturating_mul(steps));
                    }
                }
                nodes[id].parent = Some(*parent);
                nodes[*parent].children.push(id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.nodes.borrow()[*element].parent.is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        let nodes = self.nodes.borrow();
        if let NodeKind::Element(ref el) = nodes[*target].kind {
            el.template_contents.unwrap_or(0)
        } else {
            0
        }
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        *x == *y
    }

    fn set_quirks_mode(&self, mode: QuirksMode) {
        self.quirks_mode.set(mode);
    }

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        if let NodeOrText::AppendNode(id) = new_node {
            self.remove_from_parent(&id);
        }

        let mut nodes = self.nodes.borrow_mut();
        let Some(parent) = nodes[*sibling].parent else {
            return;
        };
        // Searched from the end, where the parser is working.
        let pos = nodes[parent]
            .children
            .iter()
            .rposition(|&c| c == *sibling);

        match new_node {
            NodeOrText::AppendText(text) => {
                if let Some(p) = pos {
                    if p > 0 {
                        let prev = nodes[parent].children[p - 1];
                        if let NodeKind::Text(ref mut existing) = nodes[prev].kind {
                            existing.push_str(&text);
                            return;
                        }
                    }
                }
                drop(nodes);
                let new_id = self.alloc(NodeKind::Text(text.to_string()));
                let mut nodes = self.nodes.borrow_mut();
                nodes[new_id].parent = Some(parent);
                let end = nodes[parent].children.len();
                nodes[parent].children.insert(pos.unwrap_or(end), new_id);
            }
            NodeOrText::AppendNode(id) => {
                nodes[id].parent = Some(parent);
                if let Some(p) = pos {
                    nodes[parent].children.insert(p, id);
                } else {
                    nodes[parent].children.push(id);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut nodes = self.nodes.borrow_mut();
        if let NodeKind::Element(ref mut el) = nodes[*target].kind {
            for attr in attrs {
                self.usage.add_work(el.attrs.len());
                self.usage.add_attribute(&attr);
                if self.usage.is_exceeded() {
                    return;
                }
                let local = attr.name.local.to_string();
                if !el.attrs.iter().any(|(k, _)| k == &local) {
                    let val = attr.value.to_string();
                    if local.eq_ignore_ascii_case("id") && el.id.is_none() && !val.is_empty() {
                        el.id = Some(val.clone());
                    } else if local.eq_ignore_ascii_case("class") && el.classes.is_empty() {
                        el.classes = split_classes(&val);
                    }
                    el.attrs.push((local, val));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(parent) = nodes[*target].parent.take() {
            let children = &mut nodes[parent].children;
            if let Some(at) = children.iter().rposition(|&c| c == *target) {
                children.remove(at);
            }
        }
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        let mut nodes = self.nodes.borrow_mut();
        let moved = std::mem::take(&mut nodes[*node].children);
        for &c in &moved {
            nodes[c].parent = Some(*new_parent);
        }
        nodes[*new_parent].children.extend(moved);
    }
}

/// Parse an HTML5 / XHTML document string into a flat [`DomArena`].
///
/// Self-closed elements such as `<title/>` are read as empty, as XHTML requires.
///
/// Fails if the tree would need unreasonable memory or time.
pub fn parse_html(html: &str) -> Result<DomArena, EpubError> {
    let html = html.strip_prefix('\u{FEFF}').unwrap_or(html);
    check_attributes(html)?;
    let html = expand_self_closing_tags(html);
    let cap = (html.len() / 64).saturating_add(16);
    let sink = ArenaSink::with_capacity(cap);
    let usage = Rc::clone(&sink.usage);
    let mut parser = parse_document(sink, ParseOpts::default());
    let mut rest = &*html;
    while !rest.is_empty() {
        let mut end = rest.len().min(FEED_BYTES);
        while !rest.is_char_boundary(end) {
            end += 1;
        }
        let (piece, after) = rest.split_at(end);
        parser.process(StrTendril::from_slice(piece));
        rest = after;
        if usage.is_exceeded() {
            return Err(EpubError::LimitExceeded("the chapter has too many elements"));
        }
    }
    Ok(parser.finish())
}
