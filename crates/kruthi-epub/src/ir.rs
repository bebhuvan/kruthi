//! Clean Book Document IR and computed typography/pagination style types.
//!
//! These types form the contract between `kruthi-epub` and `kruthi-layout`.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// A parsed, style-resolved chapter ready for typesetting and full-text indexing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterDocument {
    pub spine_index: usize,
    pub href: String,
    pub title: Option<String>,
    pub blocks: Vec<Block>,
    pub plain_text: String,
    pub total_chars: usize,
}

impl ChapterDocument {
    /// Fill in the sizes of pictures that the text leaves out, from what `size_of` knows
    /// about the file at a path.
    pub fn measure_pictures(&mut self, mut size_of: impl FnMut(&str) -> Option<(u32, u32)>) {
        for block in &mut self.blocks {
            block.measure_pictures(&mut size_of);
        }
    }
}

/// Give a picture the sides that are missing, in the shape of its file.
fn measure(
    src: &str,
    width: &mut Option<u32>,
    height: &mut Option<u32>,
    size_of: &mut impl FnMut(&str) -> Option<(u32, u32)>,
) {
    if width.is_some() && height.is_some() {
        return;
    }
    let Some((w, h)) = size_of(src) else { return };
    let scaled = |side: u32, over: u32, under: u32| {
        let length = u64::from(side) * u64::from(over) / u64::from(under.max(1));
        Some(u32::try_from(length).unwrap_or(u32::MAX).max(1))
    };
    (*width, *height) = match (*width, *height) {
        (Some(width), None) => (Some(width), scaled(width, h, w)),
        (None, Some(height)) => (scaled(height, w, h), Some(height)),
        _ => (Some(w), Some(h)),
    };
}

/// A semantic block element in a chapter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Block {
    pub id: Option<String>,
    pub kind: BlockKind,
    pub style: ComputedBlockStyle,
    pub inlines: Vec<Inline>,
    pub children: Vec<Block>,
    /// Starting Unicode scalar (`char`) offset into `ChapterDocument::plain_text`.
    pub char_offset: usize,
    /// Starting UTF-8 byte offset into `ChapterDocument::plain_text`.
    pub byte_offset: usize,
    /// Number of Unicode scalars (`char`s) spanned by this block in `plain_text`.
    pub char_len: usize,
}

impl Block {
    fn measure_pictures(&mut self, size_of: &mut impl FnMut(&str) -> Option<(u32, u32)>) {
        if let BlockKind::Image { src, width, height, .. } = &mut self.kind {
            measure(src, width, height, size_of);
        }
        for inline in &mut self.inlines {
            if let Inline::Image { src, width, height, .. } = inline {
                measure(src, width, height, size_of);
            }
        }
        for child in &mut self.children {
            child.measure_pictures(size_of);
        }
    }
}

/// Semantic kind of a [`Block`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BlockKind {
    Heading {
        level: u8,
    },
    Paragraph,
    Blockquote,
    List {
        ordered: bool,
        start: u32,
    },
    ListItem {
        marker: Option<String>,
    },
    Preformatted,
    ThematicBreak,
    Image {
        src: String,
        alt: String,
        width: Option<u32>,
        height: Option<u32>,
    },
    Figure,
    Figcaption,
    Aside {
        is_footnote: bool,
    },
    Table,
    TableRow {
        is_header: bool,
    },
    TableCell {
        is_header: bool,
        colspan: u16,
        rowspan: u16,
    },
    Container,
}

/// Inline content inside a [`Block`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Inline {
    Text {
        text: String,
        style: ComputedInlineStyle,
        /// Address of the link, which can be unsafe to open. [`crate::BookSource::follow_link`]
        /// tells where it leads.
        link: Option<Arc<str>>,
        char_offset: usize,
        byte_offset: usize,
    },
    LineBreak {
        char_offset: usize,
        byte_offset: usize,
    },
    Image {
        src: String,
        alt: String,
        width: Option<u32>,
        height: Option<u32>,
        char_offset: usize,
        byte_offset: usize,
    },
}

/// Horizontal text alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextAlign {
    #[default]
    Left,
    Right,
    Center,
    Justify,
}

/// Font weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontWeight {
    #[default]
    Normal,
    Bold,
}

/// Font style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
}

/// Logical font family.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontFamily {
    #[default]
    Serif,
    SansSerif,
    Monospace,
    Custom(String),
}

/// Page/column break behavior before or after a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum BreakBehavior {
    #[default]
    Auto,
    Always,
    Avoid,
}

