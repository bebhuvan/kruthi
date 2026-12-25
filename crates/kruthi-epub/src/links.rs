//! Where links lead, and which of them are footnotes.
//!
//! EPUB 3 books can mark notes and the links to them. Most books do not, so notes are
//! also recognised by how they look: a link such as `1` or `*` in the middle of a
//! paragraph, leading to a text that starts with the same mark or links back.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::container::percent_decode;
use crate::dom::{DomArena, ElementData, NodeId, NodeKind};
use crate::html::{is_block_tag, is_skipped_tag};
use crate::limits::{MAX_LINK_LEN, MAX_NOTE_CHARS};

/// Longest mark of a note, without brackets.
const MAX_MARK_CHARS: usize = 4;

/// Longest mark of a note in small Roman numerals, such as `xxxviii`.
const MAX_ROMAN_CHARS: usize = 7;

/// Longest label of a note. No mark is longer.
const MAX_LABEL_CHARS: usize = 100;

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LinkTarget {
    /// A web page, mail address or phone number, to be opened by another app.
    External(String),
    /// A place in the book.
    Place {
        place: Place,
        /// The text of the footnote or endnote there, if it is one.
        note: Option<Note>,
    },
    /// Nothing that can be opened: a file that is not a chapter, or an unsafe address.
    /// Holds the start of the address as the book has it, for messages only.
    Missing(String),
}

/// A place in the text of a chapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Place {
    pub spine_index: usize,
    /// Offset into [`crate::ChapterDocument::plain_text`] in characters, not bytes. It is
    /// the length of the text if nothing visible follows.
    pub char_offset: usize,
    pub content: PlaceContent,
    /// False if the chapter does not have the exact place, so this is its start.
    pub is_exact: bool,
}

/// What is at a [`Place`]. Images have the same offset as the text after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PlaceContent {
    /// The start of the chapter, whatever is there.
    #[default]
    ChapterStart,
    Text,
    /// An image, with the number of other images before it at the same offset.
    Image(usize),
}

/// A footnote or endnote, to be shown without leaving the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The text of the link, such as `1` or `*`.
    pub label: String,
    /// The note without its number and the link back. Paragraphs are separated by `\n`.
    pub text: String,
    /// Whether the end of the text was left out, see [`MAX_NOTE_CHARS`].
    pub is_truncated: bool,
}

/// The part of an address before the colon, such as `https`.
pub(crate) fn url_scheme(href: &str) -> Option<&str> {
    let (scheme, _) = href.split_once(':')?;
    let is_valid = scheme.len() > 1
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    is_valid.then_some(scheme)
}

/// Where a link leads if it has a scheme, and so is not to a file in the book.
/// `None` if it does not have one.
pub(crate) fn outside_target(raw_href: &str) -> Option<LinkTarget> {
    // Browsers ignore control characters, so they could hide the scheme. The others change
    // the direction of text, and could make an address look like a different one.
    let is_hidden = |c: char| {
        c.is_control() || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    let href: String = raw_href.chars().filter(|&c| !is_hidden(c)).collect();
    let href = href.trim();
    let scheme = url_scheme(href)?;
    let rest = &href[scheme.len() + 1..];
    let is_safe = match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest
            .strip_prefix("//")
            .is_some_and(|host| host.starts_with(|c: char| c.is_alphanumeric() || c == '[')),
        "mailto" | "tel" => !rest.trim().is_empty(),
        _ => false,
    };
    Some(if is_safe && href.len() <= MAX_LINK_LEN {
        LinkTarget::External(href.split_whitespace().collect::<Vec<_>>().join("%20"))
    } else {
        missing(href)
    })
}

pub(crate) fn missing(href: &str) -> LinkTarget {
    LinkTarget::Missing(href.chars().take(200).collect())
}

/// The link around a node.
pub(crate) fn link_around(arena: &DomArena, node: NodeId) -> Option<(NodeId, &str)> {
    arena.ancestors(node).find_map(|id| {
        let el = arena.element(id)?;
        let href = el.attr("href").filter(|_| el.tag() == "a")?;
        Some((id, href))
    })
}

