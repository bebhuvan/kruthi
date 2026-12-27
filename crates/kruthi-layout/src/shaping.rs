//! Real fonts and text shaping.
//!
//! [`FontSet`] is a [`TextMeasurer`] that reads widths from font files and turns
//! characters into the font's glyphs, so Kannada letters join, Latin letters kern, and
//! line breaks match what is drawn. Text is shaped one word at a time and the results
//! are kept, because a book repeats most of its words.
//!
//! Right-to-left words are shaped, but lines are still laid out from left to right.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use harfrust::font::Font;
use harfrust::{
    Buffer, BufferFlags, Feature, Script, ShapeOptions, ShapePlan, ShaperFont, Tag,
};
use kruthi_epub::{FontFamily, FontStyle, FontWeight, Spacing};
use serde::{Deserialize, Serialize};

use crate::akshara::{aksharas, is_indic, kannada_hyphen_points};
use crate::display_list::{GlyphRun, PositionedGlyph};
use crate::metrics::{clamp_font_size_px, FontMetrics, FontSpec, TextMeasurer};

/// Longer words, which are not real words, are shaped in pieces of about this size.
const MAX_WORD_BYTES: usize = 512;
/// Longer words are rare, so they are not kept.
const MAX_CACHED_WORD_BYTES: usize = 96;
/// Words kept for all styles together, before starting again (about 10 MB at most).
const MAX_CACHED_WORDS: usize = 16_384;

const SOFT_HYPHEN: char = '\u{00AD}';

const WGHT: Tag = Tag::new(b"wght");

/// A font could not be added to a [`FontSet`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontError {
    /// The data is not a font, or has no font at the given index.
    NotAFont,
    /// The set already holds as many fonts as it can.
    TooMany,
}

impl std::fmt::Display for FontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NotAFont => "the data is not a usable font",
            Self::TooMany => "too many fonts",
        })
    }
}

impl std::error::Error for FontError {}

/// Identifies a font in a [`FontSet`]. See [`FontSet::face`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct FontId(pub u16);

/// What a renderer needs to draw the glyphs of a [`FontId`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FontFace {
    /// Which call of [`FontSet::add`] the font came from, counted from 0.
    pub file: usize,
    /// Value for the `wght` axis, if the font has one.
    pub weight_axis: Option<f32>,
    pub units_per_em: u16,
}

/// A glyph, in ems relative to the start of its word on the baseline. `y` points up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShapedGlyph {
    pub font: FontId,
    pub glyph_id: u32,
    pub x: f32,
    pub y: f32,
    /// Byte offset in the word of the text this glyph belongs to.
    pub byte: u32,
}

/// Horizontal extent, in ems, of the smallest piece of a word that can be selected.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Caret {
    pub byte: u32,
    pub x0: f32,
    pub x1: f32,
}

/// A word turned into glyphs. All lengths are in ems.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ShapedWord {
    pub width: f32,
    pub glyphs: Vec<ShapedGlyph>,
    /// In text order. The first is at byte 0.
    pub carets: Vec<Caret>,
    /// Width of a space after this word. Kannada fonts widen it after letters that reach
    /// out below the line.
    pub space_after: f32,
    /// How much wider this word makes the space before it.
    pub space_before: f32,
    /// Room to leave before an added hyphen, so that it does not touch the last letter.
    pub hyphen_gap: f32,
    /// Where a hyphen may divide the word. Only for Kannada.
    pub hyphen_points: Vec<HyphenPoint>,
}

/// A place where a hyphen may divide a word.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HyphenPoint {
    pub byte: u32,
    /// The part after the hyphen starts with joined consonants.
    pub before_conjunct: bool,
    /// Room to leave before the hyphen, in ems.
    pub gap: f32,
}

#[derive(Clone)]
struct Face {
    font: Arc<Font>,
    file: usize,
    family: FontFamily,
    /// Family name in the font file, for books that ask for a font by name.
    name: Option<String>,
    weight: f32,
    italic: bool,
    weight_axis: Option<f32>,
    metrics: FontMetrics,
}

