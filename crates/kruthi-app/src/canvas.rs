//! Drawing: text, rules, flat colour and pictures, in logical pixels.

use std::ops::Range;
use std::sync::{Arc, OnceLock};

use kruthi_core::{
    letters,
    set_line, FontFamily, FontSet, FontSpec, FontStyle, FontWeight, GlyphRun, SetLine,
    Spacing,    TextMeasurer,
};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Circle, Rect as KRect, RoundedRect, Shape, Stroke};
use vello_cpu::peniko::{Blob, Extend, FontData, ImageQuality, ImageSampler};
use vello_cpu::{Glyph, Image, ImageSource, Pixmap, RenderContext, Resources};

/// A colour with its opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ink(pub u32, pub f32);

impl Ink {
    pub const fn new(rgb: u32) -> Self {
        Self(rgb, 1.0)
    }

    pub fn faded(self, opacity: f32) -> Self {
        Self(self.0, self.1 * opacity.clamp(0.0, 1.0))
    }

    fn color(self) -> AlphaColor<Srgb> {
        let [_, r, g, b] = self.0.to_be_bytes();
        AlphaColor::from_rgba8(r, g, b, (self.1 * 255.0).round() as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn has(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn meet(&self, other: &Rect) -> Rect {
        let (x, y) = (self.x.max(other.x), self.y.max(other.y));
        let right = (self.x + self.w).min(other.x + other.w);
        let bottom = (self.y + self.h).min(other.y + other.h);
        Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }
}

/// The typefaces that a book can be read in. The app's own words are in [`Face::Hanken`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Face {
    #[default]
    Garamond,
    SourceSerif,
    /// Made for reading on screens.
    Literata,
    Hanken,
    /// Letters that are hard to mistake for each other, for weak eyesight.
    Atkinson,
    /// Heavy at the foot, which some people with dyslexia find easier.
    Dyslexic,
}

impl Face {
    pub const ALL: [Face; 6] = [
        Face::Garamond,
        Face::SourceSerif,
        Face::Literata,
        Face::Hanken,
        Face::Atkinson,
        Face::Dyslexic,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Face::Garamond => "EB Garamond",
            Face::SourceSerif => "Source Serif",
            Face::Literata => "Literata",
            Face::Hanken => "Hanken Grotesk",
            Face::Atkinson => "Atkinson Hyperlegible",
            Face::Dyslexic => "OpenDyslexic",
        }
    }

    /// Its name where there is little room.
    pub fn short_name(self) -> &'static str {
        match self {
            Face::Garamond => "Garamond",
            Face::Hanken => "Hanken",
            Face::Atkinson => "Atkinson",
            _ => self.name(),
        }
    }

    /// The name the engine knows this face by.
    pub fn family(self) -> FontFamily {
        FontFamily::Custom(self.name().to_lowercase())
    }

    /// Letters of Garamond are small for their size, so the others are set smaller.
    pub fn scale(self) -> f32 {
        match self {
            Face::Garamond => 1.0,
            Face::SourceSerif | Face::Hanken | Face::Atkinson => 0.86,
            Face::Literata => 0.82,
            Face::Dyslexic => 0.74,
        }
    }
}

/// The typefaces for Kannada, which stand beside whichever [`Face`] is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Kannada {
    #[default]
    Tiro,
    Benne,
    Anek,
}

impl Kannada {
    pub const ALL: [Kannada; 3] = [Kannada::Tiro, Kannada::Benne, Kannada::Anek];

    /// The name the engine knows this face by.
    fn name(self) -> &'static str {
        match self {
            Kannada::Tiro => "tiro kannada",
            Kannada::Benne => "benne",
            Kannada::Anek => "anek kannada",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Kannada::Tiro => "Tiro Kannada",
            Kannada::Benne => "Benne",
            Kannada::Anek => "Anek Kannada",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kannada::Tiro => "ಕನ್ನಡ · Tiro",
            Kannada::Benne => "ಕನ್ನಡ · Benne",
            Kannada::Anek => "ಕನ್ನಡ · Anek",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            Kannada::Tiro => "Tiro",
            Kannada::Benne => "Benne",
            Kannada::Anek => "Anek",
        }
    }
}

/// `face`, and `kannada` for the letters that it does not have.
pub fn families(face: Face, kannada: Kannada) -> FontFamily {
    FontFamily::Custom(format!("{},{}", face.name().to_lowercase(), kannada.name()))
}