/// The element that a `#fragment` names.
pub(crate) fn find_fragment(arena: &DomArena, fragment: &str) -> Option<NodeId> {
    let find = |name: &str| {
        arena.descendants(arena.document).find(|&id| {
            arena.element(id).is_some_and(|el| {
                el.id.as_deref() == Some(name) || (el.tag() == "a" && el.attr("name") == Some(name))
            })
        })
    };
    find(fragment).or_else(|| {
        let decoded = percent_decode(fragment).ok()?;
        find(&decoded).filter(|_| decoded != fragment)
    })
}

/// How likely it is that a link refers to a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Evidence {
    /// The link does not look like it, but the note may still be marked as one.
    None,
    /// The link is a mark in running text.
    Mark,
    /// The link is a mark that is raised or in brackets.
    RaisedMark,
    /// The book says so.
    Certain,
}

/// A link, with what is needed to tell whether it refers to a note.
pub(crate) struct Reference<'a> {
    arena: &'a DomArena,
    link: NodeId,
    label: String,
    evidence: Evidence,
    /// Names in the same paragraph as the link, which the way back from a note leads to.
    names_nearby: HashSet<&'a str>,
}

impl<'a> Reference<'a> {
    /// `None` if the link certainly does not refer to a note.
    pub fn new(arena: &'a DomArena, link: NodeId) -> Option<Self> {
        let element = arena.element(link)?;
        if is_marked_backlink(element) {
            return None;
        }
        let label = label_text(arena, link);
        let block = block_around(arena, link);
        let around = || arena.ancestors(link).take_while(|&id| Some(id) != block);
        let evidence = if around().any(|id| arena.element(id).is_some_and(is_marked_reference)) {
            Evidence::Certain
        } else if mark_of(&label).is_none()
            || starts_block(arena, link, block)
            || block.is_some_and(|block| starts_with_mark(arena, block, &label))
            || marked_note_around(arena, link).is_some()
        {
            Evidence::None
        } else {
            let is_raised = |id| arena.element(id).is_some_and(looks_raised);
            if label.starts_with(['[', '(']) || around().chain(arena.descendants(link)).any(is_raised) {
                Evidence::RaisedMark
            } else {
                Evidence::Mark
            }
        };
        Some(Self {
            arena,
            link,
            label,
            evidence,
            names_nearby: block.map_or_else(HashSet::new, |block| names_in(arena, block)),
        })
    }

    /// The note at `target` in the chapter `arena`, if there is one.
    ///
    /// `fragment_to_source` gives the fragment of a link in that chapter if the link
    /// leads to the chapter of this reference.
    pub fn find_note<F>(&self, arena: &DomArena, target: NodeId, fragment_to_source: F) -> Option<Note>
    where
        F: Fn(&str) -> Option<String>,
    {
        let is_same_chapter = std::ptr::eq(arena, self.arena);
        let is_backlink = |el: &ElementData| {
            is_marked_backlink(el)
                || el
                    .attr("href")
                    .and_then(&fragment_to_source)
                    .is_some_and(|fragment| self.is_near(&fragment))
        };

        let marked = marked_note_around(arena, target);
        if let Some(note) = marked {
            if is_same_chapter && arena.ancestors(self.link).any(|id| id == note) {
                return None;
            }
        }
        let range = match marked {
            Some(root) => NoteRange { root, start: None },
            None if self.evidence == Evidence::None => return None,
            None => self.find_unmarked_note(arena, target)?,
        };
        if is_same_chapter && range.start.is_none() && arena.ancestors(self.link).any(|id| id == range.root) {
            return None;
        }

        let has_mark = mark_of(&self.label).is_some();
        let mut found = NoteText::collect(arena, range, has_mark, &is_backlink);
        let has_same_mark = mark_of(&self.label)
            .is_some_and(|mark| strip_mark(&found.text, &mark).is_some());
        let mut has_backlink = found.has_backlink;
        let had_text = !found.text.trim().is_empty() || found.has_lost_number;
        found.strip_label(&self.label);

        // The number can be in a table cell or paragraph of its own.
        if found.text.trim().is_empty() && had_text && marked.is_none() {
            let next = next_block(arena, range.root).filter(|&id| can_continue(arena, id))?;
            let range = NoteRange {
                root: next,
                start: None,
            };
            found = NoteText::collect(arena, range, has_mark, &is_backlink);
            has_backlink |= found.has_backlink;
        }
        let is_likely = marked.is_some()
            || self.evidence == Evidence::Certain
            || has_backlink
            || (self.evidence == Evidence::RaisedMark && has_same_mark);
        if !is_likely {
            return None;
        }
        let NoteText {
            text, is_truncated, ..
        } = found;
        (!text.trim().is_empty()).then(|| Note {
            label: self.label.clone(),
            text,
            is_truncated,
        })
    }