impl Face {
    fn new(font: Font, file: usize, family: FontFamily, weight: f32, axis: Option<f32>) -> Self {
        let em = f32::from(font.units_per_em().max(1));
        let global = font.metrics();
        let (ascent, descent, line_gap) = global.h_line().map_or((0.8, 0.2, 0.2), |l| {
            (
                l.ascender.to_f32() / em,
                -l.descender.to_f32() / em,
                l.line_gap.to_f32() / em,
            )
        });
        // Broken fonts can claim any size.
        let sane = |v: f32, low: f32, high: f32| if v.is_finite() { v.clamp(low, high) } else { low };
        let charmap = font.charmap();
        let glyph_metrics = font.glyph_metrics();
        let advance = |ch: char, fallback: f32| {
            charmap
                .map_unicode(ch)
                .map_or(fallback, |g| sane(glyph_metrics.h_advance(g) / em, 0.0, 4.0))
        };
        let metrics = FontMetrics {
            ascent: sane(ascent, 0.1, 3.0),
            descent: sane(descent, 0.0, 3.0),
            line_gap: sane(line_gap, 0.0, 3.0),
            space_width: advance(' ', 0.25),
            hyphen_width: advance('-', 0.33),
            x_height: global.x_height.map_or(0.5, |v| sane(v.to_f32() / em, 0.1, 2.0)),
        };
        let name = font
            .names()
            .get(harfrust::font::name::NameId::FAMILY_NAME)
            .and_then(|n| n.english_or_first())
            .map(|n| n.name().chars().take(128).collect::<String>().to_lowercase());
        let italic = !matches!(
            font.default_attributes().style,
            harfrust::font::attribute::Style::Normal
        );
        Self {
            font: Arc::new(font),
            file,
            family,
            name,
            weight,
            italic,
            weight_axis: axis,
            metrics,
        }
    }

    fn covers(&self, text: &str) -> bool {
        let charmap = self.font.charmap();
        let has = |ch: char| draws_nothing(ch) || charmap.map_unicode(ch).is_some();
        if text.chars().all(has) {
            return true;
        }
        // The font may have a letter and its accent as one character.
        let mut composed: Option<char> = None;
        for ch in text.chars() {
            let both = composed
                .and_then(|base| harfrust::unicode::compose(base as u32, ch as u32))
                .and_then(char::from_u32);
            if both.is_none() && composed.is_some_and(|base| !has(base)) {
                return false;
            }
            composed = both.or(Some(ch));
        }
        composed.is_none_or(has)
    }
}

/// `true` for characters that are not drawn, whether or not a font has them.
fn draws_nothing(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0000..=0x001F
            | 0x007F
            | 0x00AD
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0xFE00..=0xFE0F
            | 0xFEFF
    )
}

/// A font's distance in ems. Broken fonts can ask for any.
fn to_em(units: i32, em: f32) -> f32 {
    (units as f32 / em).clamp(-32.0, 32.0)
}

/// What stands next to a letter.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    SpaceBefore,
    SpaceAfter,
    HyphenAfter,
}

/// The order in which fonts are tried for one style, with the words shaped so far.
struct Chain {
    family: FontFamily,
    weight: FontWeight,
    style: FontStyle,
    spacing: Spacing,
    faces: Vec<u16>,
    /// Of the first font, in ems, with the spacing in its space.
    metrics: FontMetrics,
    words: HashMap<Box<str>, Arc<ShapedWord>>,
}

/// Most entries of [`State::aliases`], as a book can make up any number of names.
const MAX_ALIASES: usize = 16;

#[derive(Default)]
struct State {
    chains: Vec<Chain>,
    /// Families that no font has, and the chain used instead.
    aliases: Vec<(FontFamily, FontWeight, FontStyle, Spacing, usize)>,
    cached_words: usize,
    buffer: Option<Buffer>,
    /// By font, and whether letters are set apart.
    plans: Vec<(u16, bool, ShapePlan)>,
    /// How much closer or further apart a font sets a letter and the mark next to it.
    kerns: HashMap<(u16, Side, Box<str>), f32>,
}

/// Fonts used to set a book, in order of preference.
///
/// Each character is drawn with the first font that has it, after preferring fonts of the
/// wanted family and style. So with a Latin font added before a Kannada one, a mixed
/// sentence uses both.
#[derive(Default)]
pub struct FontSet {
    faces: Arc<Vec<Face>>,
    files: usize,
    /// Features asked of every font, on top of the usual ones.
    features: Vec<Feature>,
    state: Mutex<State>,
}

impl std::fmt::Debug for FontSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FontSet").field("fonts", &self.faces.len()).finish()
    }
}

