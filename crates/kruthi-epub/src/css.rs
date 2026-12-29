//! Book-specific CSS parser (`cssparser 0.38`) and indexed cascade engine.

use std::cell::Cell;
use std::collections::HashMap;

use cssparser::{Parser, Token};

use crate::dom::{DomArena, ElementData, NodeId, NodeKind};
use crate::html::is_block_tag;
use crate::limits::{
    MAX_CSS_BYTES, MAX_FONT_NAME_BYTES, MAX_INLINE_STYLE_BYTES, MAX_STYLE_COST, MAX_STYLE_NESTING,
    MAX_STYLE_WORK,
};
use crate::ir::{
    BreakBehavior, Color, ComputedBlockStyle, ComputedInlineStyle, FontFamily, FontStyle,
    FontWeight, ReaderStyle, TextAlign, WhiteSpace,
};

/// CSS selector specificity `(id, class/attr/pseudo, tag)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Specificity(pub u16, pub u16, pub u16);

/// Selector combinator between two compound selectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    /// `+`: right after, with the same parent.
    Next,
}

/// Supported simple pseudo-class matchers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PseudoClass {
    Link,
    FirstChild,
    LastChild,
}

/// A single compound selector (e.g. `p.lead#intro`).
#[derive(Debug, Clone, Default)]
pub struct CompoundSelector {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub pseudos: Vec<PseudoClass>,
    pub universal: bool,
}

impl CompoundSelector {
    /// See [`StyleRule::cost`]. Long names count as several parts.
    fn cost(&self) -> usize {
        let names = self.tag.iter().chain(&self.id).chain(&self.classes);
        let bytes: usize = names.map(String::len).sum();
        1 + self.classes.len() + self.pseudos.len() + bytes / 32
    }

    fn add_pseudo(&mut self, pseudo: PseudoClass) {
        if !self.pseudos.contains(&pseudo) {
            self.pseudos.push(pseudo);
        }
    }

    fn is_empty(&self) -> bool {
        self.tag.is_none()
            && self.id.is_none()
            && self.classes.is_empty()
            && self.pseudos.is_empty()
            && !self.universal
    }

    fn matches(
        &self,
        arena: &DomArena,
        node_id: NodeId,
        el: &ElementData,
        work_left: &Cell<usize>,
    ) -> bool {
        let attrs = if self.pseudos.contains(&PseudoClass::Link) {
            el.attrs.len()
        } else {
            0
        };
        // Long names take longer to compare.
        let compare = |name: &String| 1 + name.len() / 32;
        let names: usize = self.tag.iter().chain(&self.id).map(compare).sum();
        let classes: usize = self.classes.iter().map(compare).sum();
        let steps = classes.saturating_mul(el.classes.len());
        if !spend(work_left, steps.saturating_add(1 + names + attrs)) {
            return false;
        }
        if let Some(ref tag) = self.tag {
            if el.tag() != tag {
                return false;
            }
        }
        if let Some(ref id) = self.id {
            if el.id.as_deref() != Some(id.as_str()) {
                return false;
            }
        }
        for cls in &self.classes {
            if !el.has_class(cls) {
                return false;
            }
        }
        for &pseudo in &self.pseudos {
            match pseudo {
                PseudoClass::Link => {
                    if el.tag() != "a" || !el.has_attr("href") {
                        return false;
                    }
                }
                PseudoClass::FirstChild => {
                    if !is_nth_element_child(arena, node_id, true, work_left) {
                        return false;
                    }
                }
                PseudoClass::LastChild => {
                    if !is_nth_element_child(arena, node_id, false, work_left) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

/// Count `steps` against a work budget, and tell whether there was enough left.
fn spend(work_left: &Cell<usize>, steps: usize) -> bool {
    let left = work_left.get().checked_sub(steps);
    work_left.set(left.unwrap_or(0));
    left.is_some()
}

fn is_nth_element_child(
    arena: &DomArena,
    node_id: NodeId,
    first: bool,
    work_left: &Cell<usize>,
) -> bool {
    let Some(parent_id) = arena.nodes[node_id].parent else {
        return false;
    };
    let children = &arena.nodes[parent_id].children;
    let is_element = |&&c: &&NodeId| {
        !spend(work_left, 1) || matches!(arena.nodes[c].kind, NodeKind::Element(_))
    };
    let found = if first {
        children.iter().find(is_element)
    } else {
        children.iter().rev().find(is_element)
    };
    found == Some(&node_id)
}

/// A parsed complex selector (`parts.len() == combinators.len() + 1`).
#[derive(Debug, Clone)]
pub struct Selector {
    pub parts: Vec<CompoundSelector>,
    pub combinators: Vec<Combinator>,
    pub specificity: Specificity,
}

impl Selector {
    fn subject(&self) -> &CompoundSelector {
        self.parts.last().expect("selector always has >= 1 part")
    }

    fn matches(&self, arena: &DomArena, node_id: NodeId, work_left: &Cell<usize>) -> bool {
        let last = self.parts.len() - 1;
        let Some((mut cur_top, mut seg_start)) =
            self.match_chain(arena, node_id, last, work_left)
        else {
            return false;
        };

        // Each preceding segment is separated from the current segment by
        // Combinator::Descendant. Greedily stopping at the first (deepest)
        // matching ancestor for each contiguous Child or Next chain is strictly O(d * k)
        // and semantically identical to full backtracking, because the deepest
        // matching ancestor has a strictly maximal set of remaining ancestors.
        while seg_start > 0 {
            let seg_end = seg_start - 1;
            let mut anc = arena.nodes[cur_top].parent;
            let mut matched_top = None;
            while let Some(anc_id) = anc {
                matched_top = self.match_chain(arena, anc_id, seg_end, work_left);
                if matched_top.is_some() {
                    break;
                }
                anc = arena.nodes[anc_id].parent;
            }

            let Some(next) = matched_top else {
                return false;
            };
            (cur_top, seg_start) = next;
        }

        true
    }

    /// Match the parts joined by anything but [`Combinator::Descendant`] that end at `seg_end`. Returns the
    /// topmost element matched and the index of its part.
    fn match_chain(
        &self,
        arena: &DomArena,
        anchor_id: NodeId,
        seg_end: usize,
        work_left: &Cell<usize>,
    ) -> Option<(NodeId, usize)> {
        let mut cur_id = anchor_id;
        let mut idx = seg_end;
        loop {
            let NodeKind::Element(ref el) = arena.nodes[cur_id].kind else {
                return None;
            };
            if !self.parts[idx].matches(arena, cur_id, el, work_left) {
                return None;
            }
            if idx == 0 {
                return Some((cur_id, idx));
            }
            cur_id = match self.combinators[idx - 1] {
                Combinator::Descendant => return Some((cur_id, idx)),
                Combinator::Child => arena.nodes[cur_id].parent?,
                Combinator::Next => arena.previous_element(cur_id)?,
            };
            idx -= 1;
        }
    }
}

/// CSS `display` value relevant to book layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Display {
    None,
    #[default]
    Block,
    Inline,
    InlineBlock,
    ListItem,
    Table,
    TableRow,
    TableCell,
    /// Beside the text. Nothing is put there, so it stays in its line.
    Floating,
}

impl Display {
    /// Whether an element starts a line of its own, also inside a line of text.
    pub fn starts_line(self) -> bool {
        matches!(self, Self::Block | Self::ListItem | Self::Table | Self::TableRow)
    }
}

/// Parsed CSS length value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CssLength {
    Zero,
    Em(f32),
    Rem(f32),
    Px(f32),
    Pt(f32),
    Percent(f32),
}

impl CssLength {
    fn to_em(self, current_font_size_em: f32) -> f32 {
        match self {
            CssLength::Zero => 0.0,
            CssLength::Em(v) => v,
            CssLength::Rem(v) => v / current_font_size_em.max(0.4),
            CssLength::Px(v) => v / 16.0,
            CssLength::Pt(v) => v / 12.0,
            CssLength::Percent(v) => (v * 30.0).clamp(-4.0, 8.0),
        }
    }
}

/// Parsed CSS `font-size` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FontSizeValue {
    Em(f32),
    Rem(f32),
    Px(f32),
    Pt(f32),
    Percent(f32),
    AbsoluteEm(f32),
    Relative(f32),
}

/// Parsed CSS `line-height` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeightValue {
    Normal,
    Number(f32),
    Percent(f32),
    Length(CssLength),
}

/// Supported book CSS property declarations.
#[derive(Debug, Clone, PartialEq)]
pub enum Property {
    FontSize(FontSizeValue),
    FontWeight(FontWeight),
    FontStyle(FontStyle),
    FontFamily(FontFamily),
    TextAlign(TextAlign),
    TextIndent(CssLength),
    LineHeight(LineHeightValue),
    MarginTop(CssLength),
    MarginBottom(CssLength),
    MarginLeft(CssLength),
    MarginRight(CssLength),
    PaddingTop(CssLength),
    PaddingBottom(CssLength),
    PaddingLeft(CssLength),
    PaddingRight(CssLength),
    Display(Display),
    /// `float` or `position` that takes it out of the lines, such as a large first letter.
    Floating,
    Color(Option<Color>),
    BackgroundColor(Option<Color>),
    BreakBefore(BreakBehavior),
    BreakAfter(BreakBehavior),
    BreakInsideAvoid(bool),
    Orphans(u8),
    Widows(u8),
    Underline(bool),
    Strikethrough(bool),
    Superscript(bool),
    Subscript(bool),
    WhiteSpace(WhiteSpace),
    /// `list-style: none`, or any other kind of marker.
    ListMarkers(bool),
}

/// A single CSS declaration with `!important` flag.
#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    pub property: Property,
    pub important: bool,
}