    fn is_near(&self, fragment: &str) -> bool {
        self.names_nearby.contains(fragment)
            || percent_decode(fragment).is_ok_and(|name| self.names_nearby.contains(name.as_str()))
    }

    fn find_unmarked_note(&self, arena: &DomArena, target: NodeId) -> Option<NoteRange> {
        let mut root = block_around(arena, target)?;
        let mut start = Some(target).filter(|&id| id != root);
        let has_blocks = arena.nodes[root].children.iter().any(|&id| is_block(arena, id));
        if start.is_some() && has_blocks && is_blank(arena, target) {
            // An empty anchor between paragraphs belongs to the next one.
            root = next_block(arena, target)?;
            start = None;
        } else if !has_blocks && starts_block(arena, target, Some(root)) && !has_break(arena, root) {
            start = None;
        } else if start.is_some_and(|id| !starts_line(arena, id, root)) && self.evidence != Evidence::Certain {
            return None;
        }
        let is_page = arena.element(root).is_none_or(|el| matches!(el.tag(), "body" | "html"));
        if is_heading(arena, root) || (start.is_none() && (is_page || has_heading(arena, root))) {
            return None;
        }
        Some(NoteRange { root, start })
    }
}

/// The part of a chapter that is a note.
#[derive(Clone, Copy)]
struct NoteRange {
    root: NodeId,
    /// If the note is only a part of `root`, the element that it starts with.
    /// It ends where the next note or paragraph starts.
    start: Option<NodeId>,
}

#[derive(Default)]
struct NoteText {
    text: String,
    chars: usize,
    /// Bytes of the first piece of text, if it is an element of its own.
    first_piece: usize,
    has_backlink: bool,
    /// Whether a link back was left out before the first word.
    has_lost_number: bool,
    is_truncated: bool,
    pending: Option<char>,
}

impl NoteText {
    fn collect(
        arena: &DomArena,
        range: NoteRange,
        has_mark: bool,
        is_backlink: &impl Fn(&ElementData) -> bool,
    ) -> Self {
        enum Step {
            Enter(NodeId),
            LeaveBlock,
            LeaveLink,
        }
        let mut is_in_link = false;
        let mut found = Self::default();
        let mut has_started = range.start.is_none();
        let mut is_after_break = false;
        let mut stack = vec![Step::Enter(range.root)];
        while let Some(step) = stack.pop() {
            let id = match step {
                Step::Enter(id) => id,
                Step::LeaveBlock => {
                    found.pending = Some('\n');
                    continue;
                }
                Step::LeaveLink => {
                    is_in_link = false;
                    continue;
                }
            };
            has_started |= range.start == Some(id);
            let children = || arena.nodes[id].children.iter().rev().map(|&id| Step::Enter(id));
            let el = match &arena.nodes[id].kind {
                NodeKind::Text(text) if has_started => {
                    is_after_break &= text.trim().is_empty();
                    if !found.push(text) {
                        break;
                    }
                    continue;
                }
                NodeKind::Element(el) => el,
                NodeKind::Document => {
                    stack.extend(children());
                    continue;
                }
                _ => continue,
            };
            if id != range.root && (is_skipped_tag(el.tag()) || el.has_attr("hidden")) {
                continue;
            }
            if !has_started {
                stack.extend(children());
                continue;
            }
            let is_block = is_text_block(el.tag());
            if range.start.is_some() && !found.text.is_empty() {
                let has_name = el.id.is_some() || el.has_attr("name");
                if is_block || (is_after_break && has_name) {
                    break;
                }
            }
            if el.tag() == "a" && el.has_attr("href") && !is_in_link {
                let leads_back = is_backlink(el);
                found.has_backlink |= leads_back;
                let text = label_text(arena, id);
                let is_at_start = is_blank_or_bracket(&found.text);
                // At the start this is the number of the note, which is removed later.
                let is_number = is_at_start && has_mark && mark_of(&text).is_some();
                if (leads_back || is_arrow(&text)) && !is_number {
                    found.has_lost_number |= is_at_start;
                    continue;
                }
                is_in_link = true;
                stack.push(Step::LeaveLink);
            }
            if el.tag() == "br" {
                is_after_break = true;
                found.pending = Some('\n');
            } else if is_block {
                found.pending = Some('\n');
                stack.push(Step::LeaveBlock);
            }
            stack.extend(children());
        }
        found
    }

