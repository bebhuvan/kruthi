//! Lean arena-backed `html5ever` `TreeSink` (no `markup5ever_rcdom`).

use std::borrow::Cow;
use std::cell::{Cell, RefCell};

use html5ever::interface::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::interface::ElemName;
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::{parse_document, Attribute, LocalName, Namespace, ParseOpts, QualName};

use crate::text::expand_self_closing_tags;

/// Index into [`DomArena::nodes`].
pub type NodeId = usize;

/// Flat, cache-friendly HTML5 DOM arena.
#[derive(Debug)]
pub struct DomArena {
    pub nodes: Vec<DomNode>,
    pub document: NodeId,
}

impl DomArena {
    /// Get a node by ID.
    #[inline]
    pub fn node(&self, id: NodeId) -> &DomNode {
        &self.nodes[id]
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

/// Custom `html5ever` `TreeSink` writing directly into a flat `Vec<DomNode>`.
pub struct ArenaSink {
    nodes: RefCell<Vec<DomNode>>,
    quirks_mode: Cell<QuirksMode>,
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
            quirks_mode: Cell::new(QuirksMode::NoQuirks),
        }
    }

    fn alloc(&self, kind: NodeKind) -> NodeId {
        let mut nodes = self.nodes.borrow_mut();
        let id = nodes.len();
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
        DomArena {
            nodes: self.nodes.into_inner(),
            document: 0,
        }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        0
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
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
        let mut attr_vec = Vec::with_capacity(attrs.len());

        for attr in attrs {
            let local = attr.name.local.to_string();
            let val = attr.value.to_string();
            if local.eq_ignore_ascii_case("id") && !val.is_empty() {
                id_attr = Some(val.clone());
            } else if local.eq_ignore_ascii_case("class") {
                classes.extend(val.split_ascii_whitespace().map(str::to_owned));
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
                let new_id = nodes.len();
                nodes.push(DomNode {
                    parent: Some(*parent),
                    children: Vec::new(),
                    kind: NodeKind::Text(text.to_string()),
                });
                nodes[*parent].children.push(new_id);
            }
            NodeOrText::AppendNode(id) => {
                self.remove_from_parent(&id);
                let mut nodes = self.nodes.borrow_mut();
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
        let pos = nodes[parent]
            .children
            .iter()
            .position(|&c| c == *sibling);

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
                    let new_id = nodes.len();
                    nodes.push(DomNode {
                        parent: Some(parent),
                        children: Vec::new(),
                        kind: NodeKind::Text(text.to_string()),
                    });
                    nodes[parent].children.insert(p, new_id);
                } else {
                    let new_id = nodes.len();
                    nodes.push(DomNode {
                        parent: Some(parent),
                        children: Vec::new(),
                        kind: NodeKind::Text(text.to_string()),
                    });
                    nodes[parent].children.push(new_id);
                }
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
                let local = attr.name.local.to_string();
                if !el.attrs.iter().any(|(k, _)| k == &local) {
                    let val = attr.value.to_string();
                    if local.eq_ignore_ascii_case("id") && el.id.is_none() && !val.is_empty() {
                        el.id = Some(val.clone());
                    } else if local.eq_ignore_ascii_case("class") && el.classes.is_empty() {
                        el.classes
                            .extend(val.split_ascii_whitespace().map(str::to_owned));
                    }
                    el.attrs.push((local, val));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        let mut nodes = self.nodes.borrow_mut();
        if let Some(parent) = nodes[*target].parent.take() {
            nodes[parent].children.retain(|&c| c != *target);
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
pub fn parse_html(html: &str) -> DomArena {
    let html = html.strip_prefix('\u{FEFF}').unwrap_or(html);
    let html = expand_self_closing_tags(html);
    let cap = (html.len() / 64).saturating_add(16);
    parse_document(ArenaSink::with_capacity(cap), ParseOpts::default()).one(&*html)
}
