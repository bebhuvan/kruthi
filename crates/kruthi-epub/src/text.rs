//! Tolerant text decoding and markup repair for the sloppy files found in real books.
//!
//! Well-formed input always takes the strict path; everything here is a fallback.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use encoding_rs::{Encoding, REPLACEMENT, UTF_16BE, UTF_16LE, UTF_8, WINDOWS_1252};
use html5ever::data::NAMED_ENTITIES;

use crate::error::EpubError;
use crate::limits::{check_attributes, check_namespaces};

/// Longest character reference considered, excluding the leading `&`.
const MAX_REFERENCE_LEN: usize = 34;

/// How many leading bytes are searched for a declared encoding.
const ENCODING_SNIFF_BYTES: usize = 1024;

/// Starts text in which nothing is markup.
const CDATA: &str = "<![CDATA[";

/// HTML elements that never have content, so `<br/>` needs no closing tag.
const VOID_TAGS: [&str; 14] = [
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

/// HTML elements whose content is literal text, where `<b/>` is not markup.
const RAW_TEXT_TAGS: [&str; 8] = [
    "iframe", "noembed", "noframes", "script", "style", "textarea", "title", "xmp",
];

/// Decode XML, XHTML, or CSS bytes to a string without ever failing.
///
/// Order: byte order mark, UTF-16 without a mark, valid UTF-8, the declared
/// encoding, then a guess between damaged UTF-8 and Windows-1252. A file that
/// declares UTF-8 and mostly is UTF-8 counts as damaged UTF-8 whatever else it says.
pub fn decode_text(bytes: Vec<u8>) -> String {
    if let Some((encoding, bom_len)) = Encoding::for_bom(&bytes) {
        return encoding
            .decode_without_bom_handling(&bytes[bom_len..])
            .0
            .into_owned();
    }
    match bytes.get(..4) {
        // No text file starts with NUL-interleaved ASCII unless it is UTF-16.
        Some([1..=0x7F, 0, 1..=0x7F, 0]) => return UTF_16LE.decode(&bytes).0.into_owned(),
        Some([0, 1..=0x7F, 0, 1..=0x7F]) => return UTF_16BE.decode(&bytes).0.into_owned(),
        _ => {}
    }

    let bytes = match String::from_utf8(bytes) {
        Ok(text) => return text,
        Err(err) => err.into_bytes(),
    };
    let as_utf8 = String::from_utf8_lossy(&bytes);
    // Damaged UTF-8 still has mostly intact characters, while Windows-1252 text only
    // looks like UTF-8 by accident, for example in `É”`.
    let damaged = as_utf8.matches(char::REPLACEMENT_CHARACTER).count();
    let intact = as_utf8.chars().filter(|c| !c.is_ascii()).count() - damaged;
    let looks_like_utf8 = intact > damaged;

    let declared = declared_encodings(&bytes);
    let says_utf8 = declared.first() == Some(&UTF_8);
    // `REPLACEMENT` stands for obsolete encodings and would erase the whole text, and
    // a readable declaration proves that the bytes are not UTF-16.
    let unusable = [UTF_8, UTF_16LE, UTF_16BE, REPLACEMENT];
    let usable = declared.into_iter().find(|enc| !unusable.contains(enc));
    if let Some(encoding) = usable.filter(|_| !(says_utf8 && looks_like_utf8)) {
        return encoding.decode(&bytes).0.into_owned();
    }
    if looks_like_utf8 {
        return as_utf8.into_owned();
    }
    WINDOWS_1252.decode(&bytes).0.into_owned()
}

/// Encodings named by `encoding="..."`, `charset=...`, or `@charset "..."` near the
/// start, in order of appearance.
fn declared_encodings(bytes: &[u8]) -> Vec<&'static Encoding> {
    let head = &bytes[..bytes.len().min(ENCODING_SNIFF_BYTES)];
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    let mut keys: Vec<(usize, &str)> = head
        .match_indices("encoding")
        .chain(head.match_indices("charset"))
        // Skip longer names such as `data-encoding`.
        .filter(|(at, _)| {
            !head[..*at].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_'))
        })
        .collect();
    keys.sort_unstable();
    keys.into_iter()
        .filter_map(|(at, key)| {
            let after = head[at + key.len()..].trim_start();
            let value = match after.strip_prefix('=') {
                Some(value) => value.trim_start(),
                None if head[..at].ends_with('@') => after,
                None => return None,
            };
            let label = value
                .trim_start_matches(['"', '\''])
                .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.')))
                .next()?;
            Encoding::for_label(label.as_bytes())
        })
        .collect()
}