    /// Add text with single spaces. False if there is no room for more.
    fn push(&mut self, text: &str) -> bool {
        let is_first = self.text.is_empty();
        let has_room = self.push_chars(text);
        if is_first {
            self.first_piece = self.text.len();
        }
        has_room
    }

    fn push_chars(&mut self, text: &str) -> bool {
        for c in text.chars() {
            if c.is_ascii_whitespace() {
                self.pending = self.pending.or(Some(' '));
                continue;
            }
            if self.chars + 2 > MAX_NOTE_CHARS {
                self.is_truncated = true;
                return false;
            }
            if let Some(space) = self.pending.take().filter(|_| !self.text.is_empty()) {
                self.text.push(space);
                self.chars += 1;
            }
            self.text.push(c);
            self.chars += 1;
        }
        true
    }

    /// Remove the number of the note from the start.
    fn strip_label(&mut self, label: &str) {
        if self.has_lost_number {
            // Remove what was around the link, as in "[1] " or "1. ".
            let text = self.text.trim_start();
            let text = ["[]", "()", "[ ]", "( )"]
                .iter()
                .find_map(|brackets| text.strip_prefix(brackets))
                .unwrap_or(text);
            self.text = text.trim_start_matches(['.', ':', ',', ' ', '\n', '\u{a0}']).to_string();
            return;
        }
        let Some(rest) = mark_of(label).and_then(|mark| strip_mark(&self.text, &mark)) else {
            return;
        };
        // "1 Kings" is not note 1, unless the number is on its own or has a full stop.
        let removed = self.text[..self.text.len() - rest.len()].trim_end();
        let has_punctuation = !removed.ends_with(char::is_alphanumeric);
        let first_piece = self.text[..self.first_piece].trim_end();
        if has_punctuation || first_piece.len() <= removed.len() {
            self.text = rest.to_string();
        }
    }
}

/// The start of the text of a link, with single spaces.
fn label_text(arena: &DomArena, link: NodeId) -> String {
    let mut label = String::new();
    let mut chars = 0;
    let mut stack = vec![link];
    while let Some(id) = stack.pop() {
        match &arena.nodes[id].kind {
            NodeKind::Text(text) => {
                for c in text.chars() {
                    if chars >= MAX_LABEL_CHARS {
                        return label;
                    }
                    let is_repeated = label.is_empty() || label.ends_with(' ');
                    if !c.is_whitespace() {
                        label.push(c);
                    } else if is_repeated {
                        continue;
                    } else {
                        label.push(' ');
                    }
                    chars += 1;
                }
            }
            NodeKind::Element(el) if is_skipped_tag(el.tag()) || el.has_attr("hidden") => {}
            _ => stack.extend(arena.nodes[id].children.iter().rev()),
        }
    }
    label.truncate(label.trim_end().len());
    label
}

/// The number, letter or symbol of a note, without brackets. `None` if the text of a link
/// is something else.
fn mark_of(label: &str) -> Option<String> {
    let label = label.trim();
    let mark: String = label
        .trim_matches(|c: char| "[](){}.:,".contains(c) || c.is_whitespace())
        .chars()
        .map(plain_digit)
        .collect();
    let is_symbol = |c: char| "*\u{2020}\u{2021}\u{a7}\u{b6}\u{2016}#\u{2217}".contains(c);
    let len = mark.chars().count();
    let is_roman = |c: char| "ivxl".contains(c);
    let is_mark = (len <= MAX_MARK_CHARS
        && (mark.chars().all(char::is_numeric) || mark.chars().all(is_symbol)))
        || (len == 1 && mark.chars().all(char::is_alphabetic))
        || (len <= MAX_ROMAN_CHARS && mark.chars().all(is_roman));
    (is_mark && len > 0).then_some(mark)
}