/// A qualified CSS rule (`selectors { declarations }`).
#[derive(Debug, Clone)]
pub struct StyleRule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
}

/// A parsed, immutable CSS stylesheet (safe to share via `Arc<Stylesheet>`).
#[derive(Debug, Clone, Default)]
pub struct Stylesheet {
    pub rules: Vec<StyleRule>,
}

impl StyleRule {
    /// Approximate memory and effort this rule takes: each selector is indexed on its
    /// own and applies all of the declarations.
    fn cost(&self) -> usize {
        self.selectors
            .iter()
            .map(|sel| {
                let parts: usize = sel.parts.iter().map(CompoundSelector::cost).sum();
                1 + parts + self.declarations.len()
            })
            .fold(0, usize::saturating_add)
    }
}

impl Stylesheet {
    /// Total cost of the rules, at most [`MAX_STYLE_COST`] when parsed from a file.
    pub fn cost(&self) -> usize {
        self.rules.iter().map(StyleRule::cost).fold(0, usize::saturating_add)
    }
}

/// Parse a CSS stylesheet string into a [`Stylesheet`].
///
/// Malformed rules, unsupported selectors, and non-book properties are skipped
/// gracefully so real-world EPUB stylesheets never fail to load. Rules beyond
/// [`MAX_STYLE_COST`] are ignored, as are files larger than [`MAX_CSS_BYTES`].
pub fn parse_stylesheet(css: &str) -> Stylesheet {
    let css = css.strip_prefix('\u{FEFF}').unwrap_or(css);
    if css.len() > MAX_CSS_BYTES {
        return Stylesheet::default();
    }
    let mut parser = Parser::new(css);
    let mut rules = Vec::new();
    parse_rule_list_impl(&mut parser, &mut rules, &mut 0, 0);
    Stylesheet { rules }
}

/// Parse an inline `style="..."` attribute value into declarations.
pub fn parse_inline_declarations(style_attr: &str) -> Vec<Declaration> {
    let mut parser = Parser::new(style_attr);
    parse_declarations(&mut parser)
}

fn parse_rule_list_impl(
    parser: &mut Parser<'_>,
    out: &mut Vec<StyleRule>,
    cost: &mut usize,
    depth: usize,
) {
    while *cost <= MAX_STYLE_COST {
        let state = parser.state();
        let next = match parser.next_including_whitespace() {
            Ok(tok) => tok.clone(),
            Err(_) => break,
        };
        match next {
            Token::WhiteSpace(_) | Token::CDO | Token::CDC => continue,
            Token::AtKeyword(name) => {
                if name.eq_ignore_ascii_case("media") {
                    parse_media_at_rule(parser, out, cost, depth);
                } else {
                    skip_at_rule(parser);
                }
            }
            _ => {
                parser.reset(&state);
                let Some(rule) = parse_qualified_rule(parser) else {
                    continue;
                };
                *cost = cost.saturating_add(rule.cost());
                if *cost <= MAX_STYLE_COST {
                    out.push(rule);
                }
            }
        }
    }
}

fn parse_media_at_rule(
    parser: &mut Parser<'_>,
    out: &mut Vec<StyleRule>,
    cost: &mut usize,
    depth: usize,
) {
    // Any of the queries between commas is enough.
    let mut is_wanted = false;
    let mut has_queries = false;
    let mut query = MediaQuery::default();
    loop {
        match parser.next() {
            Ok(Token::CurlyBracketBlock) => {
                // Without any query it is for everything.
                let is_wanted = is_wanted || query.matches() || !has_queries && !query.is_started;
                if is_wanted && depth < MAX_STYLE_NESTING {
                    let _ = parser.parse_nested_block(|nested| {
                        parse_rule_list_impl(nested, out, cost, depth + 1);
                        Ok::<(), cssparser::ParseError<()>>(())
                    });
                }
                return;
            }
            Ok(Token::Semicolon) | Err(_) => return,
            Ok(Token::Comma) => {
                has_queries = true;
                is_wanted |= std::mem::take(&mut query).matches();
            }
            Ok(Token::Ident(ident)) => query.read(ident),
            Ok(Token::ParenthesisBlock) => {
                let feature = parser.parse_nested_block(|nested| {
                    let feature = nested.expect_ident()?.to_ascii_lowercase();
                    let value = match nested.expect_colon().ok().and_then(|()| nested.next().ok()) {
                        Some(Token::Ident(value)) => value.to_ascii_lowercase(),
                        Some(Token::Number { value, .. }) => value.to_string(),
                        _ => String::new(),
                    };
                    Ok::<_, cssparser::ParseError<()>>((feature, value))
                });
                query.is_started = true;
                query.is_other |= match feature {
                    Ok((name, value)) => !media_feature_matches(&name, &value),
                    Err(_) => true,
                };
            }
            Ok(_) => {}
        }
    }
}

/// One of the queries of an `@media` rule.
#[derive(Default)]
struct MediaQuery {
    /// There is something between the commas.
    is_started: bool,
    is_negated: bool,
    /// Asks for something that a page of a book on a screen is not.
    is_other: bool,
}

impl MediaQuery {
    fn read(&mut self, word: &str) {
        self.is_started = true;
        match word.to_ascii_lowercase().as_str() {
            "not" => self.is_negated = true,
            "only" | "and" | "all" | "screen" => {}
            // For paper, or for the apps of one shop, such as `amzn-kf8`.
            _ => self.is_other = true,
        }
    }

    fn matches(&self) -> bool {
        self.is_started && self.is_negated == self.is_other
    }
}

/// Styles do not depend on the size of the page, so it is taken to be an ordinary one:
/// larger than what small screens need, and taller than wide.
fn media_feature_matches(name: &str, value: &str) -> bool {
    match name {
        "orientation" => value == "portrait",
        "prefers-color-scheme" => value == "light",
        "color" => value != "0",
        "monochrome" => value == "0",
        "min-monochrome" => false,
        _ => name.starts_with("min-"),
    }
}