/// Result of [`with_xml`]: the value and whether broken markup had to be repaired.
pub struct Parsed<T> {
    pub value: T,
    pub repaired: bool,
}

/// Parse `xml` strictly and hand it to `read`; if it is not well-formed, repair it and retry.
///
/// Document type declarations are always dropped rather than processed, so entity
/// expansion attacks stay impossible; a declaration alone does not count as damage.
/// When repair does not help either, the original parse error is returned because
/// it describes the actual defect.
pub fn with_xml<T>(
    path: &str,
    xml: &str,
    read: impl Fn(&roxmltree::Document<'_>) -> Result<T, EpubError>,
) -> Result<Parsed<T>, EpubError> {
    check_attributes(xml)?;
    check_namespaces(xml)?;
    let without_doctype;
    let strict = match roxmltree::Document::parse(xml) {
        Err(roxmltree::Error::DtdDetected) => {
            without_doctype = remove_doctype(xml);
            roxmltree::Document::parse(&without_doctype)
        }
        other => other,
    };
    let strict_err = match strict {
        Ok(doc) => {
            return Ok(Parsed {
                value: read(&doc)?,
                repaired: false,
            })
        }
        Err(err) => err,
    };

    let fixed = repair_xml(xml);
    // The repair can read tags differently, and find attributes the check did not see.
    check_attributes(&fixed)?;
    if let Ok(doc) = roxmltree::Document::parse(&fixed) {
        if let Ok(value) = read(&doc) {
            return Ok(Parsed {
                value,
                repaired: true,
            });
        }
    }
    Err(EpubError::XmlParse {
        path: path.to_string(),
        message: strict_err.to_string(),
    })
}

/// Remove the document type declaration from the prolog.
fn remove_doctype(xml: &str) -> String {
    let mut i = 0;
    while let Some(offset) = xml[i..].find('<') {
        let at = i + offset;
        let Some(len) = skip_non_element(&xml[at..]) else {
            break;
        };
        i = at + len;
        if xml[at..].starts_with("<!DOCTYPE") {
            return format!("{}{}", &xml[..at], &xml[i..]);
        }
    }
    xml.to_string()
}

/// The two markup dialects differ in what counts as a tag.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    /// Names start with an ASCII letter, and `<a href=x/>` has the value `x/`.
    Html,
    /// Names may start with any letter, and `/>` always closes the element.
    Xml,
}

/// A start tag's source range and its name.
struct StartTag<'a> {
    name: &'a str,
    /// Everything between the name and the closing `>` or `/>`.
    attrs: &'a str,
    self_closing: bool,
    /// Byte offset just past `>`.
    end: usize,
}