/// Turn a superscript digit into a normal one.
fn plain_digit(c: char) -> char {
    match c {
        '\u{b9}' => '1',
        '\u{b2}' => '2',
        '\u{b3}' => '3',
        '\u{2070}' | '\u{2074}'..='\u{2079}' => {
            char::from_digit(c as u32 - 0x2070, 10).unwrap_or(c)
        }
        _ => c,
    }
}

/// Whether a paragraph starts with the same mark as a link in it. Then it is the note,
/// and the link is the way back.
fn starts_with_mark(arena: &DomArena, block: NodeId, label: &str) -> bool {
    let text = label_text(arena, block);
    mark_of(label).is_some_and(|mark| strip_mark(&text, &mark).is_some())
}

/// What follows the mark if the text starts with it, as in `[1] ` or `1. `.
fn strip_mark<'t>(text: &'t str, mark: &str) -> Option<&'t str> {
    let mut rest = text.trim_start();
    let opening = rest.chars().next().filter(|c| "[({".contains(*c));
    if opening.is_some() {
        rest = rest[1..].trim_start();
    }
    for expected in mark.chars() {
        let c = rest.chars().next().filter(|&c| plain_digit(c) == expected)?;
        rest = &rest[c.len_utf8()..];
    }
    if opening.is_some() {
        rest = rest.trim_start().strip_prefix([']', ')', '}'])?;
    }
    let is_alphanumeric = |c: char| c.is_alphanumeric();
    let after = rest.trim_start_matches([']', ')', '}', '.', ':']);
    let is_longer_word = if rest.starts_with(',') {
        // As in "1,000" or "a, b and c".
        true
    } else if after.len() == rest.len() {
        opening.is_none() && mark.ends_with(is_alphanumeric) && rest.starts_with(is_alphanumeric)
    } else {
        // As in "1.5" or "1:30".
        rest.starts_with(['.', ':']) && after.starts_with(|c: char| c.is_numeric())
    };
    (!is_longer_word).then(|| after.trim_start())
}

/// The values of `epub:type` and `role`.
fn semantics(el: &ElementData) -> impl Iterator<Item = &str> {
    let values = [el.attr("epub:type"), el.attr("role")];
    values.into_iter().flatten().flat_map(str::split_whitespace)
}

fn has_semantics(el: &ElementData, names: &[&str]) -> bool {
    semantics(el).any(|value| {
        let value = value.to_ascii_lowercase();
        names.contains(&value.strip_prefix("doc-").unwrap_or(&value))
    })
}

fn is_marked_reference(el: &ElementData) -> bool {
    has_semantics(el, &["noteref"])
}

fn is_marked_backlink(el: &ElementData) -> bool {
    has_semantics(el, &["backlink", "referrer"])
}

fn looks_raised(el: &ElementData) -> bool {
    el.tag() == "sup"
        || el.classes.iter().any(|class| {
            let class = class.to_ascii_lowercase();
            ["super", "noteref", "footnote", "fnref", "fnanchor"]
                .iter()
                .any(|name| class.contains(name))
        })
}

/// The closest element around `node` that is marked as one note, or `node` itself.
fn marked_note_around(arena: &DomArena, node: NodeId) -> Option<NodeId> {
    // What rules out one element also rules out those around it.
    let mut can_be_note = true;
    arena.ancestors(node).find(|&id| {
        arena.element(id).is_some_and(|el| {
            let has_note_class = || {
                let is_note = |class: &String| {
                    ["footnote", "endnote", "rearnote"]
                        .iter()
                        .any(|name| class.eq_ignore_ascii_case(name))
                };
                el.classes.iter().any(is_note)
            };
            has_semantics(el, &["footnote", "endnote", "rearnote", "note"])
                // The class is also used for links, and for the list of all notes.
                || (is_text_block(el.tag())
                    && has_note_class()
                    && can_be_note
                    && {
                        can_be_note = !matches!(el.tag(), "ul" | "ol" | "dl" | "table" | "section")
                            && !has_heading(arena, id)
                            && starts_block(arena, node, Some(id))
                            && (id == node || !has_other_note(arena, id, node));
                        can_be_note
                    })
        })
    })
}