impl FontSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a font file (TrueType, OpenType, or a collection of them) to use for `family`.
    ///
    /// Weight and slant come from the font. A variable font with a weight axis provides
    /// both regular and bold.
    pub fn add(&mut self, data: Vec<u8>, index: u32, family: FontFamily) -> Result<(), FontError> {
        let font = Font::new(data, index).ok_or(FontError::NotAFont)?;
        if font.num_glyphs() == 0 || font.units_per_em() == 0 || !font.charmap().has_unicode() {
            return Err(FontError::NotAFont);
        }
        if self.faces.len() + 2 > usize::from(u16::MAX) {
            return Err(FontError::TooMany);
        }
        let file = self.files;
        let faces = Arc::make_mut(&mut self.faces);
        let axis = font.axes().get_by_tag(WGHT);
        match axis {
            Some(axis) => {
                let clamp = |w: f32| w.max(axis.min_value()).min(axis.max_value());
                let (regular, bold) = (clamp(400.0), clamp(700.0));
                for weight in std::iter::once(regular).chain((bold > regular).then_some(bold)) {
                    let instance = font.instance_builder().variations([(WGHT, weight)]).build();
                    faces.push(Face::new(
                        instance,
                        file,
                        family.clone(),
                        weight,
                        Some(weight),
                    ));
                }
            }
            None => {
                let weight = font.default_attributes().weight.value();
                faces.push(Face::new(font, file, family, weight, None));
            }
        }
        self.files += 1;
        self.state = Mutex::default();
        Ok(())
    }

    /// Another handle to the same parsed font files, with its own shaping cache so threads
    /// never contend on the same lock and never duplicate the font bytes in memory.
    pub fn shared(&self) -> Self {
        Self {
            faces: Arc::clone(&self.faces),
            files: self.files,
            features: self.features.clone(),
            state: Mutex::default(),
        }
    }

    /// Use figures that rise and fall like small letters, in fonts that have them.
    pub fn with_old_style_figures(mut self) -> Self {
        self.features.push(Feature::new(Tag::new(b"onum"), 1, ..));
        self.state = Mutex::default();
        self
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// How to draw the glyphs of `id`.
    pub fn face(&self, id: FontId) -> Option<FontFace> {
        self.faces.get(usize::from(id.0)).map(|f| FontFace {
            file: f.file,
            weight_axis: f.weight_axis,
            units_per_em: f.font.units_per_em(),
        })
    }

    /// The family to use for `family`, which can name several, divided by commas. Names
    /// that no font has are left out, and none at all means the usual text font.
    /// This also bounds the number of chains, whatever names a book makes up.
    fn known_family(&self, family: &FontFamily) -> FontFamily {
        match family {
            FontFamily::Custom(name) => {
                let mut known: Vec<String> = Vec::new();
                for wanted in name.split(',').map(|n| n.trim().to_lowercase()) {
                    let has_font = self.faces.iter().any(|f| f.is_named(&wanted));
                    if has_font && !known.contains(&wanted) {
                        known.push(wanted);
                    }
                }
                if known.is_empty() { FontFamily::Serif } else { FontFamily::Custom(known.join(",")) }
            }
            known => known.clone(),
        }
    }

    fn with_chain<T>(&self, font: &FontSpec, run: impl FnOnce(&mut State, usize) -> T) -> T {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let matches = |c: &Chain, family: &FontFamily| {
            c.family == *family
                && c.weight == font.weight
                && c.style == font.style
                && c.spacing == font.spacing
        };
        if let Some(idx) = state.chains.iter().position(|c| matches(c, &font.family)) {
            return run(&mut state, idx);
        }
        let alias = state.aliases.iter().find(|(family, weight, style, spacing, _)| {
            *family == font.family
                && *weight == font.weight
                && *style == font.style
                && *spacing == font.spacing
        });
        if let Some(&(.., idx)) = alias {
            return run(&mut state, idx);
        }
        let family = self.known_family(&font.family);
        let idx = state
            .chains
            .iter()
            .position(|c| matches(c, &family))
            .unwrap_or_else(|| {
                let wanted_weight = if font.weight == FontWeight::Bold { 700.0 } else { 400.0 };
                let names: Vec<&str> = match &family {
                    FontFamily::Custom(names) => names.split(',').collect(),
                    _ => Vec::new(),
                };
                let mut faces: Vec<u16> = (0..self.faces.len() as u16).collect();
                faces.sort_by_key(|&i| {
                    let f = &self.faces[usize::from(i)];
                    let family_rank = match names.iter().position(|name| f.is_named(name)) {
                        Some(place) => place,
                        None if f.family == family => 0,
                        None if f.family == FontFamily::Serif => names.len() + 1,
                        None => names.len() + 2,
                    };
                    (
                        family_rank,
                        f.italic != (font.style == FontStyle::Italic),
                        (f.weight - wanted_weight).abs() as u32,
                        i,
                    )
                });
                let first_with = |ch: char| {
                    let mut all = faces.iter().map(|&i| &self.faces[usize::from(i)]);
                    all.find(|f| f.font.charmap().map_unicode(ch).is_some())
                };
                let mut metrics = self.faces[usize::from(faces[0])].metrics;
                if let Some(f) = first_with(' ') {
                    metrics.space_width = f.metrics.space_width;
                }
                if let Some(f) = first_with('-') {
                    metrics.hyphen_width = f.metrics.hyphen_width;
                }
                metrics.space_width += font.spacing.letter + font.spacing.word;
                state.chains.push(Chain {
                    metrics,
                    family,
                    weight: font.weight,
                    style: font.style,
                    spacing: font.spacing,
                    faces,
                    words: HashMap::new(),
                });
                state.chains.len() - 1
            });
        if state.aliases.len() >= MAX_ALIASES {
            state.aliases.clear();
        }
        state.aliases.push((font.family.clone(), font.weight, font.style, font.spacing, idx));
        run(&mut state, idx)
    }

    /// Split `word` into stretches of one font and one script.
    fn itemize(&self, word: &str, chain: &[u16]) -> Vec<Stretch> {
        let strong = |s: &str| {
            s.chars()
                .map(|c| harfrust::unicode::script(c as u32))
                .find(|&s| s != Script::COMMON && s != Script::INHERITED && s != Script::UNKNOWN)
        };
        let find = |s: &str| {
            let with = |s: &str| chain.iter().find(|&&i| self.faces[usize::from(i)].covers(s));
            // Better to miss an accent than the letter below it.
            let letter = s.chars().next().map_or(0, char::len_utf8);
            *with(s).or_else(|| with(&s[..letter])).unwrap_or(&chain[0])
        };
        let mut out: Vec<Stretch> = Vec::new();
        for (start, akshara) in aksharas(word) {
            let script = strong(akshara);
            if let Some(last) = out.last_mut() {
                // Punctuation is taken from the font of the letters next to it.
                let same_script = script.is_none() || last.script.is_none() || script == last.script;
                let fits = if script.is_none() || last.script.is_none() {
                    let font = if script.is_none() { last.face } else { find(akshara) };
                    self.faces[usize::from(font)]
                        .covers(if script.is_none() { akshara } else { &word[last.start..start] })
                        .then_some(font)
                } else {
                    Some(find(akshara)).filter(|&f| f == last.face)
                };
                if let (true, Some(font)) = (same_script, fits) {
                    last.face = font;
                    last.script = last.script.or(script);
                    last.end = start + akshara.len();
                    continue;
                }
            }
            out.push(Stretch {
                start,
                end: start + akshara.len(),
                face: find(akshara),
                script,
            });
        }
        out
    }

    /// Shape `text` with one font, and give the glyphs to `read`. Letters set apart are not
    /// drawn as one, as `fi` can be.
    fn shape_stretch<T>(
        &self,
        state: &mut State,
        (face_id, script): (u16, Option<Script>),
        is_apart: bool,
        text: &str,
        read: impl FnOnce(&Buffer) -> T,
    ) -> Option<T> {
        let face = &self.faces[usize::from(face_id)];
        let mut buffer = state.buffer.take().unwrap_or_default();
        buffer.clear();
        buffer.set_flags(BufferFlags::REMOVE_DEFAULT_IGNORABLES);
        buffer.set_script(script);
        if text.contains(SOFT_HYPHEN) {
            // Fonts can treat it as a letter, and lose the kerning on both sides.
            for (byte, ch) in text.char_indices().filter(|c| c.1 != SOFT_HYPHEN) {
                buffer.push(ch as u32, byte as u32);
            }
        } else {
            buffer.push_str(text);
        }
        buffer.guess_segment_properties();
        let (script, direction) = (buffer.script(), buffer.direction());

        let mut features = Cow::Borrowed(&self.features);
        if is_apart {
            features.to_mut().extend([b"liga", b"clig"].map(|tag| Feature::new(Tag::new(tag), 0, ..)));
        }
        let plans = &mut state.plans;
        let plan = plans
            .iter()
            .position(|(f, apart, p)| *f == face_id && *apart == is_apart && p.script() == script && p.direction() == direction)
            .unwrap_or_else(|| {
                // Real text needs a handful of scripts for each font.
                if plans.len() >= 256 {
                    plans.clear();
                }
                let plan = ShapePlan::new(face.font.as_ref(), direction, script, None, &features);
                plans.push((face_id, is_apart, plan));
                plans.len() - 1
            });
        let options = ShapeOptions::new().plan(Some(&plans[plan].2)).features(&features);
        let shaped = harfrust::shape(&ShaperFont::new(face.font.as_ref()), &mut buffer, options);
        let result = shaped.is_ok().then(|| read(&buffer));
        state.buffer = Some(buffer);
        result
    }

    /// Kerning, in ems, between `letter` and what stands on one side of it.
    fn kern(&self, state: &mut State, stretch: &Stretch, letter: &str, side: Side) -> f32 {
        if letter.len() > MAX_CACHED_WORD_BYTES {
            return 0.0;
        }
        let key = (stretch.face, side, Box::from(letter));
        if let Some(&kern) = state.kerns.get(&key) {
            return kern;
        }
        let mut advance = |text: &str| {
            self.shape_stretch(state, (stretch.face, stretch.script), false, text, |buffer| {
                buffer.glyph_positions().iter().map(|p| i64::from(p.x_advance)).sum::<i64>()
            })
            .unwrap_or(0)
        };
        let (both, mark) = match side {
            Side::SpaceBefore => (format!(" {letter}"), " "),
            Side::SpaceAfter => (format!("{letter} "), " "),
            Side::HyphenAfter => (format!("{letter}-"), "-"),
        };
        let kern = advance(&both) - advance(letter) - advance(mark);
        let em = f32::from(self.faces[usize::from(stretch.face)].font.units_per_em().max(1));
        // Never so far that words run together or drift apart.
        let kern = (kern as f32 / em).clamp(-0.15, 0.5);
        if state.kerns.len() >= MAX_CACHED_WORDS {
            state.kerns.clear();
        }
        state.kerns.insert(key, kern);
        kern
    }

    fn shape_uncached(&self, state: &mut State, chain: usize, word: &str) -> ShapedWord {
        let mut out = ShapedWord::default();
        let mut clusters: Vec<Caret> = Vec::new();
        let stretches = self.itemize(word, &state.chains[chain].faces);
        let spacing = state.chains[chain].spacing;
        let is_joined = stretches.iter().any(|s| s.script.is_some_and(joins_letters));
        let letter_space = if is_joined { 0.0 } else { spacing.letter };
        for stretch in &stretches {
            let em = f32::from(self.faces[usize::from(stretch.face)].font.units_per_em().max(1));
            let first_cluster = clusters.len();
            let stretch_x = out.width;
            let text = &word[stretch.start..stretch.end];
            // The fonts of Indic scripts can need these joins to write a letter at all.
            let is_apart = letter_space > 0.0 && !text.contains(is_indic);
            self.shape_stretch(state, (stretch.face, stretch.script), is_apart, text, |buffer| {
                for (info, pos) in buffer.glyph_infos().iter().zip(buffer.glyph_positions()) {
                    let byte = stretch.start as u32 + info.cluster;
                    out.glyphs.push(ShapedGlyph {
                        font: FontId(stretch.face),
                        glyph_id: info.glyph_id,
                        x: out.width + to_em(pos.x_offset, em),
                        y: to_em(pos.y_offset, em),
                        byte,
                    });
                    let x0 = out.width;
                    out.width = (out.width + to_em(pos.x_advance, em)).max(0.0);
                    // Glyphs of one cluster are next to each other.
                    match clusters[first_cluster..].last_mut().filter(|c| c.byte == byte) {
                        Some(c) => c.x1 = out.width.max(c.x0),
                        None => clusters.push(Caret {
                            byte,
                            x0,
                            x1: out.width.max(x0),
                        }),
                    }
                }
            });
            // In right-to-left text the first letter comes last.
            clusters[first_cluster..].sort_by_key(|c| c.byte);
            let start = stretch.start as u32;
            if clusters.get(first_cluster).is_none_or(|c| c.byte != start) {
                // Nothing is drawn for the first character.
                clusters.insert(first_cluster, Caret { byte: start, x0: stretch_x, x1: stretch_x });
            }
        }
        out.carets = carets_from_clusters(word, &clusters);
        let mut points = Vec::new();
        kannada_hyphen_points(word, &mut points);
        for (byte, before_conjunct) in points {
            let at = byte as usize;
            let before = out.carets.partition_point(|c| c.byte < byte).checked_sub(1);
            let gap = match (before, stretches.iter().find(|s| s.start < at && at <= s.end)) {
                (Some(before), Some(stretch)) => {
                    let letter = stretch.start.max(out.carets[before].byte as usize);
                    self.kern(state, stretch, &word[letter..at], Side::HyphenAfter).max(0.0)
                }
                _ => 0.0,
            };
            out.hyphen_points.push(HyphenPoint { byte, before_conjunct, gap });
        }

        if let (Some(first), Some(last)) = (stretches.first(), stretches.last()) {
            let text = &word[first.start..first.end];
            if let Some((_, letter)) = aksharas(text).next() {
                out.space_before = self.kern(state, first, letter, Side::SpaceBefore);
            }
            let start = out.carets.last().map_or(last.start, |c| last.start.max(c.byte as usize));
            let letter = &word[start..last.end];
            let space = self.faces[usize::from(last.face)].metrics.space_width;
            out.space_after = (space + self.kern(state, last, letter, Side::SpaceAfter)).max(0.0);
            if letter.starts_with(is_indic) {
                out.hyphen_gap = self.kern(state, last, letter, Side::HyphenAfter).max(0.0);
            }
            out.space_after += spacing.letter + spacing.word;
        }
        if letter_space > 0.0 {
            set_apart(&mut out, letter_space);
        }
        out
    }
}