/// Read the start tag at `text[at]` (which must be `<`).
///
/// Returns `None` when this is not a start tag, and `Some(Err(()))` when it is
/// never closed. An unquoted `<` inside means the first one was stray text; stopping
/// there also keeps repeated calls linear in the input size.
fn read_start_tag(
    text: &str,
    at: usize,
    dialect: Dialect,
) -> Option<Result<StartTag<'_>, ()>> {
    let bytes = text.as_bytes();
    let name_start = at + 1;
    let first = *bytes.get(name_start)?;
    let xml_only = dialect == Dialect::Xml && (first == b'_' || first >= 0x80);
    if !(first.is_ascii_alphabetic() || xml_only) {
        return None;
    }
    let mut i = name_start;
    while i < bytes.len() && is_name_byte(bytes[i]) {
        i += 1;
    }
    let name = &text[name_start..i];
    let attrs_start = i;

    let mut quote: Option<u8> = None;
    // True while inside an unquoted value, where a trailing `/` belongs to the value.
    let mut bare_value = false;
    let mut after_equals = false;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else {
            match b {
                b'<' => return None,
                b'>' => {
                    let self_closing = !bare_value && i > attrs_start && bytes[i - 1] == b'/';
                    let attrs_end = if self_closing { i - 1 } else { i };
                    return Some(Ok(StartTag {
                        name,
                        attrs: &text[attrs_start..attrs_end],
                        self_closing,
                        end: i + 1,
                    }));
                }
                b'"' | b'\'' if after_equals => {
                    quote = Some(b);
                    after_equals = false;
                }
                b'=' if !bare_value => after_equals = true,
                _ if b.is_ascii_whitespace() => bare_value = false,
                _ if after_equals => {
                    bare_value = dialect == Dialect::Html;
                    after_equals = false;
                }
                _ => {}
            }
        }
        i += 1;
    }
    Some(Err(()))
}

#[inline]
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b':') || b >= 0x80
}

/// Length of the comment, CDATA section, declaration, or processing instruction at
/// the start of `rest`, or `None` if it is something else.
/// An unterminated construct extends to the end of the input.
fn skip_non_element(rest: &str) -> Option<usize> {
    let until = |open: usize, close: &str| {
        rest[open..]
            .find(close)
            .map_or(rest.len(), |p| open + p + close.len())
    };
    if rest.starts_with("<!--") {
        Some(until(4, "-->"))
    } else if rest.starts_with("<![CDATA[") {
        Some(until(9, "]]>"))
    } else if rest.starts_with("<?") {
        Some(until(2, "?>"))
    } else if rest.starts_with("<!") {
        Some(declaration_len(rest))
    } else {
        None
    }
}

/// Length of a `<!DOCTYPE ...>` declaration, including any `[ ... ]` internal subset.
fn declaration_len(rest: &str) -> usize {
    let mut quote: Option<u8> = None;
    let mut in_subset = false;
    let mut skip_to = 0;
    for (i, b) in rest.bytes().enumerate() {
        if i < skip_to {
            continue;
        }
        match (quote, b) {
            // Comments and instructions may hold unbalanced quotes and brackets.
            (None, b'<') if rest[i..].starts_with("<!--") => match rest[i + 4..].find("-->") {
                Some(len) => skip_to = i + 4 + len + 3,
                None => return rest.len(),
            },
            (None, b'<') if rest[i..].starts_with("<?") => match rest[i + 2..].find("?>") {
                Some(len) => skip_to = i + 2 + len + 2,
                None => return rest.len(),
            },
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'[') => in_subset = true,
            (None, b']') => in_subset = false,
            (None, b'>') if !in_subset => return i + 1,
            _ => {}
        }
    }
    rest.len()
}