/// Names of a block and what is in it, without the blocks inside it.
fn names_in(arena: &DomArena, block: NodeId) -> HashSet<&str> {
    let mut names = HashSet::new();
    let mut stack = vec![block];
    while let Some(id) = stack.pop() {
        let Some(el) = arena.element(id).filter(|_| id == block || !is_block(arena, id)) else {
            continue;
        };
        names.extend(el.id.as_deref());
        names.extend(el.attr("name").filter(|_| el.tag() == "a"));
        stack.extend(&arena.nodes[id].children);
    }
    names
}

/// Whether a tag starts a new paragraph. Pictures are part of the text around them.
fn is_text_block(tag: &str) -> bool {
    is_block_tag(tag) && !matches!(tag, "img" | "svg")
}

fn is_block(arena: &DomArena, node: NodeId) -> bool {
    arena.element(node).is_some_and(|el| is_text_block(el.tag()) || el.tag() == "body")
}

/// The closest block around `node`, or `node` itself.
fn block_around(arena: &DomArena, node: NodeId) -> Option<NodeId> {
    arena.ancestors(node).find(|&id| is_block(arena, id))
}

/// Whether a block can be the text of a note whose number is before it.
fn can_continue(arena: &DomArena, block: NodeId) -> bool {
    let is_other_note = arena
        .element(block)
        .is_some_and(|el| el.id.is_some() && !matches!(el.tag(), "td" | "dd"));
    !is_other_note && !has_heading(arena, block) && marked_note_around(arena, block) != Some(block)
}

/// The block after `node` in the same parent, unless there is text in between.
fn next_block(arena: &DomArena, node: NodeId) -> Option<NodeId> {
    let siblings = &arena.nodes[arena.nodes[node].parent?].children;
    let index = siblings.iter().position(|&id| id == node)?;
    let next = siblings[index + 1..].iter().copied();
    next.into_iter()
        .find(|&id| is_block(arena, id) || !is_blank(arena, id))
        .filter(|&id| is_block(arena, id))
}

fn is_blank(arena: &DomArena, node: NodeId) -> bool {
    arena.descendants(node).all(|id| match &arena.nodes[id].kind {
        NodeKind::Text(text) => text.trim().is_empty(),
        _ => true,
    })
}

/// Whether there is no text in `block` before `node`, except brackets.
fn starts_block(arena: &DomArena, node: NodeId, block: Option<NodeId>) -> bool {
    let Some(block) = block else {
        return true;
    };
    arena
        .descendants(block)
        .take_while(|&id| id != node)
        .all(|id| match &arena.nodes[id].kind {
            NodeKind::Text(text) => is_blank_or_bracket(text),
            _ => true,
        })
}

/// Whether there is no text between `node` and the line break before it, if any.
fn starts_line(arena: &DomArena, node: NodeId, block: NodeId) -> bool {
    let mut is_start = true;
    // Nodes to visit, or `None` where a block ends.
    let mut stack = vec![Some(block)];
    while let Some(step) = stack.pop() {
        let Some(id) = step else {
            is_start = true;
            continue;
        };
        if id == node {
            break;
        }
        match &arena.nodes[id].kind {
            NodeKind::Text(text) => is_start &= is_blank_or_bracket(text),
            NodeKind::Element(el) if el.tag() == "br" => is_start = true,
            NodeKind::Element(el) if is_text_block(el.tag()) => {
                is_start = true;
                stack.push(None);
            }
            _ => {}
        }
        stack.extend(arena.nodes[id].children.iter().rev().copied().map(Some));
    }
    is_start
}

/// Whether the text of a link is only a sign for going back, or a picture.
fn is_arrow(text: &str) -> bool {
    text.chars().all(|c| {
        c.is_whitespace()
            || "[]()^".contains(c)
            // Arrows, and the marks that choose between text and emoji style.
            || matches!(c, '\u{2190}'..='\u{21ff}' | '\u{27f0}'..='\u{27ff}' | '\u{2900}'..='\u{297f}'
                | '\u{2b00}'..='\u{2b11}' | '\u{fe0e}' | '\u{fe0f}')
    })
}