/// `true` for scripts whose letters are written as one line.
fn joins_letters(script: Script) -> bool {
    [
        Script::ARABIC,
        Script::BENGALI,
        Script::DEVANAGARI,
        Script::GURMUKHI,
        Script::MONGOLIAN,
        Script::NKO,
        Script::SYRIAC,
    ]
    .contains(&script)
}

/// Add `space` after each piece that a reader can select. It is part of the piece, so that
/// the parts of a word are as wide together as the word.
fn set_apart(word: &mut ShapedWord, space: f32) {
    // From left to right. What takes no space, such as a soft hyphen, gets none.
    let mut order: Vec<usize> = (0..word.carets.len()).collect();
    order.sort_by(|&a, &b| {
        let (a, b) = (&word.carets[a], &word.carets[b]);
        a.x0.total_cmp(&b.x0).then(a.x1.total_cmp(&b.x1))
    });
    let mut added = 0.0;
    let mut shifts = vec![0.0; word.carets.len()];
    for i in order {
        let caret = &mut word.carets[i];
        shifts[i] = added;
        caret.x0 += added;
        if caret.x1 + added > caret.x0 {
            added += space;
        }
        caret.x1 += added;
    }
    for glyph in &mut word.glyphs {
        let after = word.carets.partition_point(|c| c.byte <= glyph.byte);
        glyph.x += after.checked_sub(1).map_or(0.0, |i| shifts[i]);
    }
    word.width += added;
}