/// Rewrite self-closed elements (`<title/>`) as empty pairs (`<title></title>`).
///
/// EPUB chapters are XHTML, where the two forms mean the same thing. An HTML5
/// parser ignores the slash, so `<title/>` or `<script/>` would otherwise swallow
/// the rest of the chapter. Input with nothing to rewrite is returned unchanged.
pub fn expand_self_closing_tags(html: &str) -> Cow<'_, str> {
    if !html.contains("/>") && !html.contains(CDATA) {
        return Cow::Borrowed(html);
    }
    let mut out = String::new();
    let mut copied = 0;
    let mut i = 0;
    while let Some(offset) = html[i..].find('<') {
        let at = i + offset;
        if let Some(len) = skip_non_element(&html[at..]) {
            i = at + len;
            // An HTML parser would leave this out.
            if let Some(literal) = html[at..i].strip_prefix(CDATA) {
                out.push_str(&html[copied..at]);
                let literal = literal.strip_suffix("]]>").unwrap_or(literal);
                out.push_str(&literal.replace('&', "&amp;").replace('<', "&lt;"));
                copied = i;
            }
            continue;
        }
        let tag = match read_start_tag(html, at, Dialect::Html) {
            None => {
                i = at + 1;
                continue;
            }
            Some(Err(())) => break,
            Some(Ok(tag)) => tag,
        };
        i = tag.end;
        if tag.self_closing {
            if !VOID_TAGS.iter().any(|v| tag.name.eq_ignore_ascii_case(v)) {
                out.push_str(&html[copied..tag.end - 2]);
                out.push_str("></");
                out.push_str(tag.name);
                out.push('>');
                copied = tag.end;
            }
        } else if RAW_TEXT_TAGS.iter().any(|t| tag.name.eq_ignore_ascii_case(t)) {
            match find_end_tag(&html[i..], tag.name) {
                Some(p) => i += p,
                None => break,
            }
        }
    }
    if copied == 0 {
        return Cow::Borrowed(html);
    }
    out.push_str(&html[copied..]);
    Cow::Owned(out)
}

fn find_end_tag(text: &str, name: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut from = 0;
    while let Some(p) = text[from..].find("</") {
        let at = from + p;
        let name_end = at + 2 + name.len();
        let same_name = bytes
            .get(at + 2..name_end)
            .is_some_and(|c| c.eq_ignore_ascii_case(name.as_bytes()));
        let ends_there = bytes
            .get(name_end)
            .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'/' | b'>'));
        if same_name && ends_there {
            return Some(at);
        }
        from = at + 2;
    }
    None
}

/// Rebuild damaged XML as well-formed, namespace-free XML.
///
/// Handles stray `&` and `<`, HTML entities, undeclared prefixes, unquoted or
/// repeated attributes, mismatched and missing end tags, truncation, junk before
/// the root, and illegal control characters. Prefixes are dropped because the
/// package parsers match on local names only.
fn repair_xml(xml: &str) -> String {
    let mut out = String::with_capacity(xml.len() + 64);
    let mut open: Vec<&str> = Vec::new();
    // Open element counts, so an unmatched end tag is rejected without a scan.
    let mut open_counts: HashMap<&str, usize> = HashMap::new();
    let mut i = 0;

    while i < xml.len() {
        let rest = &xml[i..];
        if !rest.starts_with('<') {
            let len = rest.find('<').unwrap_or(rest.len());
            if !open.is_empty() {
                push_escaped(&mut out, &rest[..len], true);
            }
            i += len;
            continue;
        }
        if let Some(len) = skip_non_element(rest) {
            if let Some(cdata) = rest[..len].strip_prefix("<![CDATA[") {
                if !open.is_empty() {
                    let text = cdata.strip_suffix("]]>").unwrap_or(cdata);
                    push_escaped(&mut out, text, false);
                }
            }
            i += len;
            continue;
        }
        if let Some(end_tag) = rest.strip_prefix("</") {
            let Some(len) = end_tag.find('>') else { break };
            let name = local_name(end_tag[..len].trim());
            if open_counts.get(name).is_some_and(|&n| n > 0) {
                while let Some(top) = open.pop() {
                    push_end_tag(&mut out, top);
                    if let Some(n) = open_counts.get_mut(top) {
                        *n -= 1;
                    }
                    if top == name {
                        break;
                    }
                }
                if open.is_empty() {
                    break; // The root is closed; anything after it is junk.
                }
            }
            i += 2 + len + 1;
            continue;
        }
        match read_start_tag(xml, i, Dialect::Xml) {
            Some(Ok(tag)) if is_xml_name(local_name(tag.name)) => {
                let name = local_name(tag.name);
                out.push('<');
                out.push_str(name);
                push_attributes(&mut out, tag.attrs);
                if tag.self_closing {
                    out.push_str("/>");
                    if open.is_empty() {
                        break;
                    }
                } else {
                    out.push('>');
                    open.push(name);
                    *open_counts.entry(name).or_insert(0) += 1;
                }
                i = tag.end;
            }
            Some(Err(())) => break, // Truncated inside a tag.
            Some(Ok(_)) | None => {
                if !open.is_empty() {
                    out.push_str("&lt;");
                }
                i += 1;
            }
        }
    }

    while let Some(name) = open.pop() {
        push_end_tag(&mut out, name);
    }
    out
}