macro_rules! font {
    ($name:literal) => {
        include_bytes!(concat!("../fonts/", $name))
    };
}

/// In the order in which they stand in for each other.
const FONT_FILES: &[(&[u8], Face)] = &[
    (font!("EBGaramond_400Regular.ttf"), Face::Garamond),
    (font!("EBGaramond_400Regular_Italic.ttf"), Face::Garamond),
    (font!("EBGaramond_700Bold.ttf"), Face::Garamond),
    (font!("EBGaramond_700Bold_Italic.ttf"), Face::Garamond),
    (font!("SourceSerif4_400Regular.ttf"), Face::SourceSerif),
    (font!("SourceSerif4_400Regular_Italic.ttf"), Face::SourceSerif),
    (font!("SourceSerif4_700Bold.ttf"), Face::SourceSerif),
    (font!("SourceSerif4_700Bold_Italic.ttf"), Face::SourceSerif),
    (font!("HankenGrotesk_400Regular.ttf"), Face::Hanken),
    (font!("HankenGrotesk_400Regular_Italic.ttf"), Face::Hanken),
    (font!("HankenGrotesk_700Bold.ttf"), Face::Hanken),
    (font!("HankenGrotesk_700Bold_Italic.ttf"), Face::Hanken),
    (font!("Literata_400Regular.ttf"), Face::Literata),
    (font!("Literata_400Regular_Italic.ttf"), Face::Literata),
    (font!("Literata_700Bold.ttf"), Face::Literata),
    (font!("Literata_700Bold_Italic.ttf"), Face::Literata),
    (font!("AtkinsonHyperlegibleNext_400Regular.ttf"), Face::Atkinson),
    (font!("AtkinsonHyperlegibleNext_400Regular_Italic.ttf"), Face::Atkinson),
    (font!("AtkinsonHyperlegibleNext_700Bold.ttf"), Face::Atkinson),
    (font!("AtkinsonHyperlegibleNext_700Bold_Italic.ttf"), Face::Atkinson),
    (font!("OpenDyslexic_400Regular.otf"), Face::Dyslexic),
    (font!("OpenDyslexic_400Regular_Italic.otf"), Face::Dyslexic),
    (font!("OpenDyslexic_700Bold.otf"), Face::Dyslexic),
    (font!("OpenDyslexic_700Bold_Italic.otf"), Face::Dyslexic),
];

const KANNADA_FILES: &[(&[u8], Kannada)] = &[
    (font!("TiroKannada_400Regular.ttf"), Kannada::Tiro),
    (font!("TiroKannada_400Regular_Italic.ttf"), Kannada::Tiro),
    (font!("Benne_400Regular.ttf"), Kannada::Benne),
    (font!("AnekKannada_300Light.ttf"), Kannada::Anek),
];

/// The fonts that come with the app, for the engine or for the app's own text.
///
/// Parsed once for the whole process and shared across engines without duplicating the font data.
pub fn font_set() -> FontSet {
    static SHARED: OnceLock<FontSet> = OnceLock::new();
    SHARED.get_or_init(build_font_set).shared()
}

fn build_font_set() -> FontSet {
    let mut set = FontSet::new().with_old_style_figures();
    // Garamond and Tiro Kannada also stand in for any face that a book asks for.
    let latin = FONT_FILES.iter().map(|&(data, face)| match face {
        Face::Garamond => (data, FontFamily::Serif),
        _ => (data, face.family()),
    });
    let kannada = KANNADA_FILES.iter().map(|&(data, face)| match face {
        Kannada::Tiro => (data, FontFamily::Serif),
        _ => (data, FontFamily::Custom(face.name().into())),
    });
    for (data, family) in latin.chain(kannada) {
        set.add(data.to_vec(), 0, family).expect("the app's own fonts can be read");
    }
    set
}

pub fn is_kannada(text: &str) -> bool {
    text.chars().any(|c| ('\u{C80}'..='\u{CFF}').contains(&c))
}

/// Whether `font_id` in [`font_set`] comes without a dedicated bold file (such as Kannada faces).
pub fn is_single_weight_font(font_id: u16) -> bool {
    usize::from(font_id) >= FONT_FILES.len()
}