/// Turn the shaper's clusters into the pieces a reader can select: a ligature such as `ffi`
/// is divided evenly, and pieces of one akshara are put together.
fn carets_from_clusters(word: &str, clusters: &[Caret]) -> Vec<Caret> {
    let mut starts = aksharas(word).map(|(b, _)| b as u32).peekable();
    let mut out: Vec<Caret> = Vec::with_capacity(clusters.len());
    let mut inside: Vec<u32> = Vec::new();
    for (i, cluster) in clusters.iter().enumerate() {
        let end = clusters.get(i + 1).map_or(word.len() as u32, |next| next.byte);
        inside.clear();
        while let Some(start) = starts.next_if(|&s| s < end) {
            inside.push(start);
        }
        let continues = inside.first() != Some(&cluster.byte);
        let is_hyphen = |byte: u32| word[byte as usize..].starts_with(SOFT_HYPHEN);
        let shown = inside.iter().filter(|&&b| !is_hyphen(b)).count() + usize::from(continues);
        let step = (cluster.x1 - cluster.x0) / shown.max(1) as f32;
        let mut x = cluster.x0;
        if continues {
            x += step;
            match out.last_mut() {
                Some(last) => {
                    last.x0 = last.x0.min(cluster.x0);
                    last.x1 = last.x1.max(x);
                }
                None => out.push(Caret { byte: cluster.byte, x0: cluster.x0, x1: x }),
            }
        }
        for &byte in &inside {
            let x0 = x;
            if !is_hyphen(byte) {
                x += step;
            }
            out.push(Caret { byte, x0, x1: x });
        }
    }
    out
}