fn push_end_tag(out: &mut String, name: &str) {
    out.push_str("</");
    out.push_str(name);
    out.push('>');
}

fn local_name(name: &str) -> &str {
    name.rsplit_once(':').map_or(name, |(_, local)| local)
}

fn is_xml_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(is_xml_name_start)
        && chars.all(|c| {
            is_xml_name_start(c)
                || matches!(c, '-' | '.' | '0'..='9' | '\u{B7}' | '\u{300}'..='\u{36F}')
                || matches!(c, '\u{203F}'..='\u{2040}')
        })
}

/// `NameStartChar` from the XML 1.0 specification, without the prefix separator.
fn is_xml_name_start(c: char) -> bool {
    matches!(c,
        'A'..='Z' | 'a'..='z' | '_' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}'
        | '\u{F8}'..='\u{2FF}' | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}'
        | '\u{200C}'..='\u{200D}' | '\u{2070}'..='\u{218F}' | '\u{2C00}'..='\u{2FEF}'
        | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

fn push_attributes(out: &mut String, attrs: &str) {
    let mut seen: HashSet<&str> = HashSet::new();
    let mut rest = attrs.trim_start();
    while !rest.is_empty() {
        let name_len = rest
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(rest.len());
        let name = &rest[..name_len];
        rest = rest[name_len..].trim_start();

        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
            (value, rest) = match quote {
                Some(q) => after[1..].split_once(q).unwrap_or((&after[1..], "")),
                None => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            };
            rest = rest.trim_start();
        }

        // Only plain attributes matter to the package parsers; dropping prefixed
        // ones also removes `xmlns:*` and avoids clashes such as `id` and `opf:id`.
        if name != "xmlns" && is_xml_name(name) && seen.insert(name) {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            push_escaped(out, value, true);
            out.push('"');
        }
    }
}

/// Append `text` escaped for XML, optionally resolving character references first.
fn push_escaped(out: &mut String, text: &str, resolve_references: bool) {
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '&' && resolve_references {
            if let Some((resolved, len)) = resolve_reference(&rest[1..]) {
                resolved.into_iter().for_each(|c| push_char(out, c));
                rest = &rest[1 + len..];
                continue;
            }
        }
        push_char(out, c);
        rest = &rest[c.len_utf8()..];
    }
}

fn push_char(out: &mut String, c: char) {
    match c {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        '"' => out.push_str("&quot;"),
        '\t' | '\n' | '\r' => out.push(c),
        '\0'..='\u{1F}' | '\u{FFFE}' | '\u{FFFF}' => {}
        _ => out.push(c),
    }
}