fn is_blank_or_bracket(text: &str) -> bool {
    text.trim_matches(|c: char| c.is_whitespace() || "[(".contains(c)).is_empty()
}

fn has_break(arena: &DomArena, node: NodeId) -> bool {
    arena.descendants(node).any(|id| arena.element(id).is_some_and(|el| el.tag() == "br"))
}

/// Whether something after `node` in `block` has a name of its own, and starts a paragraph.
fn has_other_note(arena: &DomArena, block: NodeId, node: NodeId) -> bool {
    let mut has_text = false;
    let mut is_start = false;
    for id in arena.descendants(block).skip_while(|&id| id != node).skip(1) {
        match &arena.nodes[id].kind {
            NodeKind::Text(text) if !is_blank_or_bracket(text) => {
                has_text = true;
                is_start = false;
            }
            NodeKind::Element(el) => {
                is_start |= el.tag() == "br" || is_text_block(el.tag());
                if has_text && is_start && (el.id.is_some() || el.has_attr("name")) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn is_heading(arena: &DomArena, node: NodeId) -> bool {
    let tag = arena.element(node).map(ElementData::tag);
    matches!(tag, Some("h1" | "h2" | "h3" | "h4" | "h5" | "h6"))
}

fn has_heading(arena: &DomArena, node: NodeId) -> bool {
    arena.descendants(node).any(|id| is_heading(arena, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_are_told_from_other_links() {
        for (label, mark) in [
            ("1", "1"),
            ("[12]", "12"),
            (" (3) ", "3"),
            ("\u{b9}\u{2070}", "10"),
            ("*", "*"),
            ("\u{2020}\u{2020}", "\u{2020}\u{2020}"),
            ("a", "a"),
            ("\u{3b1}", "\u{3b1}"),
            ("xviii", "xviii"),
        ] {
            assert_eq!(mark_of(label).as_deref(), Some(mark), "{label}");
        }
        for label in ["", "[]", "see", "12345", "1a", "\u{21a9}", "Note 1", "1*"] {
            assert_eq!(mark_of(label), None, "{label}");
        }
    }

    #[test]
    fn marks_are_removed_only_when_they_are_whole() {
        for (text, rest) in [
            ("1. See", Some("See")),
            ("[1] See", Some("See")),
            ("( 1 ) See", Some("See")),
            ("\u{b9} See", Some("See")),
            ("1See", None),
            ("1.5 million", None),
            ("1,000 men", None),
            ("1, 2 and 3", None),
            ("12 men", None),
            ("(1 Kings 3)", None),
            ("[1", None),
            ("", None),
            ("1", Some("")),
        ] {
            assert_eq!(strip_mark(text, "1"), rest, "{text}");
        }
        assert_eq!(strip_mark("*See", "*"), Some("See"));
        assert_eq!(strip_mark("**See", "**"), Some("See"));
    }

    #[test]
    fn only_safe_addresses_are_opened_outside() {
        for href in ["https://a.b/c", " HTTP://a.b ", "mailto:a@b.c", "tel:+123"] {
            assert_eq!(outside_target(href), Some(LinkTarget::External(href.trim().to_string())));
        }
        let spaced = outside_target("\u{1} https://a.b/c d\u{202e}");
        assert_eq!(spaced, Some(LinkTarget::External("https://a.b/c%20d".to_string())));
        for href in [
            "javascript:x()",
            "java\nscript:x()",
            "\u{1} JavaScript:x()",
            "file:///etc",
            "data:text/html,x",
            "http:///etc/passwd",
            "http:file:///etc",
            "https:",
            "mailto:",
            "tel: ",
        ] {
            assert!(matches!(outside_target(href), Some(LinkTarget::Missing(_))), "{href}");
        }
        for href in ["a.xhtml#b", "#a:b", "../a b:c.xhtml", "?a:b", ""] {
            assert_eq!(outside_target(href), None, "{href}");
        }
    }
}