struct Stretch {
    start: usize,
    end: usize,
    face: u16,
    script: Option<Script>,
}

impl Face {
    fn is_named(&self, wanted: &str) -> bool {
        self.name.as_deref() == Some(wanted)
            || matches!(&self.family, FontFamily::Custom(n) if n.trim().to_lowercase() == wanted)
    }
}

impl TextMeasurer for FontSet {
    fn font_metrics(&self, font: &FontSpec) -> FontMetrics {
        if self.is_empty() {
            return crate::metrics::ProportionalMeasurer.font_metrics(font);
        }
        let em = self.with_chain(font, |state, chain| state.chains[chain].metrics);
        let s = clamp_font_size_px(font.size_px);
        FontMetrics {
            ascent: em.ascent * s,
            descent: em.descent * s,
            line_gap: em.line_gap * s,
            space_width: em.space_width * s,
            hyphen_width: em.hyphen_width * s,
            x_height: em.x_height * s,
        }
    }

    fn measure_str(&self, text: &str, font: &FontSpec) -> f32 {
        if self.is_empty() {
            return crate::metrics::ProportionalMeasurer.measure_str(text, font);
        }
        ShapedRun::new(text, font, self).width
    }

    fn measure_char(&self, ch: char, font: &FontSpec) -> f32 {
        self.measure_str(ch.encode_utf8(&mut [0; 4]), font)
    }