fn skip_at_rule(parser: &mut Parser<'_>) {
    loop {
        match parser.next() {
            Ok(Token::Semicolon) | Ok(Token::CurlyBracketBlock) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

#[derive(Debug, Clone)]
enum SelTok {
    Ident(String),
    Hash(String),
    Delim(char),
    Colon,
    WhiteSpace,
    Comma,
    SquareBracket,
    Function,
    Other,
}

fn parse_qualified_rule(parser: &mut Parser<'_>) -> Option<StyleRule> {
    let mut prelude: Vec<SelTok> = Vec::new();
    let mut found_block = false;

    loop {
        // Read a selector list that is too long to its end, but do not keep it all.
        prelude.truncate(MAX_STYLE_COST + 1);
        match parser.next_including_whitespace() {
            Ok(Token::CurlyBracketBlock) => {
                found_block = true;
                break;
            }
            Ok(Token::Semicolon) | Err(_) => break,
            Ok(Token::Ident(s)) => prelude.push(SelTok::Ident(s.to_string())),
            Ok(Token::IDHash(s)) | Ok(Token::Hash(s)) => prelude.push(SelTok::Hash(s.to_string())),
            Ok(Token::Delim(c)) => prelude.push(SelTok::Delim(*c)),
            Ok(Token::Colon) => prelude.push(SelTok::Colon),
            Ok(Token::WhiteSpace(_)) => prelude.push(SelTok::WhiteSpace),
            Ok(Token::Comma) => prelude.push(SelTok::Comma),
            Ok(Token::SquareBracketBlock) => prelude.push(SelTok::SquareBracket),
            Ok(Token::Function(_)) => prelude.push(SelTok::Function),
            Ok(_) => prelude.push(SelTok::Other),
        }
    }

    if !found_block {
        return None;
    }

    let mut declarations = Vec::new();
    let _ = parser.parse_nested_block(|nested| {
        declarations = parse_declarations(nested);
        Ok::<(), cssparser::ParseError<()>>(())
    });

    if declarations.is_empty() || prelude.len() > MAX_STYLE_COST {
        return None;
    }

    let selectors = parse_selector_list(&prelude);
    (!selectors.is_empty()).then_some(StyleRule {
        selectors,
        declarations,
    })
}

fn parse_selector_list(tokens: &[SelTok]) -> Vec<Selector> {
    let mut result = Vec::new();
    for group in tokens.split(|t| matches!(t, SelTok::Comma)) {
        if let Some(sel) = parse_single_selector(group) {
            result.push(sel);
        }
    }
    result
}

fn parse_single_selector(tokens: &[SelTok]) -> Option<Selector> {
    let mut parts: Vec<CompoundSelector> = Vec::new();
    let mut combinators: Vec<Combinator> = Vec::new();
    let mut current = CompoundSelector::default();
    let mut pending_comb: Option<Combinator> = None;

    let mut i = 0;
    while i < tokens.len() {
        match &tokens[i] {
            SelTok::WhiteSpace => {
                if !current.is_empty() && pending_comb.is_none() {
                    pending_comb = Some(Combinator::Descendant);
                }
                i += 1;
            }
            SelTok::Delim(joint @ ('>' | '+')) => {
                let has_joint = pending_comb.is_some_and(|c| c != Combinator::Descendant);
                if current.is_empty() && (parts.is_empty() || has_joint) {
                    return None;
                }
                if !current.is_empty() {
                    parts.push(std::mem::take(&mut current));
                }
                pending_comb = Some(match joint {
                    '>' => Combinator::Child,
                    _ => Combinator::Next,
                });
                i += 1;
            }
            SelTok::Delim('~') | SelTok::SquareBracket | SelTok::Function | SelTok::Other => {
                // Unsupported selector feature: drop only this individual selector.
                return None;
            }
            SelTok::Delim('*') => {
                flush_combinator(&mut parts, &mut combinators, &mut current, &mut pending_comb);
                current.universal = true;
                i += 1;
            }
            SelTok::Ident(tag) => {
                flush_combinator(&mut parts, &mut combinators, &mut current, &mut pending_comb);
                current.tag = Some(tag.to_ascii_lowercase());
                i += 1;
            }
            SelTok::Hash(id) => {
                flush_combinator(&mut parts, &mut combinators, &mut current, &mut pending_comb);
                current.id = Some(id.clone());
                i += 1;
            }
            SelTok::Delim('.') => {
                flush_combinator(&mut parts, &mut combinators, &mut current, &mut pending_comb);
                if let Some(SelTok::Ident(cls)) = tokens.get(i + 1) {
                    current.classes.push(cls.clone());
                    i += 2;
                } else {
                    return None;
                }
            }
            SelTok::Colon => {
                // Double colon `::before` etc. -> drop this selector
                if matches!(tokens.get(i + 1), Some(SelTok::Colon)) {
                    return None;
                }
                flush_combinator(&mut parts, &mut combinators, &mut current, &mut pending_comb);
                if let Some(SelTok::Ident(pseudo)) = tokens.get(i + 1) {
                    let lower = pseudo.to_ascii_lowercase();
                    match lower.as_str() {
                        "link" | "visited" | "any-link" => current.add_pseudo(PseudoClass::Link),
                        "first-child" => current.add_pseudo(PseudoClass::FirstChild),
                        "last-child" => current.add_pseudo(PseudoClass::LastChild),
                        _ => return None,
                    }
                    i += 2;
                } else {
                    return None;
                }
            }
            SelTok::Delim(_) | SelTok::Comma => return None,
        }
    }

    if !current.is_empty() {
        parts.push(current);
    } else if pending_comb.is_some_and(|c| c != Combinator::Descendant) {
        return None; // `h2 >` is not `h2`.
    }
    if parts.is_empty() || parts.len() != combinators.len() + 1 {
        return None;
    }

    let mut id_count: u16 = 0;
    let mut cls_count: u16 = 0;
    let mut tag_count: u16 = 0;
    for p in &parts {
        if p.id.is_some() {
            id_count = id_count.saturating_add(1);
        }
        cls_count = cls_count
            .saturating_add(saturating_u16(p.classes.len()))
            .saturating_add(saturating_u16(p.pseudos.len()));
        if p.tag.is_some() {
            tag_count = tag_count.saturating_add(1);
        }
    }

    Some(Selector {
        parts,
        combinators,
        specificity: Specificity(id_count, cls_count, tag_count),
    })
}

fn saturating_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

fn flush_combinator(
    parts: &mut Vec<CompoundSelector>,
    combinators: &mut Vec<Combinator>,
    current: &mut CompoundSelector,
    pending_comb: &mut Option<Combinator>,
) {
    if let Some(comb) = pending_comb.take() {
        if !current.is_empty() {
            parts.push(std::mem::take(current));
        }
        if !parts.is_empty() {
            combinators.push(comb);
        }
    }
}

#[derive(Debug, Clone)]
enum ValTok {
    Ident(String),
    Str(String),
    Hash(String),
    Number(f32),
    Percentage(f32),
    Dimension(f32, String),
    Delim(char),
    Comma,
    Function(String, Vec<ValTok>),
}

fn parse_declarations(parser: &mut Parser<'_>) -> Vec<Declaration> {
    let mut out = Vec::new();
    while out.len() <= MAX_STYLE_COST {
        // Find property name
        let prop_name = match parser.next() {
            Ok(Token::Ident(name)) => name.to_ascii_lowercase(),
            Ok(Token::Semicolon) => continue,
            Ok(_) => {
                skip_to_semicolon(parser);
                continue;
            }
            Err(_) => break,
        };

        // Expect `:`
        match parser.next() {
            Ok(Token::Colon) => {}
            Ok(Token::Semicolon) => continue,
            Ok(_) => {
                skip_to_semicolon(parser);
                continue;
            }
            Err(_) => break,
        }

        // Collect value tokens until `;` or EOF
        let mut vals = Vec::new();
        collect_value_tokens(parser, &mut vals, 0);

        // Check trailing `!important`
        let mut important = false;
        if vals.len() >= 2 {
            let last_is_important = matches!(
                vals.last(),
                Some(ValTok::Ident(s)) if s.eq_ignore_ascii_case("important")
            );
            let prev_is_bang = matches!(vals.get(vals.len() - 2), Some(ValTok::Delim('!')));
            if last_is_important && prev_is_bang {
                important = true;
                vals.truncate(vals.len() - 2);
            }
        }

        if !vals.is_empty() {
            parse_property(&prop_name, &vals, important, &mut out);
        }
    }
    out
}

fn skip_to_semicolon(parser: &mut Parser<'_>) {
    loop {
        match parser.next() {
            Ok(Token::Semicolon) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

fn collect_value_tokens(parser: &mut Parser<'_>, out: &mut Vec<ValTok>, depth: usize) {
    while let Ok(t) = parser.next() {
        let tok = t.clone();
        match tok {
            Token::Semicolon => break,
            Token::Ident(s) => out.push(ValTok::Ident(s.to_string())),
            Token::QuotedString(s) => out.push(ValTok::Str(s.to_string())),
            Token::IDHash(s) | Token::Hash(s) => out.push(ValTok::Hash(s.to_string())),
            Token::Number { value, .. } => out.push(ValTok::Number(value)),
            Token::Percentage { unit_value, .. } => out.push(ValTok::Percentage(unit_value)),
            Token::Dimension { value, unit, .. } => {
                out.push(ValTok::Dimension(value, unit.to_ascii_lowercase()))
            }
            Token::Delim(c) => out.push(ValTok::Delim(c)),
            Token::Comma => out.push(ValTok::Comma),
            Token::Function(name) if depth < MAX_STYLE_NESTING => {
                let fn_name = name.to_ascii_lowercase();
                let mut args = Vec::new();
                let _ = parser.parse_nested_block(|nested| {
                    collect_value_tokens(nested, &mut args, depth + 1);
                    Ok::<(), cssparser::ParseError<()>>(())
                });
                out.push(ValTok::Function(fn_name, args));
            }
            _ => {}
        }
    }
}

fn parse_property(name: &str, vals: &[ValTok], important: bool, out: &mut Vec<Declaration>) {
    let mut push = |property: Property| {
        out.push(Declaration {
            property,
            important,
        });
    };

    match name {
        "font-size" => {
            if let Some(fs) = parse_font_size(&vals[0]) {
                push(Property::FontSize(fs));
            }
        }
        "font-weight" => {
            if let Some(fw) = parse_font_weight(&vals[0]) {
                push(Property::FontWeight(fw));
            }
        }
        "font-style" => {
            if let ValTok::Ident(s) = &vals[0] {
                match s.to_ascii_lowercase().as_str() {
                    "italic" | "oblique" => push(Property::FontStyle(FontStyle::Italic)),
                    "normal" => push(Property::FontStyle(FontStyle::Normal)),
                    _ => {}
                }
            }
        }
        "font-family" => {
            if let Some(ff) = parse_font_family(vals) {
                push(Property::FontFamily(ff));
            }
        }
        "text-align" => {
            if let ValTok::Ident(s) = &vals[0] {
                match s.to_ascii_lowercase().as_str() {
                    "left" | "start" => push(Property::TextAlign(TextAlign::Left)),
                    "right" | "end" => push(Property::TextAlign(TextAlign::Right)),
                    "center" => push(Property::TextAlign(TextAlign::Center)),
                    "justify" => push(Property::TextAlign(TextAlign::Justify)),
                    _ => {}
                }
            }
        }
        "text-indent" => {
            if let Some(len) = parse_length(&vals[0]) {
                push(Property::TextIndent(len));
            }
        }
        "line-height" => {
            if let Some(lh) = parse_line_height(&vals[0]) {
                push(Property::LineHeight(lh));
            }
        }
        "margin-top" => {
            if let Some(len) = parse_length_or_auto(&vals[0]) {
                push(Property::MarginTop(len));
            }
        }
        "margin-bottom" => {
            if let Some(len) = parse_length_or_auto(&vals[0]) {
                push(Property::MarginBottom(len));
            }
        }
        "margin-left" => {
            if let Some(len) = parse_length_or_auto(&vals[0]) {
                push(Property::MarginLeft(len));
            }
        }
        "margin-right" => {
            if let Some(len) = parse_length_or_auto(&vals[0]) {
                push(Property::MarginRight(len));
            }
        }
        "margin" => {
            if let Some((t, r, b, l)) = parse_box_shorthand(vals, true) {
                push(Property::MarginTop(t));
                push(Property::MarginRight(r));
                push(Property::MarginBottom(b));
                push(Property::MarginLeft(l));
            }
        }
        "padding-top" => {
            if let Some(len) = parse_length(&vals[0]) {
                push(Property::PaddingTop(len));
            }
        }
        "padding-bottom" => {
            if let Some(len) = parse_length(&vals[0]) {
                push(Property::PaddingBottom(len));
            }
        }
        "padding-left" => {
            if let Some(len) = parse_length(&vals[0]) {
                push(Property::PaddingLeft(len));
            }
        }
        "padding-right" => {
            if let Some(len) = parse_length(&vals[0]) {
                push(Property::PaddingRight(len));
            }
        }
        "padding" => {
            if let Some((t, r, b, l)) = parse_box_shorthand(vals, false) {
                push(Property::PaddingTop(t));
                push(Property::PaddingRight(r));
                push(Property::PaddingBottom(b));
                push(Property::PaddingLeft(l));
            }
        }
        "display" => {
            if let ValTok::Ident(s) = &vals[0] {
                let d = match s.to_ascii_lowercase().as_str() {
                    "none" => Some(Display::None),
                    "block" => Some(Display::Block),
                    "inline" => Some(Display::Inline),
                    "inline-block" => Some(Display::InlineBlock),
                    "list-item" => Some(Display::ListItem),
                    "table" => Some(Display::Table),
                    "table-row" => Some(Display::TableRow),
                    "table-cell" => Some(Display::TableCell),
                    _ => None,
                };
                if let Some(d) = d {
                    push(Property::Display(d));
                }
            }
        }
        "float" | "position" => {
            if let ValTok::Ident(s) = &vals[0] {
                if ["left", "right", "absolute", "fixed"].iter().any(|v| s.eq_ignore_ascii_case(v)) {
                    push(Property::Floating);
                }
            }
        }
        "color" => {
            if let Some(c) = parse_color(&vals[0]) {
                push(Property::Color(c));
            }
        }
        "background-color" | "background" => {
            for tok in vals {
                if let Some(c) = parse_color(tok) {
                    push(Property::BackgroundColor(c));
                    break;
                }
            }
        }
        "page-break-before" | "break-before" => {
            if let Some(b) = parse_break_behavior(&vals[0]) {
                push(Property::BreakBefore(b));
            }
        }
        "page-break-after" | "break-after" => {
            if let Some(b) = parse_break_behavior(&vals[0]) {
                push(Property::BreakAfter(b));
            }
        }
        "page-break-inside" | "break-inside" => {
            if let ValTok::Ident(s) = &vals[0] {
                match s.to_ascii_lowercase().as_str() {
                    "avoid" | "avoid-page" | "avoid-column" => push(Property::BreakInsideAvoid(true)),
                    "auto" => push(Property::BreakInsideAvoid(false)),
                    _ => {}
                }
            }
        }
        "orphans" => {
            if let ValTok::Number(n) = vals[0] {
                push(Property::Orphans(n.round().clamp(1.0, 10.0) as u8));
            }
        }
        "widows" => {
            if let ValTok::Number(n) = vals[0] {
                push(Property::Widows(n.round().clamp(1.0, 10.0) as u8));
            }
        }
        "text-decoration" | "text-decoration-line" => {
            let mut saw_none = false;
            let mut saw_underline = false;
            let mut saw_strike = false;
            for v in vals {
                if let ValTok::Ident(s) = v {
                    match s.to_ascii_lowercase().as_str() {
                        "none" => saw_none = true,
                        "underline" => saw_underline = true,
                        "line-through" => saw_strike = true,
                        _ => {}
                    }
                }
            }
            if saw_none {
                push(Property::Underline(false));
                push(Property::Strikethrough(false));
            } else {
                if saw_underline {
                    push(Property::Underline(true));
                }
                if saw_strike {
                    push(Property::Strikethrough(true));
                }
            }
        }
        "vertical-align" => {
            if let ValTok::Ident(s) = &vals[0] {
                match s.to_ascii_lowercase().as_str() {
                    "super" => {
                        push(Property::Superscript(true));
                        push(Property::Subscript(false));
                    }
                    "sub" => {
                        push(Property::Subscript(true));
                        push(Property::Superscript(false));
                    }
                    "baseline" => {
                        push(Property::Superscript(false));
                        push(Property::Subscript(false));
                    }
                    _ => {}
                }
            }
        }
        "white-space" => {
            if let ValTok::Ident(s) = &vals[0] {
                match s.to_ascii_lowercase().as_str() {
                    "normal" => push(Property::WhiteSpace(WhiteSpace::Normal)),
                    "pre" => push(Property::WhiteSpace(WhiteSpace::Pre)),
                    "pre-wrap" => push(Property::WhiteSpace(WhiteSpace::PreWrap)),
                    "nowrap" => push(Property::WhiteSpace(WhiteSpace::NoWrap)),
                    _ => {}
                }
            }
        }
        "list-style" | "list-style-type" => {
            let mut words = vals.iter().filter_map(|v| match v {
                ValTok::Ident(s) => Some(s.to_ascii_lowercase()),
                _ => None,
            });
            if words.clone().any(|w| w == "inherit" || w == "unset") {
                return; // It is inherited anyway.
            }
            // `none` can also mean that there is no picture instead of the marker.
            let has_kind = words.clone().any(|w| !matches!(w.as_str(), "none" | "inside" | "outside"));
            let has_none = words.any(|w| w == "none");
            push(Property::ListMarkers(has_kind || !has_none));
        }
        _ => {}
    }
}

fn parse_length(tok: &ValTok) -> Option<CssLength> {
    match tok {
        ValTok::Number(n) if *n == 0.0 => Some(CssLength::Zero),
        ValTok::Percentage(p) => Some(CssLength::Percent(*p)),
        ValTok::Dimension(v, unit) => match unit.as_str() {
            "em" => Some(CssLength::Em(*v)),
            "rem" => Some(CssLength::Rem(*v)),
            "px" => Some(CssLength::Px(*v)),
            "pt" => Some(CssLength::Pt(*v)),
            _ => None,
        },
        _ => None,
    }
}

fn parse_length_or_auto(tok: &ValTok) -> Option<CssLength> {
    if let ValTok::Ident(s) = tok {
        if s.eq_ignore_ascii_case("auto") {
            return Some(CssLength::Zero);
        }
    }
    parse_length(tok)
}

fn parse_box_shorthand(
    vals: &[ValTok],
    allow_auto: bool,
) -> Option<(CssLength, CssLength, CssLength, CssLength)> {
    let mut parsed = Vec::with_capacity(vals.len().min(4));
    for v in vals.iter().take(4) {
        let len = if allow_auto {
            parse_length_or_auto(v)?
        } else {
            parse_length(v)?
        };
        parsed.push(len);
    }
    match parsed.len() {
        1 => Some((parsed[0], parsed[0], parsed[0], parsed[0])),
        2 => Some((parsed[0], parsed[1], parsed[0], parsed[1])),
        3 => Some((parsed[0], parsed[1], parsed[2], parsed[1])),
        4 => Some((parsed[0], parsed[1], parsed[2], parsed[3])),
        _ => None,
    }
}

fn parse_font_size(tok: &ValTok) -> Option<FontSizeValue> {
    match tok {
        ValTok::Percentage(p) => Some(FontSizeValue::Percent(*p)),
        ValTok::Dimension(v, unit) => match unit.as_str() {
            "em" => Some(FontSizeValue::Em(*v)),
            "rem" => Some(FontSizeValue::Rem(*v)),
            "px" => Some(FontSizeValue::Px(*v)),
            "pt" => Some(FontSizeValue::Pt(*v)),
            _ => None,
        },
        ValTok::Ident(s) => match s.to_ascii_lowercase().as_str() {
            "xx-small" => Some(FontSizeValue::AbsoluteEm(0.6)),
            "x-small" => Some(FontSizeValue::AbsoluteEm(0.75)),
            "small" => Some(FontSizeValue::AbsoluteEm(0.89)),
            "medium" => Some(FontSizeValue::AbsoluteEm(1.0)),
            "large" => Some(FontSizeValue::AbsoluteEm(1.2)),
            "x-large" => Some(FontSizeValue::AbsoluteEm(1.5)),
            "xx-large" => Some(FontSizeValue::AbsoluteEm(2.0)),
            "smaller" => Some(FontSizeValue::Relative(0.85)),
            "larger" => Some(FontSizeValue::Relative(1.2)),
            _ => None,
        },
        _ => None,
    }
}

fn parse_font_weight(tok: &ValTok) -> Option<FontWeight> {
    match tok {
        ValTok::Ident(s) => match s.to_ascii_lowercase().as_str() {
            "bold" | "bolder" => Some(FontWeight::Bold),
            "normal" | "lighter" => Some(FontWeight::Normal),
            _ => None,
        },
        ValTok::Number(n) => {
            if *n >= 600.0 {
                Some(FontWeight::Bold)
            } else {
                Some(FontWeight::Normal)
            }
        }
        _ => None,
    }
}

fn parse_font_family(vals: &[ValTok]) -> Option<FontFamily> {
    let mut custom: Option<String> = None;
    for group in vals.split(|t| matches!(t, ValTok::Comma)) {
        let mut parts = Vec::new();
        for tok in group {
            match tok {
                ValTok::Ident(s) | ValTok::Str(s) => parts.push(s.as_str()),
                _ => {}
            }
        }
        if parts.is_empty() {
            continue;
        }
        let joined = parts.join(" ");
        let lower = joined.to_ascii_lowercase();
        if lower.contains("mono") || lower.contains("courier") || lower.contains("consolas") {
            return Some(FontFamily::Monospace);
        }
        if lower == "sans-serif"
            || lower.contains("helvetica")
            || lower.contains("arial")
            || lower.contains("inter")
        {
            return Some(FontFamily::SansSerif);
        }
        if lower == "serif"
            || lower.contains("georgia")
            || lower.contains("times")
            || lower.contains("garamond")
            || lower.contains("palatino")
        {
            return Some(FontFamily::Serif);
        }
        if custom.is_none() && joined.len() <= MAX_FONT_NAME_BYTES {
            custom = Some(joined);
        }
    }
    custom.map(FontFamily::Custom)
}

fn parse_line_height(tok: &ValTok) -> Option<LineHeightValue> {
    match tok {
        ValTok::Ident(s) if s.eq_ignore_ascii_case("normal") => Some(LineHeightValue::Normal),
        ValTok::Number(n) => Some(LineHeightValue::Number(*n)),
        ValTok::Percentage(p) => Some(LineHeightValue::Percent(*p)),
        _ => parse_length(tok).map(LineHeightValue::Length),
    }
}

fn parse_break_behavior(tok: &ValTok) -> Option<BreakBehavior> {
    if let ValTok::Ident(s) = tok {
        match s.to_ascii_lowercase().as_str() {
            "always" | "page" | "left" | "right" => Some(BreakBehavior::Always),
            "avoid" | "avoid-page" | "avoid-column" => Some(BreakBehavior::Avoid),
            "auto" => Some(BreakBehavior::Auto),
            _ => None,
        }
    } else {
        None
    }
}

fn parse_color(tok: &ValTok) -> Option<Option<Color>> {
    match tok {
        ValTok::Hash(hex) => parse_hex_color(hex).map(Some),
        ValTok::Ident(name) => match name.to_ascii_lowercase().as_str() {
            "transparent" | "inherit" | "initial" | "currentcolor" => Some(None),
            "black" => Some(Some(Color::rgb(0, 0, 0))),
            "white" => Some(Some(Color::rgb(255, 255, 255))),
            "red" => Some(Some(Color::rgb(255, 0, 0))),
            "green" => Some(Some(Color::rgb(0, 128, 0))),
            "blue" => Some(Some(Color::rgb(0, 0, 255))),
            "gray" | "grey" => Some(Some(Color::rgb(128, 128, 128))),
            "darkgray" | "darkgrey" => Some(Some(Color::rgb(169, 169, 169))),
            "lightgray" | "lightgrey" => Some(Some(Color::rgb(211, 211, 211))),
            "silver" => Some(Some(Color::rgb(192, 192, 192))),
            "navy" => Some(Some(Color::rgb(0, 0, 128))),
            "maroon" => Some(Some(Color::rgb(128, 0, 0))),
            "olive" => Some(Some(Color::rgb(128, 128, 0))),
            "teal" => Some(Some(Color::rgb(0, 128, 128))),
            "purple" => Some(Some(Color::rgb(128, 0, 128))),
            "yellow" => Some(Some(Color::rgb(255, 255, 0))),
            "orange" => Some(Some(Color::rgb(255, 165, 0))),
            "brown" => Some(Some(Color::rgb(165, 42, 42))),
            "ivory" => Some(Some(Color::rgb(255, 255, 240))),
            "linen" => Some(Some(Color::rgb(250, 240, 230))),
            "beige" => Some(Some(Color::rgb(245, 245, 220))),
            _ => None,
        },
        ValTok::Function(name, args) if name == "rgb" || name == "rgba" => {
            let nums: Vec<f32> = args
                .iter()
                .filter_map(|t| match t {
                    ValTok::Number(n) => Some(*n),
                    ValTok::Percentage(p) => Some(p * 255.0),
                    _ => None,
                })
                .collect();
            if nums.len() >= 3 {
                let r = nums[0].round().clamp(0.0, 255.0) as u8;
                let g = nums[1].round().clamp(0.0, 255.0) as u8;
                let b = nums[2].round().clamp(0.0, 255.0) as u8;
                let a = if nums.len() >= 4 {
                    let raw = nums[3];
                    if raw <= 1.0 {
                        (raw * 255.0).round().clamp(0.0, 255.0) as u8
                    } else {
                        raw.round().clamp(0.0, 255.0) as u8
                    }
                } else {
                    255
                };
                Some(Some(Color::rgba(r, g, b, a)))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn parse_hex_color(hex: &str) -> Option<Color> {
    let b = hex.as_bytes();
    match b.len() {
        3 => {
            let r = hex_digit(b[0])? * 17;
            let g = hex_digit(b[1])? * 17;
            let bl = hex_digit(b[2])? * 17;
            Some(Color::rgb(r, g, bl))
        }
        4 => {
            let r = hex_digit(b[0])? * 17;
            let g = hex_digit(b[1])? * 17;
            let bl = hex_digit(b[2])? * 17;
            let a = hex_digit(b[3])? * 17;
            Some(Color::rgba(r, g, bl, a))
        }
        6 => {
            let r = (hex_digit(b[0])? << 4) | hex_digit(b[1])?;
            let g = (hex_digit(b[2])? << 4) | hex_digit(b[3])?;
            let bl = (hex_digit(b[4])? << 4) | hex_digit(b[5])?;
            Some(Color::rgb(r, g, bl))
        }
        8 => {
            let r = (hex_digit(b[0])? << 4) | hex_digit(b[1])?;
            let g = (hex_digit(b[2])? << 4) | hex_digit(b[3])?;
            let bl = (hex_digit(b[4])? << 4) | hex_digit(b[5])?;
            let a = (hex_digit(b[6])? << 4) | hex_digit(b[7])?;
            Some(Color::rgba(r, g, bl, a))
        }
        _ => None,
    }
}

#[inline]
fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

struct IndexedRule<'a> {
    selector: &'a Selector,
    declarations: &'a [Declaration],
    source_order: u32,
}

/// Fast indexed CSS rule matcher keyed by subject selector (`id`, `class`, `tag`, `universal`).
pub struct CascadeIndex<'a> {
    rules: Vec<IndexedRule<'a>>,
    by_id: HashMap<&'a str, Vec<usize>>,
    by_class: HashMap<&'a str, Vec<usize>>,
    by_tag: HashMap<&'a str, Vec<usize>>,
    universal: Vec<usize>,
    /// Steps left before the remaining elements go without book styles.
    work_left: Cell<usize>,
}

impl<'a> CascadeIndex<'a> {
    /// Build a cascade index from an ordered list of stylesheets.
    pub fn from_stylesheets(sheets: &[&'a Stylesheet]) -> Self {
        let mut idx = Self {
            rules: Vec::new(),
            by_id: HashMap::new(),
            by_class: HashMap::new(),
            by_tag: HashMap::new(),
            universal: Vec::new(),
            work_left: Cell::new(MAX_STYLE_WORK),
        };

        let mut source_order: u32 = 0;
        for sheet in sheets {
            for rule in &sheet.rules {
                for sel in &rule.selectors {
                    let rule_idx = idx.rules.len();
                    let subject = sel.subject();
                    if let Some(ref id) = subject.id {
                        idx.by_id.entry(id.as_str()).or_default().push(rule_idx);
                    } else if let Some(first_cls) = subject.classes.first() {
                        idx.by_class
                            .entry(first_cls.as_str())
                            .or_default()
                            .push(rule_idx);
                    } else if let Some(ref tag) = subject.tag {
                        idx.by_tag.entry(tag.as_str()).or_default().push(rule_idx);
                    } else {
                        idx.universal.push(rule_idx);
                    }
                    idx.rules.push(IndexedRule {
                        selector: sel,
                        declarations: &rule.declarations,
                        source_order,
                    });
                    source_order = source_order.saturating_add(1);
                }
            }
        }
        idx
    }

    fn rule_matches(&self, rule: &IndexedRule<'_>, arena: &DomArena, node_id: NodeId) -> bool {
        let matches = self.work_left.get() > 0
            && rule.selector.matches(arena, node_id, &self.work_left);
        if matches {
            spend(&self.work_left, rule.declarations.len());
        }
        matches
    }

    /// Compute the resolved `(Display, ComputedBlockStyle, ComputedInlineStyle)` for an element.
    #[allow(clippy::too_many_arguments)]
    pub fn compute_style(
        &self,
        arena: &DomArena,
        node_id: NodeId,
        parent_block: &ComputedBlockStyle,
        parent_inline: &ComputedInlineStyle,
        reader_style: &ReaderStyle,
        is_heading_or_figure: bool,
        scratch: &mut Vec<usize>,
    ) -> (Display, ComputedBlockStyle, ComputedInlineStyle) {
        let NodeKind::Element(ref el) = arena.nodes[node_id].kind else {
            return (Display::Block, parent_block.clone(), parent_inline.clone());
        };

        // 1. Seed inherited properties from parent
        let mut block = ComputedBlockStyle {
            font_family: parent_block.font_family.clone(),
            font_size_em: parent_block.font_size_em,
            font_weight: parent_block.font_weight,
            font_style: parent_block.font_style,
            text_align: parent_block.text_align,
            text_indent_em: 0.0,
            line_height: parent_block.line_height,
            margin_top_em: 0.0,
            margin_bottom_em: 0.0,
            margin_left_em: 0.0,
            margin_right_em: 0.0,
            padding_top_em: 0.0,
            padding_bottom_em: 0.0,
            padding_left_em: 0.0,
            padding_right_em: 0.0,
            color: parent_block.color,
            background_color: None,
            break_before: BreakBehavior::Auto,
            break_after: BreakBehavior::Auto,
            break_inside_avoid: false,
            orphans: parent_block.orphans,
            widows: parent_block.widows,
            white_space: parent_block.white_space,
            list_markers: parent_block.list_markers,
            spacing: parent_block.spacing,
        };
        let mut inline = parent_inline.clone();
        inline.background_color = None;
        let mut display = default_display_for_tag(el.tag());

        // 2. Apply UA tag defaults
        apply_ua_defaults(el.tag(), reader_style.font_size_scale, &mut block, &mut inline);

        // 3. Collect candidate rules from index
        scratch.clear();
        if !self.rules.is_empty() && self.work_left.get() > 0 {
            if !self.by_id.is_empty() {
                if let Some(ref id) = el.id {
                    if let Some(list) = self.by_id.get(id.as_str()) {
                        scratch.extend_from_slice(list);
                    }
                }
            }
            if !self.by_class.is_empty() {
                for cls in &el.classes {
                    if let Some(list) = self.by_class.get(cls.as_str()) {
                        scratch.extend_from_slice(list);
                    }
                }
            }
            if !self.by_tag.is_empty() {
                if let Some(list) = self.by_tag.get(el.tag()) {
                    scratch.extend_from_slice(list);
                }
            }
            if !self.universal.is_empty() {
                scratch.extend_from_slice(&self.universal);
            }
        }

        let style_attr = el
            .attr("style")
            .filter(|style| style.len() <= MAX_INLINE_STYLE_BYTES);

        if !scratch.is_empty() || style_attr.is_some() {
            let parent_font_size = parent_block.font_size_em;
            let parent_inline_font_size = parent_inline.font_size_em;

            // Fast-path: single candidate stylesheet rule and no inline style="".
            if style_attr.is_none() && scratch.len() == 1 {
                let rule = &self.rules[scratch[0]];
                if self.rule_matches(rule, arena, node_id) {
                    let has_important = rule.declarations.iter().any(|d| d.important);
                    if !has_important {
                        for decl in rule.declarations {
                            apply_property(
                                &decl.property,
                                parent_font_size,
                                parent_inline_font_size,
                                reader_style.font_size_scale,
                                &mut display,
                                &mut block,
                                &mut inline,
                            );
                        }
                    } else {
                        for decl in rule.declarations.iter().filter(|d| !d.important) {
                            apply_property(
                                &decl.property,
                                parent_font_size,
                                parent_inline_font_size,
                                reader_style.font_size_scale,
                                &mut display,
                                &mut block,
                                &mut inline,
                            );
                        }
                        for decl in rule.declarations.iter().filter(|d| d.important) {
                            apply_property(
                                &decl.property,
                                parent_font_size,
                                parent_inline_font_size,
                                reader_style.font_size_scale,
                                &mut display,
                                &mut block,
                                &mut inline,
                            );
                        }
                    }
                }
            } else {
                // Inline style declarations
                let inline_decls = style_attr
                    .map(parse_inline_declarations)
                    .unwrap_or_default();

                // Collect all matched declarations with cascade sort key:
                // (important, origin, specificity, source_order, decl_idx)
                // origin: 1 = author stylesheet, 2 = inline style=""
                type CascadeKey = (bool, u8, Specificity, u32, usize);
                let mut matched: Vec<(CascadeKey, &Declaration)> = Vec::new();
                for &rule_idx in scratch.iter() {
                    let rule = &self.rules[rule_idx];
                    if self.rule_matches(rule, arena, node_id) {
                        for (di, decl) in rule.declarations.iter().enumerate() {
                            matched.push((
                                (
                                    decl.important,
                                    1,
                                    rule.selector.specificity,
                                    rule.source_order,
                                    di,
                                ),
                                decl,
                            ));
                        }
                    }
                }
                for (di, decl) in inline_decls.iter().enumerate() {
                    matched.push((
                        (decl.important, 2, Specificity(0, 0, 0), u32::MAX, di),
                        decl,
                    ));
                }

                if matched.len() > 1 {
                    matched.sort_by_key(|(key, _)| *key);
                }

                for (_, decl) in matched {
                    apply_property(
                        &decl.property,
                        parent_font_size,
                        parent_inline_font_size,
                        reader_style.font_size_scale,
                        &mut display,
                        &mut block,
                        &mut inline,
                    );
                }
            }
        }

        // Many books put these on the baseline and then shift them, which is not understood.
        match el.tag() {
            "sup" => inline.superscript = !inline.subscript,
            "sub" => inline.subscript = !inline.superscript,
            _ => {}
        }

        // Clamp font sizes and line height to sane bounds
        block.font_size_em = block.font_size_em.clamp(0.4, 4.0);
        inline.font_size_em = inline.font_size_em.clamp(0.4, 4.0);
        block.line_height = block.line_height.clamp(1.0, 3.0);
        block.text_indent_em = block.text_indent_em.clamp(-4.0, 8.0);
        block.margin_top_em *= reader_style.margin_scale;
        block.margin_bottom_em *= reader_style.margin_scale;
        block.margin_left_em *= reader_style.margin_scale;
        block.margin_right_em *= reader_style.margin_scale;

        // Apply ReaderStyle force_override when requested
        if reader_style.force_override {
            if let Some(ref ff) = reader_style.font_family {
                if !matches!(block.font_family, FontFamily::Monospace) {
                    block.font_family = ff.clone();
                }
                if !inline.is_code && !matches!(inline.font_family, FontFamily::Monospace) {
                    inline.font_family = ff.clone();
                }
            }
            if let Some(lh) = reader_style.line_height {
                block.line_height = lh.clamp(1.0, 3.0);
            }
            if let Some(align) = reader_style.text_align {
                // What the book sets apart, such as a dedication, keeps its place.
                let is_text = matches!(block.text_align, TextAlign::Left | TextAlign::Justify);
                if is_text {
                    // Headings, figures and hanging-indented verse lines are never spread out.
                    let is_hanging = block.text_indent_em < -0.05;
                    block.text_align =
                        if (is_heading_or_figure || is_hanging) && align == TextAlign::Justify {
                            TextAlign::Left
                        } else {
                            align
                        };
                }
            }
            if let Some(c) = reader_style.text_color {
                block.color = Some(c);
                inline.color = Some(c);
            }
            if let Some(bg) = reader_style.background_color {
                if block.background_color.is_some() {
                    block.background_color = Some(bg);
                }
            }
        }

        (display, block, inline)
    }
}

/// Construct the root `ComputedBlockStyle` seeded with `ReaderStyle` defaults.
pub fn root_block_style(reader_style: &ReaderStyle) -> ComputedBlockStyle {
    let mut style = ComputedBlockStyle {
        font_size_em: reader_style.font_size_scale.clamp(0.4, 4.0),
        spacing: reader_style.spacing,
        ..ComputedBlockStyle::default()
    };
    if let Some(ref ff) = reader_style.font_family {
        style.font_family = ff.clone();
    }
    if let Some(lh) = reader_style.line_height {
        style.line_height = lh.clamp(1.0, 3.0);
    }
    if let Some(align) = reader_style.text_align {
        style.text_align = align;
    }
    if let Some(c) = reader_style.text_color {
        style.color = Some(c);
    }
    if let Some(bg) = reader_style.background_color {
        style.background_color = Some(bg);
    }
    style
}

fn default_display_for_tag(tag: &str) -> Display {
    match tag {
        "li" => Display::ListItem,
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "img" | "svg" => Display::Inline,
        _ if is_block_tag(tag) => Display::Block,
        _ => Display::Inline,
    }
}

fn apply_ua_defaults(
    tag: &str,
    font_size_scale: f32,
    block: &mut ComputedBlockStyle,
    inline: &mut ComputedInlineStyle,
) {
    match tag {
        "h1" => apply_heading_ua(block, inline, 1.8 * font_size_scale),
        "h2" => apply_heading_ua(block, inline, 1.45 * font_size_scale),
        "h3" => apply_heading_ua(block, inline, 1.25 * font_size_scale),
        "h4" => apply_heading_ua(block, inline, 1.1 * font_size_scale),
        "h5" => apply_heading_ua(block, inline, 1.0 * font_size_scale),
        "h6" => apply_heading_ua(block, inline, 0.9 * font_size_scale),
        "p" => {
            block.margin_top_em = 0.0;
            block.margin_bottom_em = 0.6;
            block.orphans = 2;
            block.widows = 2;
        }
        "blockquote" => {
            block.margin_top_em = 0.8;
            block.margin_bottom_em = 0.8;
            block.margin_left_em = 1.5;
            block.margin_right_em = 1.5;
            block.font_style = FontStyle::Italic;
            inline.font_style = FontStyle::Italic;
        }
        "pre" => {
            block.font_family = FontFamily::Monospace;
            block.font_size_em = 0.88 * font_size_scale;
            block.white_space = WhiteSpace::Pre;
            block.margin_top_em = 0.6;
            block.margin_bottom_em = 0.6;
            inline.font_family = FontFamily::Monospace;
            inline.font_size_em = 0.88 * font_size_scale;
            inline.is_code = true;
        }
        "ul" | "ol" => {
            block.margin_top_em = 0.5;
            block.margin_bottom_em = 0.5;
            block.margin_left_em = 1.5;
        }
        "figure" | "tr" | "img" => {
            block.break_inside_avoid = true;
        }
        "hr" => {
            block.margin_top_em = 0.8;
            block.margin_bottom_em = 0.8;
        }
        "th" => {
            block.font_weight = FontWeight::Bold;
            inline.font_weight = FontWeight::Bold;
        }
        "strong" | "b" => {
            block.font_weight = FontWeight::Bold;
            inline.font_weight = FontWeight::Bold;
        }
        "em" | "i" | "cite" | "dfn" | "var" => {
            block.font_style = FontStyle::Italic;
            inline.font_style = FontStyle::Italic;
        }
        "u" => {
            inline.underline = true;
        }
        "s" | "del" | "strike" => {
            inline.strikethrough = true;
        }
        "code" | "kbd" | "samp" | "tt" => {
            inline.font_family = FontFamily::Monospace;
            inline.font_size_em *= 0.9;
            inline.is_code = true;
        }
        "sup" => {
            (inline.superscript, inline.subscript) = (true, false);
            inline.font_size_em *= 0.75;
        }
        "sub" => {
            (inline.superscript, inline.subscript) = (false, true);
            inline.font_size_em *= 0.75;
        }
        "small" => {
            inline.font_size_em *= 0.85;
        }
        "a" => {
            inline.underline = true;
        }
        _ => {}
    }
}

fn apply_heading_ua(block: &mut ComputedBlockStyle, inline: &mut ComputedInlineStyle, size: f32) {
    block.font_size_em = size;
    block.font_weight = FontWeight::Bold;
    block.margin_top_em = 1.0;
    block.margin_bottom_em = 0.5;
    block.break_after = BreakBehavior::Avoid;
    block.break_inside_avoid = true;
    inline.font_size_em = size;
    inline.font_weight = FontWeight::Bold;
}

fn apply_property(
    prop: &Property,
    parent_font_size: f32,
    parent_inline_font_size: f32,
    font_size_scale: f32,
    display: &mut Display,
    block: &mut ComputedBlockStyle,
    inline: &mut ComputedInlineStyle,
) {
    match prop {
        Property::FontSize(fs) => {
            let resolve = |parent: f32| match *fs {
                FontSizeValue::Em(v) => parent * v,
                FontSizeValue::Rem(v) => v * font_size_scale,
                FontSizeValue::Px(v) => (v / 16.0) * font_size_scale,
                FontSizeValue::Pt(v) => (v / 12.0) * font_size_scale,
                FontSizeValue::Percent(v) => parent * v,
                FontSizeValue::AbsoluteEm(v) => v * font_size_scale,
                FontSizeValue::Relative(factor) => parent * factor,
            };
            block.font_size_em = resolve(parent_font_size);
            inline.font_size_em = resolve(parent_inline_font_size);
        }
        Property::FontWeight(w) => {
            block.font_weight = *w;
            inline.font_weight = *w;
        }
        Property::FontStyle(s) => {
            block.font_style = *s;
            inline.font_style = *s;
        }
        Property::FontFamily(ff) => {
            block.font_family = ff.clone();
            inline.font_family = ff.clone();
            if matches!(ff, FontFamily::Monospace) {
                inline.is_code = true;
            }
        }
        Property::TextAlign(a) => block.text_align = *a,
        Property::TextIndent(len) => block.text_indent_em = len.to_em(block.font_size_em),
        Property::LineHeight(lh) => {
            block.line_height = match *lh {
                LineHeightValue::Normal => 1.45,
                LineHeightValue::Number(n) => n,
                LineHeightValue::Percent(p) => p,
                LineHeightValue::Length(l) => l.to_em(block.font_size_em),
            };
        }
        Property::MarginTop(l) => block.margin_top_em = l.to_em(block.font_size_em),
        Property::MarginBottom(l) => block.margin_bottom_em = l.to_em(block.font_size_em),
        Property::MarginLeft(l) => block.margin_left_em = l.to_em(block.font_size_em),
        Property::MarginRight(l) => block.margin_right_em = l.to_em(block.font_size_em),
        Property::PaddingTop(l) => block.padding_top_em = l.to_em(block.font_size_em),
        Property::PaddingBottom(l) => block.padding_bottom_em = l.to_em(block.font_size_em),
        Property::PaddingLeft(l) => block.padding_left_em = l.to_em(block.font_size_em),
        Property::PaddingRight(l) => block.padding_right_em = l.to_em(block.font_size_em),
        Property::Display(d) => {
            if *display != Display::Floating || *d == Display::None {
                *display = *d;
            }
        }
        Property::Floating => {
            if *display != Display::None {
                *display = Display::Floating;
            }
        }
        Property::Color(c) => {
            block.color = *c;
            inline.color = *c;
        }
        Property::BackgroundColor(c) => {
            block.background_color = *c;
            inline.background_color = *c;
        }
        Property::BreakBefore(b) => block.break_before = *b,
        Property::BreakAfter(b) => block.break_after = *b,
        Property::BreakInsideAvoid(v) => block.break_inside_avoid = *v,
        Property::Orphans(v) => block.orphans = *v,
        Property::Widows(v) => block.widows = *v,
        Property::Underline(v) => inline.underline = *v,
        Property::Strikethrough(v) => inline.strikethrough = *v,
        Property::Superscript(v) => inline.superscript = *v,
        Property::Subscript(v) => inline.subscript = *v,
        Property::WhiteSpace(ws) => block.white_space = *ws,
        Property::ListMarkers(shown) => block.list_markers = *shown,
    }
}