/// Whether a decoded picture contains transparent pixels, so dark pages can give line-art a mat.
pub fn pixmap_has_transparency(picture: &Pixmap) -> bool {
    let data = picture.data();
    if data.is_empty() {
        return false;
    }
    let step = (data.len() / 512).max(1);
    data.iter().step_by(step).any(|px| px.a < 235)
}

/// How to set a line of the app's own text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Type {
    pub face: Face,
    pub kannada: Kannada,
    pub size: f32,
    pub tracking: f32,
    /// As a page has it. See [`Settings::spacing`](crate::settings::Settings::spacing).
    pub spacing: Spacing,
    /// How much thicker strokes are than in the font, in ems.
    pub bolder: f32,
}

impl Type {
    /// For the app's own words. Never smaller than 1, however small the window is that it was
    /// worked out for.
    pub const fn size(size: f32) -> Self {
        let size = if size >= 1.0 { size } else { 1.0 };
        // Anek is a light face, which is too faint for small words.
        let kannada = if size < 20.0 { Kannada::Tiro } else { Kannada::Anek };
        let spacing = Spacing { letter: 0.0, word: 0.0 };
        Self { face: Face::Hanken, kannada, size, tracking: 0.0, spacing, bolder: 0.0 }
    }

    /// For words from a book, and those that the person writes beside them.
    pub const fn page(size: f32) -> Self {
        Self::size(size).face(Face::Garamond).kannada(Kannada::Tiro)
    }

    pub const fn tracked(self, tracking: f32) -> Self {
        Self { tracking, ..self }
    }

    pub const fn face(self, face: Face) -> Self {
        Self { face, ..self }
    }

    pub const fn kannada(self, kannada: Kannada) -> Self {
        Self { kannada, ..self }
    }

    fn spec(&self) -> FontSpec {
        FontSpec::new(families(self.face, self.kannada), self.size, FontWeight::Normal, FontStyle::Normal)
            .spaced(self.spacing)
    }
}

/// Text setting for the app's own words.
pub struct Setter {
    set: FontSet,
    files: Vec<FontData>,
}

impl Default for Setter {
    fn default() -> Self {
        let latin = FONT_FILES.iter().map(|f| f.0);
        let files = latin
            .chain(KANNADA_FILES.iter().map(|f| f.0))
            .map(|data| FontData::new(Blob::new(Arc::new(data)), 0))
            .collect();
        Self { set: font_set(), files }
    }
}

impl Setter {
    pub fn line(&self, text: &str, t: Type) -> SetLine {
        set_line(text, &t.spec(), &self.set, t.tracking)
    }

    pub fn width(&self, text: &str, t: Type) -> f32 {
        self.line(text, t).width
    }

    /// Distance from the top of a line `height` tall to the baseline.
    pub fn baseline(&self, t: Type, height: f32) -> f32 {
        let m = self.set.font_metrics(&t.spec());
        (height - m.ascent - m.descent) * 0.5 + m.ascent
    }

    /// Baseline for a line that may hold Kannada subscript ottaksharas.
    pub fn baseline_for(&self, text: &str, t: Type, height: f32) -> f32 {
        let base = self.baseline(t, height);
        if is_kannada(text) { base - t.size * 0.11 } else { base }
    }

    /// Divide `text` into lines no wider than `width`.
    pub fn wrap(&self, text: &str, t: Type, width: f32) -> Vec<String> {
        let mut lines = Vec::new();
        for paragraph in text.split('\n').filter(|p| !p.trim().is_empty()) {
            let mut line = String::new();
            for word in paragraph.split_whitespace() {
                let longer = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
                if !line.is_empty() && self.width(&longer, t) > width {
                    lines.push(std::mem::replace(&mut line, word.to_string()));
                } else {
                    line = longer;
                }
            }
            lines.push(line);
        }
        lines
    }

    /// Divide text that is being typed into lines, as ranges of bytes. Every space is kept,
    /// and a word that is wider than a line is divided between letters.
    pub fn wrap_typed(&self, text: &str, t: Type, width: f32) -> Vec<Range<usize>> {
        let is_wide = |line: &str| self.width(line.trim_end(), t) > width;
        let mut lines = Vec::new();
        let (mut start, mut end) = (0, 0);
        for word in text.split_inclusive(char::is_whitespace) {
            let next = end + word.len();
            if end > start && is_wide(&text[start..next]) {
                lines.push(start..end);
                start = end;
            }
            end = next;
            while is_wide(&text[start..end]) {
                let cuts = letters(&text[start..end]).map(|(i, _)| start + i).skip(1);
                let Some(cut) = cuts.take_while(|&i| !is_wide(&text[start..i])).last() else { break };
                lines.push(start..cut);
                start = cut;
            }
        }
        lines.push(start..end);
        lines
    }