    fn shape_word(&self, word: &str, font: &FontSpec) -> Option<Arc<ShapedWord>> {
        if self.is_empty() {
            return None;
        }
        Some(self.with_chain(font, |state, chain| {
            if let Some(found) = state.chains[chain].words.get(word) {
                return Arc::clone(found);
            }
            let shaped = Arc::new(self.shape_uncached(state, chain, word));
            if word.len() <= MAX_CACHED_WORD_BYTES {
                if state.cached_words >= MAX_CACHED_WORDS {
                    state.chains.iter_mut().for_each(|c| c.words.clear());
                    state.cached_words = 0;
                }
                state.chains[chain].words.insert(word.into(), Arc::clone(&shaped));
                state.cached_words += 1;
            }
            shaped
        }))
    }

    fn shapes(&self) -> bool {
        !self.is_empty()
    }

    fn font_face(&self, id: FontId) -> Option<FontFace> {
        self.face(id)
    }

    fn line_height_em(&self, ch: char, font: &FontSpec) -> Option<f32> {
        if self.is_empty() {
            return None;
        }
        self.with_chain(font, |state, chain| {
            let mut buffer = [0; 4];
            let text: &str = ch.encode_utf8(&mut buffer);
            let faces = &state.chains[chain].faces;
            let face = faces.iter().find(|&&i| self.faces[usize::from(i)].covers(text))?;
            let m = self.faces[usize::from(*face)].metrics;
            Some(m.ascent + m.descent + m.line_gap)
        })
    }
}

/// A stretch of text in one style, in logical pixels from its left edge.
///
/// Layout, drawing, taps and highlights all go through this, so they agree.
pub(crate) struct ShapedRun {
    pub width: f32,
    pub size_px: f32,
    pub parts: Vec<RunPart>,
}

pub(crate) struct RunPart {
    pub byte: usize,
    pub x: f32,
    pub width: f32,
    /// `None` for a space.
    pub word: Option<Arc<ShapedWord>>,
}

impl ShapedRun {
    pub fn new(text: &str, font: &FontSpec, measurer: &dyn TextMeasurer) -> Self {
        let size_px = clamp_font_size_px(font.size_px);
        let mut run = Self {
            width: 0.0,
            size_px,
            parts: Vec::new(),
        };
        let mut space_width = None;
        // Width of a space after the last word.
        let mut space_after = None;
        let mut from = 0;
        while from < text.len() {
            let rest = &text[from..];
            let (len, width, word) = if rest.starts_with([' ', '\t', '\n']) {
                let mut space =
                    || *space_width.get_or_insert_with(|| measurer.font_metrics(font).space_width);
                let width = match (rest.as_bytes()[0], space_after.take()) {
                    (b'\t', _) => space() * 4.0,
                    (b' ', after) => after.unwrap_or_else(space),
                    _ => 0.0,
                };
                (1, width, None)
            } else {
                // No further than needed, so that a very long word is not searched again and again.
                let near = &rest.as_bytes()[..rest.len().min(MAX_WORD_BYTES + 1)];
                let len = near.iter().position(|b| matches!(b, b' ' | b'\t' | b'\n'));
                let len = len.unwrap_or_else(|| if rest.len() > MAX_WORD_BYTES { cut_long_word(rest) } else { rest.len() });
                let word = measurer.shape_word(&rest[..len], font).unwrap_or_default();
                if from > 0 && text.as_bytes()[from - 1] == b' ' {
                    if let Some(space) = run.parts.last_mut() {
                        space.width = (space.width + word.space_before * size_px).max(0.0);
                        run.width = space.x + space.width;
                    }
                }
                space_after = Some(word.space_after * size_px);
                (len, word.width * size_px, Some(word))
            };
            run.parts.push(RunPart {
                byte: from,
                x: run.width,
                width,
                word,
            });
            run.width += width;
            from += len;
        }
        run
    }

    /// Width of a space after the run, if it ends with a word.
    pub fn space_after(&self) -> Option<f32> {
        let word = self.parts.last()?.word.as_ref()?;
        Some(word.space_after * self.size_px)
    }

    /// Room to leave before a hyphen added after the run.
    pub fn hyphen_gap(&self) -> f32 {
        let word = self.parts.last().and_then(|p| p.word.as_ref());
        word.map_or(0.0, |w| w.hyphen_gap * self.size_px)
    }

    /// How much wider the run makes a space before it.
    pub fn space_before(&self) -> f32 {
        let word = self.parts.first().and_then(|p| p.word.as_ref());
        word.map_or(0.0, |w| w.space_before * self.size_px)
    }