/// Resolve the reference whose text follows an `&`, returning its characters and
/// the number of bytes used, including the `;`.
fn resolve_reference(after_amp: &str) -> Option<(Vec<char>, usize)> {
    let end = after_amp
        .bytes()
        .take(MAX_REFERENCE_LEN)
        .position(|b| b == b';')?;
    let body = &after_amp[..end];
    let chars = if let Some(number) = body.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        vec![char::from_u32(code)?]
    } else {
        let &(first, second) = NAMED_ENTITIES.get(&after_amp[..=end])?;
        [first, second]
            .into_iter()
            .filter(|&code| code != 0)
            .filter_map(char::from_u32)
            .collect()
    };
    Some((chars, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_declared_undeclared_and_utf16_text() {
        let latin1 = b"<?xml version='1.0' encoding='ISO-8859-1'?><t>Caf\xE9</t>".to_vec();
        assert!(decode_text(latin1).contains("Café"));
        assert_eq!(decode_text(b"\x93Caf\xE9\x94".to_vec()), "“Café”");
        // One damaged byte must not turn good UTF-8 into Windows-1252.
        let mut damaged = "ಕನ್ನಡ".as_bytes().to_vec();
        damaged.push(0xFF);
        assert_eq!(decode_text(damaged), "ಕನ್ನಡ\u{FFFD}");
        for big_endian in [false, true] {
            let bytes: Vec<u8> = "<p>ಕ</p>"
                .encode_utf16()
                .flat_map(|u| if big_endian { u.to_be_bytes() } else { u.to_le_bytes() })
                .collect();
            assert_eq!(decode_text(bytes), "<p>ಕ</p>");
        }
    }

    #[test]
    fn expands_only_real_self_closed_elements() {
        let expand = |s: &str| expand_self_closing_tags(s).into_owned();
        assert_eq!(expand("<title/><p>x</p>"), "<title></title><p>x</p>");
        assert_eq!(expand(r#"<a id="a>b/" />c"#), r#"<a id="a>b/" ></a>c"#);
        for unchanged in [
            "<br/><img src='a'/><HR/>",
            "<!-- <title/> --><p>x</p>",
            "<script>if (a) { b('<i/>'); }</script>",
            "<a href=http://example.com/>text</a>",
            "1 < 2 and <p title='unclosed/>",
        ] {
            assert!(matches!(expand_self_closing_tags(unchanged), Cow::Borrowed(_)), "{unchanged}");
        }
    }

    #[test]
    fn repairs_common_xml_damage() {
        let repaired = |s: &str| {
            let out = repair_xml(s);
            roxmltree::Document::parse(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
            out
        };
        assert_eq!(repaired("  <a>T & J &eacute;&#x41;</a>"), "<a>T &amp; J éA</a>");
        assert_eq!(repaired("<a><x:b c=1 c='2' x:d='3'/></a>"), r#"<a><b c="1"/></a>"#);
        assert_eq!(repaired("<a><b><c>t</b></z></a><junk>"), "<a><b><c>t</c></b></a>");
        assert_eq!(repaired("<a><b>text</b><c d='trunc"), "<a><b>text</b></a>");
        assert_eq!(repaired("<a>1 < 2\u{1}<![CDATA[&lt;]]></a>"), "<a>1 &lt; 2&amp;lt;</a>");
    }

    #[test]
    fn entity_definitions_are_never_expanded() {
        let bomb = r#"<!DOCTYPE a [<!ENTITY x "xxxxxxxxxx"><!ENTITY y "&x;&x;">]><a>&y;</a>"#;
        assert_eq!(repair_xml(bomb), "<a>&amp;y;</a>");
    }

    #[test]
    fn hostile_markup_is_handled_in_linear_time() {
        let n = 200_000;
        let start = std::time::Instant::now();
        repair_xml(&format!("{}{}", "<a>".repeat(n), "</b>".repeat(n)));
        repair_xml(&"<a \"".repeat(n));
        expand_self_closing_tags(&format!("<b/>{}", "<script>".repeat(n)));
        expand_self_closing_tags(&format!("<b/>{}", "<!--".repeat(n)));
        assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
    }

    #[test]
    fn rejected_tags_do_not_rescan_the_rest_of_the_file() {
        let n = 200_000;
        let start = std::time::Instant::now();
        for unit in ["<a:", "<\u{A0}", "<a ", "<a b='<"] {
            let text = format!("{}>", unit.repeat(n));
            repair_xml(&text);
            expand_self_closing_tags(&format!("<b/>{text}"));
        }
        assert!(start.elapsed().as_secs() < 10, "took {:?}", start.elapsed());
    }

    #[test]
    fn literal_text_that_looks_like_tags_is_left_alone() {
        for unchanged in [
            "<title>Using <div/> in XHTML</title>",
            "<textarea><div/></textarea>",
            "<script>s = '</scripture><div/>';</script>",
        ] {
            assert_eq!(expand_self_closing_tags(unchanged), unchanged);
        }
        assert_eq!(
            expand_self_closing_tags("<p>Price <£5 or <y and <title/></p>"),
            "<p>Price <£5 or <y and <title></title></p>"
        );
    }

    #[test]
    fn windows_1252_is_not_mistaken_for_damaged_utf8() {
        assert_eq!(decode_text(b"\x93CAF\xC9\x94".to_vec()), "“CAFÉ”");
    }

    #[test]
    fn declared_encoding_is_found_after_other_mentions() {
        let russian = b"<!-- charset info --><meta charset=\"windows-1251\"><p>\xCF\xF0</p>";
        assert!(decode_text(russian.to_vec()).contains("Пр"));
        let unsupported = b"<?xml encoding='hz-gb-2312'?><p>\xE9</p>";
        assert!(decode_text(unsupported.to_vec()).contains("<p>é</p>"));
    }

    #[test]
    fn unmarked_utf16_is_recognised_without_a_leading_tag() {
        for text in ["\n<package/>", "body { color: red }"] {
            let bytes = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert_eq!(decode_text(bytes), text);
        }
    }

    #[test]
    fn repairs_unquoted_self_closed_tags_and_invalid_names() {
        assert_eq!(repair_xml("<a><b c=1/>& <b c=2/></a>"), r#"<a><b c="1"/>&amp; <b c="2"/></a>"#);
        let fixed = repair_xml("<a>dose <µg> & a <x²/> b</a>");
        assert!(roxmltree::Document::parse(&fixed).is_ok(), "{fixed}");
    }

    #[test]
    fn doctype_comments_do_not_swallow_the_document() {
        let xml = "<!DOCTYPE a [<!-- don't ] stop --><!ENTITY x \"y\">]><a>text</a>";
        assert_eq!(repair_xml(xml), "<a>text</a>");
    }

    #[test]
    fn doctype_skips_empty_comments_and_instructions() {
        for subset in ["<!--> ' -->", "<?note don't ] ?>"] {
            let xml = format!("<!DOCTYPE a [{subset}]><a>text</a>");
            assert_eq!(repair_xml(&xml), "<a>text</a>", "{subset}");
        }
    }

    #[test]
    fn the_real_encoding_declaration_is_used() {
        let css = b"@charset \"windows-1251\"; p::before { content: '\xCF\xF0' }";
        assert!(decode_text(css.to_vec()).contains("Пр"));
        let html = b"<meta charset=windows-1251><p data-encoding=latin1>\xCF\xF0</p>";
        assert!(decode_text(html.to_vec()).contains("Пр"));
        let mut damaged = "<?xml encoding='utf-8'?><!-- was charset=windows-1252 -->éàü"
            .as_bytes()
            .to_vec();
        damaged.push(0xFF);
        assert!(decode_text(damaged).contains("éàü"));
    }

    #[test]
    fn doctype_neither_hides_damage_nor_other_errors() {
        let read = |xml: &str| with_xml("x", xml, |doc| Ok(doc.root_element().text().map(str::to_string)));
        assert!(!read("<!DOCTYPE a><a>x</a>").unwrap().repaired);
        assert!(read("<!DOCTYPE a><a>x & y</a>").unwrap().repaired);
        let result = with_xml("x", "<!DOCTYPE a><a/>", |_| {
            Err::<(), _>(EpubError::InvalidOpf("no spine".into()))
        });
        assert!(matches!(result, Err(EpubError::InvalidOpf(_))));
    }
}