    /// Like [`Self::wrap`], with lines of about the same length, for titles.
    pub fn wrap_evenly(&self, text: &str, t: Type, width: f32) -> Vec<String> {
        let lines = self.wrap(text, t, width);
        if lines.len() < 2 {
            return lines;
        }
        let (mut low, mut high) = (width / lines.len() as f32 * 0.5, width);
        for _ in 0..8 {
            let middle = (low + high) * 0.5;
            let fits = self.wrap(text, t, middle);
            let is_narrow = fits.iter().all(|l| self.width(l, t) <= middle);
            if fits.len() <= lines.len() && is_narrow { high = middle } else { low = middle }
        }
        self.wrap(text, t, high)
    }

    /// `text`, or as much of it as fits in `width`.
    pub fn shorten(&self, text: &str, t: Type, width: f32) -> String {
        if self.width(text, t) <= width {
            return text.to_string();
        }
        if text.is_empty() || width <= 0.0 {
            return String::new();
        }
        let ends: Vec<usize> = letters(text).map(|(i, _)| i).collect();
        let cut = |i: usize| format!("{}…", text[..ends[i]].trim_end());
        let fits = |i: &usize| *i == 0 || self.width(&cut(*i), t) <= width;
        let (mut low, mut high) = (0, ends.len());
        while low + 1 < high {
            let middle = (low + high) / 2;
            if fits(&middle) { low = middle } else { high = middle }
        }
        cut(low)
    }
}

/// A shape with round corners, `inside` the edges of `r`.
fn rounded(r: Rect, radius: f32, inside: f32) -> BezPath {
    let (x, y) = (f64::from(r.x + inside), f64::from(r.y + inside));
    let (right, foot) = (f64::from(r.x + r.w - inside), f64::from(r.y + r.h - inside));
    RoundedRect::new(x, y, right, foot, f64::from(radius - inside)).to_path(0.05)
}

/// One frame being drawn.
/// Words that were drawn, for screen readers.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub area: Rect,
    pub text: String,
    pub size: f32,
}

/// Saved state of [`Canvas`] while drawing into an off-screen page layer.
pub struct LayerSaved {
    ctx: RenderContext,
    width: f32,
    height: f32,
    clips: Vec<Rect>,
    said: Option<Vec<Said>>,
}

pub struct Canvas {
    ctx: RenderContext,
    layer_ctx: Option<RenderContext>,
    resources: Resources,
    pub setter: Setter,
    scale: f32,
    pub width: f32,
    pub height: f32,
    clips: Vec<Rect>,
    /// Kept only while somebody listens.
    pub said: Option<Vec<Said>>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            ctx: RenderContext::new(1, 1),
            layer_ctx: None,
            resources: Resources::new(),
            setter: Setter::default(),
            scale: 1.0,
            width: 1.0,
            height: 1.0,
            clips: Vec::new(),
            said: None,
        }
    }
}

impl Canvas {
    /// Start a frame of `width` by `height` physical pixels.
    pub fn begin(&mut self, width: u16, height: u16, scale: f32) {
        if (self.ctx.width(), self.ctx.height()) == (width, height) {
            self.ctx.reset();
        } else {
            self.ctx = RenderContext::new(width, height);
        }
        self.scale = scale;
        self.width = f32::from(width) / scale;
        self.height = f32::from(height) / scale;
        self.clips.clear();
        self.said.iter_mut().for_each(Vec::clear);
        self.clips.push(Rect::new(0.0, 0.0, self.width, self.height));
    }

    /// How many words were drawn before now.
    pub fn said_so_far(&self) -> usize {
        self.said.as_ref().map_or(0, Vec::len)
    }

    pub fn finish(&mut self, target: &mut Pixmap) {
        self.ctx.flush();
        self.ctx.render(target, &mut self.resources);
    }