/// Whitespace collapsing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WhiteSpace {
    #[default]
    Normal,
    Pre,
    PreWrap,
    NoWrap,
}

/// RGBA color (0..=255 per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
}

/// Resolved block-level typography, box spacing, and pagination hints.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputedBlockStyle {
    pub font_family: FontFamily,
    pub font_size_em: f32,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub text_align: TextAlign,
    pub text_indent_em: f32,
    pub line_height: f32,
    pub margin_top_em: f32,
    pub margin_bottom_em: f32,
    pub margin_left_em: f32,
    pub margin_right_em: f32,
    pub padding_top_em: f32,
    pub padding_bottom_em: f32,
    pub padding_left_em: f32,
    pub padding_right_em: f32,
    pub color: Option<Color>,
    pub background_color: Option<Color>,
    pub break_before: BreakBehavior,
    pub break_after: BreakBehavior,
    pub break_inside_avoid: bool,
    pub orphans: u8,
    pub widows: u8,
    pub white_space: WhiteSpace,
    /// `false` if the book asks for lists without bullets or numbers.
    pub list_markers: bool,
    #[serde(default)]
    pub spacing: Spacing,
}

impl Default for ComputedBlockStyle {
    fn default() -> Self {
        Self {
            font_family: FontFamily::Serif,
            font_size_em: 1.0,
            font_weight: FontWeight::Normal,
            font_style: FontStyle::Normal,
            text_align: TextAlign::Left,
            text_indent_em: 0.0,
            line_height: 1.45,
            margin_top_em: 0.0,
            margin_bottom_em: 0.0,
            margin_left_em: 0.0,
            margin_right_em: 0.0,
            padding_top_em: 0.0,
            padding_bottom_em: 0.0,
            padding_left_em: 0.0,
            padding_right_em: 0.0,
            color: None,
            background_color: None,
            break_before: BreakBehavior::Auto,
            break_after: BreakBehavior::Auto,
            break_inside_avoid: false,
            orphans: 2,
            widows: 2,
            white_space: WhiteSpace::Normal,
            list_markers: true,
            spacing: Spacing::default(),
        }
    }
}

/// Room that the reader wants between letters and between words, on top of what the font has,
/// in ems.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Spacing {
    pub letter: f32,
    pub word: f32,
}

/// Resolved inline-level typography and text decorations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComputedInlineStyle {
    pub font_family: FontFamily,
    pub font_size_em: f32,
    pub font_weight: FontWeight,
    pub font_style: FontStyle,
    pub underline: bool,
    pub strikethrough: bool,
    pub superscript: bool,
    pub subscript: bool,
    pub is_code: bool,
    pub color: Option<Color>,
    pub background_color: Option<Color>,
    #[serde(default)]
    pub spacing: Spacing,
}

impl Default for ComputedInlineStyle {
    fn default() -> Self {
        Self {
            font_family: FontFamily::Serif,
            font_size_em: 1.0,
            font_weight: FontWeight::Normal,
            font_style: FontStyle::Normal,
            underline: false,
            strikethrough: false,
            superscript: false,
            subscript: false,
            is_code: false,
            color: None,
            background_color: None,
            spacing: Spacing::default(),
        }
    }
}

impl ComputedInlineStyle {
    /// Derive initial inline style from an enclosing block's computed style.
    pub fn from_block(block: &ComputedBlockStyle) -> Self {
        Self {
            font_family: block.font_family.clone(),
            font_size_em: block.font_size_em,
            font_weight: block.font_weight,
            font_style: block.font_style,
            underline: false,
            strikethrough: false,
            superscript: false,
            subscript: false,
            is_code: matches!(block.font_family, FontFamily::Monospace),
            color: block.color,
            background_color: None,
            spacing: block.spacing,
        }
    }
}

/// Reader-configured typography and theme overrides merged with publisher styles.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReaderStyle {
    pub font_family: Option<FontFamily>,
    pub font_size_scale: f32,
    pub line_height: Option<f32>,
    pub text_align: Option<TextAlign>,
    pub margin_scale: f32,
    pub text_color: Option<Color>,
    pub background_color: Option<Color>,
    pub force_override: bool,
    /// Room between letters and words, whatever the book asks for.
    #[serde(default)]
    pub spacing: Spacing,
}

impl Default for ReaderStyle {
    fn default() -> Self {
        Self {
            font_family: None,
            font_size_scale: 1.0,
            line_height: None,
            text_align: None,
            margin_scale: 1.0,
            text_color: None,
            background_color: None,
            force_override: false,
            spacing: Spacing::default(),
        }
    }
}