    /// Make the run `width` wide by changing its spaces, as line breaking did.
    pub fn fit(mut self, width: f32) -> Self {
        let extra = width - self.width;
        let spaces: f32 = self.parts.iter().filter(|p| p.word.is_none()).map(|p| p.width).sum();
        if extra.abs() < 0.001 || spaces <= 0.0 {
            return self;
        }
        let scale = ((spaces + extra) / spaces).max(0.0);
        let mut x = 0.0;
        for part in &mut self.parts {
            part.x = x;
            if part.word.is_none() {
                part.width *= scale;
            }
            x += part.width;
        }
        self.width = x;
        self
    }

    /// Start of the piece of text at `x`, or of the nearest one if `x` is outside.
    pub fn byte_at(&self, x: f32) -> usize {
        let distance = |x0: f32, x1: f32| (x0 - x).max(x - x1).max(0.0);
        let mut best = (f32::INFINITY, 0);
        for (byte, x0, x1) in self.carets() {
            // A soft hyphen takes no space, so it cannot be pointed at.
            if x1 > x0 && distance(x0, x1) < best.0 {
                best = (distance(x0, x1), byte);
            }
        }
        best.1
    }

    /// Left and right edge of the pieces that `bytes` touches.
    pub fn extent(&self, bytes: std::ops::Range<usize>) -> Option<(f32, f32)> {
        let mut found: Option<(f32, f32)> = None;
        let mut carets = self.carets().peekable();
        while let Some((start, x0, x1)) = carets.next() {
            let end = carets.peek().map_or(usize::MAX, |next| next.0);
            if start < bytes.end && end > bytes.start {
                let all = found.get_or_insert((x0, x1));
                *all = (all.0.min(x0), all.1.max(x1));
            }
        }
        found
    }

    /// Selectable pieces in text order: `(byte, x0, x1)`.
    pub fn carets(&self) -> impl Iterator<Item = (usize, f32, f32)> + '_ {
        self.parts.iter().flat_map(move |part| {
            let space = part.word.is_none().then_some((part.byte, part.x, part.x + part.width));
            let word = part.word.iter().flat_map(move |word| {
                word.carets.iter().map(move |c| {
                    let x = |em: f32| part.x + em * self.size_px;
                    (part.byte + c.byte as usize, x(c.x0), x(c.x1))
                })
            });
            space.into_iter().chain(word)
        })
    }
}

/// One line of text, set outside any book, such as a title or a button.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SetLine {
    pub width: f32,
    /// Glyphs relative to the start of the line on its baseline. `item_index` is 0.
    pub runs: Vec<GlyphRun>,
}

/// Set `text` on one line. `tracking` is extra room after each letter, in ems. Kannada and
/// other scripts whose letters join ignore it.
pub fn set_line(text: &str, font: &FontSpec, fonts: &FontSet, tracking: f32) -> SetLine {
    let run = ShapedRun::new(text, font, fonts);
    let tracking = if text.chars().any(is_indic) { 0.0 } else { tracking * run.size_px };
    let mut line = SetLine::default();
    let mut added = 0.0;
    // Between letters only: neither inside one, nor after the last.
    let mut is_after_letter = false;
    for part in &run.parts {
        let Some(word) = &part.word else {
            if is_after_letter {
                added += tracking;
            }
            is_after_letter = true;
            continue;
        };
        let mut last_byte = None;
        for glyph in &word.glyphs {
            if last_byte != Some(glyph.byte) {
                if is_after_letter {
                    added += tracking;
                }
                last_byte = Some(glyph.byte);
                is_after_letter = true;
            }
            let positioned = PositionedGlyph {
                glyph_id: glyph.glyph_id,
                x: part.x + glyph.x * run.size_px + added,
                y: -glyph.y * run.size_px,
            };
            match line.runs.last_mut() {
                Some(last) if last.font == glyph.font => last.glyphs.push(positioned),
                _ => line.runs.push(GlyphRun {
                    item_index: 0,
                    font: glyph.font,
                    font_size_px: run.size_px,
                    glyphs: vec![positioned],
                }),
            }
        }
    }
    line.width = (run.width + added).max(0.0);
    line
}

/// Where to cut a word that is too long to shape in one go.
fn cut_long_word(word: &str) -> usize {
    let mut end = MAX_WORD_BYTES;
    while !word.is_char_boundary(end) {
        end -= 1;
    }
    // Not inside an akshara, unless one alone is longer than any real one.
    aksharas(&word[..end]).last().map(|(b, _)| b).filter(|&b| b > 0).unwrap_or(end)
}