    /// Redirect subsequent drawing into a transparent off-screen `width` by `height` physical
    /// pixel buffer so static pages can be rasterised once and blitted across frames.
    pub fn begin_layer(&mut self, width: u16, height: u16) -> LayerSaved {
        let mut layer = match self.layer_ctx.take() {
            Some(mut ctx) if (ctx.width(), ctx.height()) == (width, height) => {
                ctx.reset();
                ctx
            }
            _ => RenderContext::new(width, height),
        };
        std::mem::swap(&mut self.ctx, &mut layer);
        let logical_w = f32::from(width) / self.scale;
        let logical_h = f32::from(height) / self.scale;
        LayerSaved {
            ctx: layer,
            width: std::mem::replace(&mut self.width, logical_w),
            height: std::mem::replace(&mut self.height, logical_h),
            clips: std::mem::replace(&mut self.clips, vec![Rect::new(0.0, 0.0, logical_w, logical_h)]),
            said: self.said.take(),
        }
    }

    /// Finish an off-screen layer started by [`Self::begin_layer`] and restore the main frame.
    pub fn finish_layer(&mut self, saved: LayerSaved) -> Arc<Pixmap> {
        let mut target = Pixmap::new(self.ctx.width(), self.ctx.height());
        self.ctx.flush();
        self.ctx.render(&mut target, &mut self.resources);
        let used = std::mem::replace(&mut self.ctx, saved.ctx);
        self.layer_ctx = Some(used);
        self.width = saved.width;
        self.height = saved.height;
        self.clips = saved.clips;
        self.said = saved.said;
        Arc::new(target)
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    /// The part of the window that can be drawn on.
    pub fn clip(&self) -> Rect {
        self.clips.last().copied().unwrap_or_default()
    }

    /// Whether anything in `r` would be seen.
    pub fn shows(&self, r: &Rect) -> bool {
        let seen = self.clip().meet(r);
        seen.w > 0.0 && seen.h > 0.0
    }

    pub fn push_clip(&mut self, r: Rect) {
        let r = self.clip().meet(&r);
        self.clips.push(r);
        self.ctx.reset_transform();
        let r = self.snapped(r);
        self.ctx.push_clip_rect(&r);
    }

    pub fn pop_clip(&mut self) {
        self.clips.pop();
        self.ctx.pop_clip();
    }

    /// In whole physical pixels, so that edges are sharp.
    fn snapped(&self, r: Rect) -> KRect {
        let snap = |v: f32| f64::from((v * self.scale).round());
        KRect::new(snap(r.x), snap(r.y), snap(r.x + r.w), snap(r.y + r.h))
    }

    pub fn fill(&mut self, r: Rect, ink: Ink) {
        if ink.1 <= 0.0 || !self.shows(&r) {
            return;
        }
        let rect = self.snapped(r);
        self.ctx.reset_transform();
        self.ctx.set_paint(ink.color());
        self.ctx.fill_rect(&rect);
    }

    /// A horizontal line one logical pixel thick, and at least one physical pixel.
    pub fn rule(&mut self, x: f32, y: f32, width: f32, ink: Ink) {
        let one = self.scale.round().max(1.0) / self.scale;
        self.fill(Rect::new(x, (y * self.scale).round() / self.scale, width, one), ink);
    }

    /// The hairline around covers, inside their edge.
    pub fn outline(&mut self, r: Rect, ink: Ink) {
        let one = self.scale.round().max(1.0) / self.scale;
        self.fill(Rect::new(r.x, r.y, r.w, one), ink);
        self.fill(Rect::new(r.x, r.y + r.h - one, r.w, one), ink);
        self.fill(Rect::new(r.x, r.y + one, one, r.h - 2.0 * one), ink);
        self.fill(Rect::new(r.x + r.w - one, r.y + one, one, r.h - 2.0 * one), ink);
    }

    /// Draw `text` with its baseline at `y`, and return its width.
    pub fn text(&mut self, x: f32, y: f32, text: &str, t: Type, ink: Ink) -> f32 {
        let line = self.setter.line(text, t);
        let around = Rect::new(x - t.size, y - t.size * 1.5, line.width + 2.0 * t.size, t.size * 2.5);
        if self.shows(&around) {
            for run in &line.runs {
                self.glyph_run(run, (x, y), t.bolder, ink);
            }
            let area = self.clip().meet(&Rect::new(x, y - t.size * 0.8, line.width, t.size));
            if let Some(said) = self.said.as_mut().filter(|_| area.w > 0.0 && area.h > 0.0 && ink.1 > 0.0) {
                said.push(Said { area, text: text.trim().to_string(), size: t.size });
            }
        }
        line.width
    }

    /// Draw `text` as CSS would in a line box `height` tall whose top is at `top`.
    pub fn text_in(&mut self, x: f32, top: f32, height: f32, text: &str, t: Type, ink: Ink) -> f32 {
        let baseline = top + self.setter.baseline(t, height);
        self.text(x, baseline, text, t, ink)
    }

    pub fn glyphs(&mut self, runs: &[GlyphRun], x: f32, y: f32, ink: Ink) {
        if ink.1 <= 0.0 {
            return;
        }
        for run in runs {
            self.glyph_run(run, (x, y), 0.0, ink);
        }
    }

    /// Draw a run from its start at `(x, y)`, with strokes `bolder` ems thicker than in the font.
    pub fn glyph_run(&mut self, run: &GlyphRun, (x, y): (f32, f32), bolder: f32, ink: Ink) {
        self.glyph_batch(std::slice::from_ref(run), (x, y), bolder, ink);
    }

    /// Draw multiple runs sharing one font, size and colour in a single `vello_cpu` call.
    pub fn glyph_batch(&mut self, runs: &[GlyphRun], (x, y): (f32, f32), bolder: f32, ink: Ink) {
        let Some(first) = runs.first() else { return };
        // Files have one weight each, so fonts are numbered as files are.
        let Some(font) = self.setter.files.get(usize::from(first.font.0)) else { return };
        let s = self.scale;
        let size = first.font_size_px * s;
        // Baselines on whole pixels, as letters look uneven otherwise.
        let glyphs = runs.iter().flat_map(|run| {
            run.glyphs.iter().map(move |g| Glyph {
                id: g.glyph_id,
                x: (x + g.x) * s,
                y: ((y + g.y) * s).round(),
            })
        });
        self.ctx.reset_transform();
        self.ctx.set_paint(ink.color());
        // A glyph that cannot be drawn is left out, as there is nothing better to show.
        let _ = self
            .ctx
            .glyph_run(&mut self.resources, font)
            .font_size(size)
            .hint(false)
            .fill_glyphs(glyphs.clone());
        if bolder > 0.0 {
            // Half of the line around a letter is outside it.
            self.ctx.set_stroke(Stroke::new(f64::from(bolder * size)));
            let _ = self
                .ctx
                .glyph_run(&mut self.resources, font)
                .font_size(size)
                .hint(false)
                .stroke_glyphs(glyphs);
        }
    }

    /// Draw `text` from the top down, as on the spine of a book, around the line at `x`.
    pub fn text_down(&mut self, x: f32, top: f32, text: &str, t: Type, ink: Ink) {
        let line = self.setter.line(text, t);
        if ink.1 <= 0.0 || !self.shows(&Rect::new(x - t.size, top, 2.0 * t.size, line.width)) {
            return;
        }
        let s = self.scale;
        // Capitals are about 0.7 of the size, and stand to the right of the baseline.
        let start = (f64::from(((x - t.size * 0.35) * s).round()), f64::from(top * s));
        let turned = Affine::translate(start) * Affine::rotate(std::f64::consts::FRAC_PI_2);
        for run in &line.runs {
            let Some(font) = self.setter.files.get(usize::from(run.font.0)) else { continue };
            let glyphs = run.glyphs.iter().map(|g| Glyph { id: g.glyph_id, x: g.x * s, y: g.y * s });
            self.ctx.set_transform(turned);
            self.ctx.set_paint(ink.color());
            // As in `glyph_run`.
            let _ = self
                .ctx
                .glyph_run(&mut self.resources, font)
                .font_size(run.font_size_px * s)
                .hint(false)
                .fill_glyphs(glyphs);
        }
        self.ctx.reset_transform();
    }

    /// Draw lines `width` thick through points that are given in logical pixels.
    fn stroke(&mut self, path: &BezPath, width: f32, ink: Ink) {
        self.ctx.set_transform(Affine::scale(f64::from(self.scale)));
        self.ctx.set_paint(ink.color());
        self.ctx.set_stroke(Stroke::new(f64::from(width)));
        self.ctx.stroke_path(path);
        self.ctx.reset_transform();
    }

    pub fn ring(&mut self, (x, y): (f32, f32), radius: f32, width: f32, ink: Ink) {
        let circle = Circle::new((f64::from(x), f64::from(y)), f64::from(radius));
        self.stroke(&circle.to_path(0.05), width, ink);
    }

    pub fn disc(&mut self, (x, y): (f32, f32), radius: f32, ink: Ink) {
        let circle = Circle::new((f64::from(x), f64::from(y)), f64::from(radius));
        self.ctx.set_transform(Affine::scale(f64::from(self.scale)));
        self.ctx.set_paint(ink.color());
        self.ctx.fill_path(&circle.to_path(0.05));
        self.ctx.reset_transform();
    }

    /// A line around a shape with round corners, inside its edge.
    pub fn round_outline(&mut self, r: Rect, radius: f32, width: f32, ink: Ink) {
        self.stroke(&rounded(r, radius, width * 0.5), width, ink);
    }

    pub fn round_fill(&mut self, r: Rect, radius: f32, ink: Ink) {
        self.ctx.set_transform(Affine::scale(f64::from(self.scale)));
        self.ctx.set_paint(ink.color());
        self.ctx.fill_path(&rounded(r, radius, 0.0));
        self.ctx.reset_transform();
    }

    /// Lines from point to point, around a middle.
    pub fn sign(&mut self, (x, y): (f32, f32), points: &[(f32, f32)], ink: Ink) {
        let at = |p: &(f32, f32)| (f64::from(x + p.0), f64::from(y + p.1));
        let mut path = BezPath::new();
        let mut points = points.iter();
        if let Some(first) = points.next() {
            path.move_to(at(first));
            points.for_each(|p| path.line_to(at(p)));
            self.stroke(&path, 1.5, ink);
        }
    }

    /// A filled shape with straight edges, around a middle.
    pub fn shape(&mut self, (x, y): (f32, f32), points: &[(f32, f32)], ink: Ink) {
        let mut path = BezPath::new();
        for (i, p) in points.iter().enumerate() {
            let at = (f64::from(x + p.0), f64::from(y + p.1));
            if i == 0 { path.move_to(at) } else { path.line_to(at) }
        }
        path.close_path();
        self.ctx.set_transform(Affine::scale(f64::from(self.scale)));
        self.ctx.set_paint(ink.color());
        self.ctx.fill_path(&path);
        self.ctx.reset_transform();
    }

    /// The signs for searching and adding, around a middle.
    pub fn magnifier(&mut self, (x, y): (f32, f32), ink: Ink) {
        self.ring((x - 1.5, y - 1.5), 5.5, 1.5, ink);
        let mut handle = BezPath::new();
        handle.move_to((f64::from(x) + 2.6, f64::from(y) + 2.6));
        handle.line_to((f64::from(x) + 7.0, f64::from(y) + 7.0));
        self.stroke(&handle, 1.5, ink);
    }

    pub fn plus(&mut self, (x, y): (f32, f32), ink: Ink) {
        self.fill(Rect::new(x - 7.0, y - 0.75, 14.0, 1.5), ink);
        self.fill(Rect::new(x - 0.75, y - 7.0, 1.5, 14.0), ink);
    }

    pub fn picture(&mut self, picture: &Arc<Pixmap>, r: Rect, opacity: f32) {
        if opacity <= 0.0 || !self.shows(&r) {
            return;
        }
        let rect = self.snapped(r);
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return;
        }
        let (pw, ph) = (f64::from(picture.width()), f64::from(picture.height()));
        let is_exact = (rect.width() - pw).abs() < 1.5 && (rect.height() - ph).abs() < 1.5;
        let fit = if is_exact {
            Affine::translate(rect.origin().to_vec2())
        } else {
            Affine::translate(rect.origin().to_vec2())
                * Affine::scale_non_uniform(rect.width() / pw, rect.height() / ph)
        };
        self.ctx.reset_transform();
        self.ctx.set_paint_transform(fit);
        self.ctx.set_paint(Image {
            image: ImageSource::Pixmap(Arc::clone(picture)),
            sampler: ImageSampler {
                x_extend: Extend::Pad,
                y_extend: Extend::Pad,
                quality: if is_exact { ImageQuality::Low } else { ImageQuality::Medium },
                alpha: opacity,
            },
        });
        self.ctx.fill_rect(&rect);
        self.ctx.reset_paint_transform();
    }
}
