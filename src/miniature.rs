//! Rasterizes a whole terminal into one small texture, away from the UI thread.
//! GPUI can then scale that texture on every animation frame without shaping
//! text again. Colors, metrics and glyph coverage follow `paint.rs` and GPUI's
//! own renderer, so a miniature and the terminal it stands for look the same.
use std::{collections::HashMap, sync::Arc};

use alacritty_terminal::{
    term::cell::Flags,
    vte::ansi::{CursorShape, NamedColor},
};
use fontdb::{Database, Family, ID, Query, Style, Weight};
use image::RgbaImage;
use swash::{
    CacheKey, FontRef, GlyphId,
    proxy::CharmapProxy,
    scale::{Render, ScaleContext, Source, StrikeWith, image::Content},
    text::{Codepoint, Script},
    zeno::{Mask, Origin, Vector},
};

use crate::{
    contrast::CellColors,
    terminal::{Screen, Size},
    theme::{Theme, rgb24},
};

/// The longest texture side, in physical pixels.
const MAX_SIDE: f32 = 1024.;
/// Horizontal glyph positions per pixel, as in GPUI.
const PHASES: usize = 4;
/// Font sizes are shared in steps of 1/16 px. Resizing a pane by a column
/// mostly reuses the glyphs of its previous size.
const SIZE_STEPS: f32 = 16.;
/// Limits for one of the two glyph cache generations.
const PAGE_BYTES: usize = 2 << 20;
const PAGE_GLYPHS: usize = 16 * 1024;
/// Characters whose font has been looked up.
const MAX_RESOLVED: usize = 16 * 1024;
/// Hinting smaller text gains nothing, and near half a pixel it erases glyphs.
const MIN_HINTED: f32 = 4.;
const BRIGHTNESS_STEPS: usize = 64;

const BOLD: u8 = 1;
const ITALIC: u8 = 2;

/// Same order as `paint::Fonts::load`.
const DEFAULT_FAMILIES: [&str; 6] = [
    "JetBrainsMono Nerd Font",
    "JetBrains Mono",
    "Iosevka",
    "Adwaita Mono",
    "DejaVu Sans Mono",
    "Liberation Mono",
];
/// Same order as the text system below GPUI on Linux.
const FALLBACK_FAMILIES: [&str; 9] = [
    "Noto Sans",
    "DejaVu Sans",
    "FreeSans",
    "Noto Sans Mono",
    "DejaVu Sans Mono",
    "FreeMono",
    "Noto Sans Symbols",
    "Noto Sans Symbols2",
    "Noto Color Emoji",
];

/// Preview content in physical pixels. Reserve a one-pixel border inside
/// the texture budget so filtering won't sample neighboring atlas tiles.
pub(crate) fn content_size(size: Size, limit: f32) -> (usize, usize) {
    let width = size.columns.max(1) as f32 * f32::from(size.width.max(1));
    let height = size.rows.max(1) as f32 * f32::from(size.height.max(1));
    let scale = ((limit.clamp(3., MAX_SIDE) - 2.) / width.max(height)).min(1.);
    let pixels = |v: f32| (v * scale).round().max(1.) as usize;
    (pixels(width), pixels(height))
}

/// Reuse one rasterizer for many terminals: it keeps fonts and glyphs between
/// calls. System fonts are only read by the first `render`.
pub struct Rasterizer {
    fonts: Option<Fonts>,
    glyphs: Glyphs,
    context: ScaleContext,
    coverage: Vec<[u8; 256]>,
}

impl Rasterizer {
    pub fn new() -> Self {
        Self {
            fonts: None,
            glyphs: Glyphs::default(),
            context: ScaleContext::new(),
            coverage: coverage_tables(),
        }
    }

    /// Expose just the visible pixels for comparisons in the raster tests.
    #[cfg(test)]
    pub fn render(&mut self, screen: &Screen, theme: Theme, family: &str) -> RgbaImage {
        let image = self.render_limited(screen, theme, family, 512.);
        image::imageops::crop_imm(&image, 1, 1, image.width() - 2, image.height() - 2).to_image()
    }

    /// Opaque BGRA with one extra copy of the outer pixels on each side.
    pub fn render_limited(
        &mut self,
        screen: &Screen,
        theme: Theme,
        family: &str,
        limit: f32,
    ) -> RgbaImage {
        let fonts = self.fonts.get_or_insert_with(|| {
            let mut db = Database::new();
            db.load_system_fonts();
            Fonts::new(db)
        });
        if fonts.select(family) {
            self.glyphs = Glyphs::default();
        }

        let columns = screen.size.columns.max(1);
        let rows = screen.size.rows.max(1);
        let (width, height) = content_size(screen.size, limit);
        let mut canvas = Canvas::new(width, height);
        // Rounding the texture must not leave a strip beside the last cell.
        let cell_w = canvas.width as f32 / columns as f32;
        let cell_h = canvas.height as f32 / rows as f32;

        // The cell width is the font's advance rounded to whole pixels, so it
        // recovers the font size that `Screen` doesn't store.
        let size =
            ((cell_w / fonts.advance * SIZE_STEPS).round() as u32).max(SIZE_STEPS as u32 / 2);
        let em = size as f32 / SIZE_STEPS;
        let ascent = fonts.ascent * em;
        let descent = fonts.descent * em;
        let baseline = (cell_h - ascent - descent) / 2. + ascent;
        let underline = baseline + descent * 0.618;
        let strikeout = (ascent * 0.5 + baseline) * 0.5;

        let default_bg = screen.colors[NamedColor::Background]
            .map(rgb24)
            .unwrap_or(theme.background);
        canvas.fill(0..canvas.width, 0..canvas.height, default_bg);

        let mut colors = CellColors::new(theme, &screen.colors, default_bg);
        let mut inks = Vec::with_capacity(columns);
        for (y, row) in screen.cells.chunks(columns).take(rows).enumerate() {
            let top = y as f32 * cell_h;
            let vertical = edge(top)..edge(top + cell_h);

            inks.clear();
            let mut span = (0, default_bg);
            for (x, cell) in row.iter().enumerate() {
                let (mut fg, mut bg) = colors.resolve(cell);
                let mut hidden = cell.flags.contains(Flags::HIDDEN);
                if screen.selected(x, y) {
                    fg = theme.selection_text;
                    bg = theme.selection;
                    hidden = false;
                }
                if span.1 != bg {
                    if span.1 != default_bg {
                        let cells = edge(span.0 as f32 * cell_w)..edge(x as f32 * cell_w);
                        canvas.fill(cells, vertical.clone(), span.1);
                    }
                    span = (x, bg);
                }
                inks.push((!hidden).then_some(fg));
            }
            if span.1 != default_bg {
                let cells = edge(span.0 as f32 * cell_w)..edge(row.len() as f32 * cell_w);
                canvas.fill(cells, vertical, span.1);
            }

            let pen_y = snap(top + baseline);
            for (x, (cell, ink)) in row.iter().zip(&inks).enumerate() {
                let Some(ink) = *ink else { continue };
                let left = x as f32 * cell_w;
                let mut ch = cell.c;
                if ch.is_control() || cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                    ch = ' ';
                }
                let marks = cell.zerowidth().unwrap_or_default();
                if ch != ' ' || !marks.is_empty() {
                    let steps = snap(left * PHASES as f32);
                    let pen_x = steps.div_euclid(PHASES as i32);
                    let phase = steps.rem_euclid(PHASES as i32) as usize;
                    let mut style = 0;
                    if cell.flags.contains(Flags::BOLD) {
                        style |= BOLD;
                    }
                    if cell.flags.contains(Flags::ITALIC) {
                        style |= ITALIC;
                    }
                    let table = &self.coverage[brightness(ink)];
                    let mut draw = |ch: char| {
                        if ch == ' ' {
                            return;
                        }
                        let key = Key { ch, style, size };
                        let (glyph, pixels) = self
                            .glyphs
                            .get(key, phase, || rasterize(fonts, &mut self.context, key));
                        canvas.glyph(pen_x, pen_y, glyph, pixels, ink, table);
                    };
                    // Accents that Unicode can't compose are simply overlaid.
                    // Placing them exactly takes a shaper and is invisible here.
                    let mut loose = 0;
                    for &mark in marks {
                        match unicode_normalization::char::compose(ch, mark) {
                            Some(c) if loose == 0 => ch = c,
                            _ => loose += 1,
                        }
                    }
                    draw(ch);
                    for &mark in &marks[marks.len() - loose..] {
                        if !invisible(mark) {
                            draw(mark);
                        }
                    }
                }
                let cells = edge(left)..edge(left + cell_w);
                if cell.flags.intersects(Flags::ALL_UNDERLINES) {
                    let y = edge(top + underline);
                    canvas.fill(cells.clone(), y..y + 1, ink);
                }
                if cell.flags.contains(Flags::STRIKEOUT) {
                    let y = edge(top + strikeout);
                    canvas.fill(cells, y..y + 1, ink);
                }
            }
        }

        let (x, y, shape) = screen.cursor;
        if x < columns && y < rows && shape != CursorShape::Hidden {
            let color = screen.colors[NamedColor::Cursor]
                .map(rgb24)
                .unwrap_or(theme.cursor);
            let (left, top) = (x as f32 * cell_w, y as f32 * cell_h);
            canvas.outline(
                edge(left)..edge(left + cell_w * screen.cursor_columns() as f32),
                edge(top)..edge(top + cell_h),
                color,
                173, // 68%, as in `paint.rs`
            );
        }
        canvas.finish()
    }
}

fn edge(v: f32) -> usize {
    v.round() as usize
}

/// GPUI's rounding for glyph origins: exact halves go toward zero.
fn snap(v: f32) -> i32 {
    (v - 0.5).ceil() as i32
}

fn invisible(c: char) -> bool {
    matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}')
}

fn brightness(color: u32) -> usize {
    let channel = |shift: u32| ((color >> shift) & 255) as f32;
    let luma = channel(16) * 0.3 + channel(8) * 0.59 + channel(0) * 0.11;
    (luma / 255. * BRIGHTNESS_STEPS as f32).round() as usize
}

/// GPUI's grayscale contrast and gamma correction (`shaders.wgsl`) at its
/// defaults, contrast 1.0 and gamma 1.8. It depends on the text brightness.
/// Without it, dark text on light themes would look washed out.
fn coverage_tables() -> Vec<[u8; 256]> {
    const NORM_A: f32 = 65536. / (255. * 255.);
    const NORM_B: f32 = 256. / 255.;
    let gamma = [
        0.1469 * NORM_A,
        -0.8911 * NORM_B,
        1.4644 * NORM_A,
        -0.3234 * NORM_B,
    ];
    (0..=BRIGHTNESS_STEPS)
        .map(|step| {
            let b = step as f32 / BRIGHTNESS_STEPS as f32;
            let k = (4. * (0.75 - b)).clamp(0., 1.);
            std::array::from_fn(|i| {
                let a = i as f32 / 255.;
                let a = a * (k + 1.) / (a * k + 1.);
                let correction = (gamma[0] * b + gamma[1]) * a + gamma[2] * b + gamma[3];
                let a = a + a * (1. - a) * correction;
                (a.clamp(0., 1.) * 255.).round() as u8
            })
        })
        .collect()
}

fn bgr(color: u32) -> [u8; 3] {
    [color as u8, (color >> 8) as u8, (color >> 16) as u8]
}

fn blend(pixel: &mut [u8], color: [u8; 3], alpha: u8) {
    let a = u32::from(alpha);
    for (below, above) in pixel.iter_mut().zip(color) {
        *below = ((u32::from(*below) * (255 - a) + u32::from(above) * a + 127) / 255) as u8;
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![255; (width + 2) * (height + 2) * 4],
        }
    }

    fn row(&mut self, y: usize, x: std::ops::Range<usize>) -> &mut [u8] {
        let start = (y + 1) * (self.width + 2) + 1;
        &mut self.pixels[(start + x.start) * 4..(start + x.end) * 4]
    }

    fn fill(&mut self, x: std::ops::Range<usize>, y: std::ops::Range<usize>, color: u32) {
        let x = x.start.min(self.width)..x.end.min(self.width);
        let [b, g, r] = bgr(color);
        for y in y.start..y.end.min(self.height) {
            for pixel in self.row(y, x.clone()).as_chunks_mut::<4>().0 {
                *pixel = [b, g, r, 255];
            }
        }
    }

    fn outline(
        &mut self,
        x: std::ops::Range<usize>,
        y: std::ops::Range<usize>,
        color: u32,
        alpha: u8,
    ) {
        // Cells of an extremely dense grid can round to nothing.
        let visible = |range: std::ops::Range<usize>, limit: usize| {
            let start = range.start.min(limit - 1);
            start..range.end.clamp(start + 1, limit)
        };
        let (x, y) = (visible(x, self.width), visible(y, self.height));
        let color = bgr(color);
        let (first, last) = (y.start, y.end - 1);
        for y in y {
            let line = self.row(y, x.clone());
            let width = line.len() / 4;
            for (i, pixel) in line.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if y == first || y == last || i == 0 || i + 1 == width {
                    blend(&mut pixel[..3], color, alpha);
                }
            }
        }
    }

    fn glyph(
        &mut self,
        pen_x: i32,
        pen_y: i32,
        glyph: Glyph,
        pixels: &[u8],
        ink: u32,
        coverage: &[u8; 256],
    ) {
        let left = pen_x + glyph.left;
        let top = pen_y - glyph.top;
        let x0 = left.clamp(0, self.width as i32);
        let x1 = (left + glyph.width as i32).clamp(x0, self.width as i32);
        let y0 = top.clamp(0, self.height as i32);
        let y1 = (top + glyph.height as i32).clamp(y0, self.height as i32);
        if x0 == x1 {
            return;
        }
        let ink = bgr(ink);
        let bytes = if glyph.color { 4 } else { 1 };
        for y in y0..y1 {
            let row = (y - top) as usize * glyph.width;
            let from = (row + (x0 - left) as usize) * bytes;
            let to = (row + (x1 - left) as usize) * bytes;
            let source = &pixels[from..to];
            let target = self
                .row(y as usize, x0 as usize..x1 as usize)
                .as_chunks_mut::<4>()
                .0
                .iter_mut();
            if glyph.color {
                for (pixel, rgba) in target.zip(source.as_chunks::<4>().0) {
                    blend(&mut pixel[..3], [rgba[2], rgba[1], rgba[0]], rgba[3]);
                }
            } else {
                for (pixel, &a) in target.zip(source) {
                    if a != 0 {
                        blend(&mut pixel[..3], ink, coverage[a as usize]);
                    }
                }
            }
        }
    }

    fn finish(mut self) -> RgbaImage {
        // Duplicate the edges in place. A scaled-up image can sample half a
        // texel past the visible rectangle even when clipped exactly to it.
        let stride = (self.width + 2) * 4;
        let bottom = stride * (self.height + 1);
        for row in self.pixels[stride..bottom].chunks_exact_mut(stride) {
            row.copy_within(4..8, 0);
            row.copy_within(stride - 8..stride - 4, stride - 4);
        }
        self.pixels.copy_within(stride..2 * stride, 0);
        self.pixels.copy_within(bottom - stride..bottom, bottom);
        RgbaImage::from_raw(
            (self.width + 2) as u32,
            (self.height + 2) as u32,
            self.pixels,
        )
        .expect("the canvas holds four bytes per pixel")
    }
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct Key {
    ch: char,
    style: u8,
    size: u32,
}

#[derive(Clone, Copy, Default)]
struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    color: bool,
    start: usize,
}

impl Glyph {
    fn end(self) -> usize {
        self.start + self.width * self.height * if self.color { 4 } else { 1 }
    }
}

/// One character at every horizontal phase.
type Phases = [Glyph; PHASES];

#[derive(Default)]
struct Page {
    glyphs: HashMap<Key, Phases>,
    pixels: Vec<u8>,
}

/// Two generations bound the cache. When the recent page is full, it replaces
/// the older one. Glyphs still in use move back to the recent page on access.
#[derive(Default)]
struct Glyphs {
    recent: Page,
    older: Page,
}

impl Glyphs {
    fn get(
        &mut self,
        key: Key,
        phase: usize,
        draw: impl FnOnce() -> (Phases, Vec<u8>),
    ) -> (Glyph, &[u8]) {
        let glyph = match self.recent.glyphs.get(&key) {
            Some(phases) => phases[phase],
            None => {
                let (phases, pixels) = match self.older.glyphs.get(&key) {
                    Some(phases) => {
                        let start = phases[0].start;
                        let end = phases[PHASES - 1].end();
                        let phases = phases.map(|g| Glyph {
                            start: g.start - start,
                            ..g
                        });
                        (phases, self.older.pixels[start..end].to_vec())
                    }
                    None => draw(),
                };
                self.insert(key, phases, &pixels)[phase]
            }
        };
        (glyph, &self.recent.pixels[glyph.start..glyph.end()])
    }

    fn insert(&mut self, key: Key, phases: Phases, pixels: &[u8]) -> Phases {
        let page = &self.recent;
        if !page.glyphs.is_empty()
            && (page.glyphs.len() >= PAGE_GLYPHS || page.pixels.len() + pixels.len() > PAGE_BYTES)
        {
            self.older = std::mem::take(&mut self.recent);
        }
        let start = self.recent.pixels.len();
        let phases = phases.map(|g| Glyph {
            start: start + g.start,
            ..g
        });
        self.recent.pixels.extend_from_slice(pixels);
        self.recent.glyphs.insert(key, phases);
        phases
    }
}

fn rasterize(fonts: &mut Fonts, context: &mut ScaleContext, key: Key) -> (Phases, Vec<u8>) {
    let mut phases = Phases::default();
    let mut pixels = Vec::new();
    let Some((face, id)) = fonts.resolve(key.ch, key.style) else {
        return (phases, pixels);
    };
    let font = face.font();
    let size = key.size as f32 / SIZE_STEPS;
    let mut scaler = context
        .builder(font)
        .size(size)
        .hint(size >= MIN_HINTED)
        .build();
    let color = Render::new(&[
        Source::ColorOutline(0),
        Source::ColorBitmap(StrikeWith::BestFit),
    ])
    .render(&mut scaler, id);
    let outline = match color {
        Some(_) => None,
        None => scaler.scale_outline(id),
    };
    if let Some(outline) = outline {
        // Hinting takes most of the time, so do it once for all phases.
        for (i, glyph) in phases.iter_mut().enumerate() {
            let offset = Vector::new(i as f32 / PHASES as f32, 0.);
            let (mask, placement) = Mask::new(outline.path())
                .origin(Origin::BottomLeft)
                .offset(offset)
                .render_offset(offset)
                // zeno only knows the height, and thus `top`, after this call.
                .inspect(|_, _, _| {})
                .render();
            *glyph = Glyph {
                left: placement.left,
                top: placement.top,
                width: placement.width as usize,
                height: placement.height as usize,
                color: false,
                start: pixels.len(),
            };
            pixels.extend(mask);
        }
    } else {
        // GPUI only accepts bitmap strikes of the exact size. A miniature
        // almost never has one, so bitmap fonts need the nearest one instead.
        let image = color.or_else(|| {
            Render::new(&[Source::Bitmap(StrikeWith::BestFit)]).render(&mut scaler, id)
        });
        if let Some(image) = image {
            phases = [Glyph {
                left: image.placement.left,
                top: image.placement.top,
                width: image.placement.width as usize,
                height: image.placement.height as usize,
                color: image.content == Content::Color,
                start: 0,
            }; PHASES];
            pixels = image.data;
        }
    }
    if phases.iter().any(|glyph| glyph.end() > pixels.len()) {
        return Default::default();
    }

    // Combining marks without an advance are drawn left of the pen, over the
    // character before it. Here the pen is still at the start of that cell.
    if font.glyph_metrics(&[]).advance_width(id) == 0. {
        for glyph in &mut phases {
            if glyph.left * 2 + (glyph.width as i32) < 0 {
                glyph.left += (fonts.advance * size).round() as i32;
            }
        }
    }
    (phases, pixels)
}

struct Face {
    data: Arc<dyn AsRef<[u8]> + Send + Sync>,
    offset: u32,
    key: CacheKey,
    charmap: CharmapProxy,
}

impl Face {
    fn font(&self) -> FontRef<'_> {
        FontRef {
            data: (*self.data).as_ref(),
            offset: self.offset,
            key: self.key,
        }
    }

    fn glyph(&self, ch: char) -> Option<GlyphId> {
        let id = self.charmap.materialize(&self.font()).map(ch);
        (id != 0).then_some(id)
    }
}

struct Fonts {
    db: Database,
    /// Every installed face, in the order used to search for rare characters.
    ids: Vec<ID>,
    /// Faces are mapped, not read, so the kernel can drop their pages.
    faces: HashMap<ID, Option<Face>>,
    han: &'static str,
    family: Option<String>,
    /// Indexed by `BOLD | ITALIC`.
    styles: [Option<ID>; 4],
    resolved: HashMap<(char, u8), Option<(ID, GlyphId)>>,
    /// In ems.
    advance: f32,
    ascent: f32,
    descent: f32,
}

impl Fonts {
    fn new(db: Database) -> Self {
        let mut ids: Vec<_> = db
            .faces()
            .map(|f| {
                let distance = f.weight.0.abs_diff(400);
                (f.style != Style::Normal, distance, !f.monospaced, f.id)
            })
            .collect();
        ids.sort_by_key(|&(slanted, weight, proportional, _)| (slanted, weight, proportional));
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .find_map(|name| std::env::var(name).ok().filter(|v| !v.is_empty()))
            .unwrap_or_default();
        Self {
            db,
            ids: ids.into_iter().map(|(.., id)| id).collect(),
            faces: HashMap::new(),
            han: match locale.get(..5) {
                Some("zh_HK") => "Noto Sans CJK HK",
                Some("zh_TW") => "Noto Sans CJK TC",
                Some(s) if s.starts_with("ja") => "Noto Sans CJK JP",
                Some(s) if s.starts_with("ko") => "Noto Sans CJK KR",
                _ => "Noto Sans CJK SC",
            },
            family: None,
            styles: [None; 4],
            resolved: HashMap::new(),
            advance: 0.6,
            ascent: 1.,
            descent: 0.3,
        }
    }

    /// Returns whether the family differs from the last call.
    fn select(&mut self, family: &str) -> bool {
        if self.family.as_deref() == Some(family) {
            return false;
        }
        self.family = Some(family.to_owned());
        self.resolved.clear();

        let text =
            |fonts: &mut Self, id: ID| fonts.face(id).is_some_and(|face| face.glyph('m').is_some());
        let generic = self.db.family_name(&Family::Monospace).to_owned();
        let name = std::iter::once(family)
            .chain(DEFAULT_FAMILIES)
            .chain([generic.as_str()])
            .find(|name| self.query(name, 0).is_some_and(|id| text(self, id)))
            .map(str::to_owned);
        self.styles = match name {
            Some(name) => std::array::from_fn(|style| self.query(&name, style as u8)),
            None => {
                let mut candidates = self.ids.clone();
                candidates.sort_by_key(|&id| self.db.face(id).is_none_or(|f| !f.monospaced));
                [candidates.into_iter().find(|&id| text(self, id)); 4]
            }
        };

        if let Some(font) = self.styles[0].and_then(|id| self.face(id)).map(Face::font) {
            let metrics = font.metrics(&[]);
            let em = f32::from(metrics.units_per_em.max(1));
            let zero = font.charmap().map('0');
            let advance = font.glyph_metrics(&[]).advance_width(zero) / em;
            let (ascent, descent) = (metrics.ascent / em, metrics.descent / em);
            self.advance = advance.clamp(0.4, 1.);
            self.ascent = ascent;
            self.descent = descent;
        }
        true
    }

    fn query(&self, family: &str, style: u8) -> Option<ID> {
        self.db.query(&Query {
            families: &[Family::Name(family)],
            weight: if style & BOLD != 0 {
                Weight::BOLD
            } else {
                Weight::NORMAL
            },
            style: if style & ITALIC != 0 {
                Style::Italic
            } else {
                Style::Normal
            },
            ..Query::default()
        })
    }

    fn face(&mut self, id: ID) -> Option<&Face> {
        self.faces
            .entry(id)
            .or_insert_with(|| {
                // SAFETY: installed font files are replaced, not edited in
                // place, so a mapping keeps its content. GPUI's text system
                // maps the same files under the same assumption.
                let (data, index) = unsafe { self.db.make_shared_face_data(id) }?;
                let font = FontRef::from_index((*data).as_ref(), index as usize)?;
                let (offset, key) = (font.offset, font.key);
                let charmap = CharmapProxy::from_font(&font);
                Some(Face {
                    data,
                    offset,
                    key,
                    charmap,
                })
            })
            .as_ref()
    }

    /// Finds the face and glyph for a character, or the replacement box of the
    /// main font if no installed font has it.
    fn resolve(&mut self, ch: char, style: u8) -> Option<(&Face, GlyphId)> {
        let found = match self.resolved.get(&(ch, style)) {
            Some(&found) => found,
            None => {
                let found = self
                    .search(ch, style)
                    .or_else(|| self.styles[style as usize].map(|id| (id, 0)));
                if self.resolved.len() >= MAX_RESOLVED {
                    self.resolved.clear();
                }
                self.resolved.insert((ch, style), found);
                found
            }
        };
        let (id, glyph) = found?;
        Some((self.faces.get(&id)?.as_ref()?, glyph))
    }

    fn search(&mut self, ch: char, style: u8) -> Option<(ID, GlyphId)> {
        let has = |fonts: &mut Self, id| Some((id, fonts.face(id)?.glyph(ch)?));
        for id in [self.styles[style as usize], self.styles[0]] {
            if let Some(found) = id.and_then(|id| has(self, id)) {
                return Some(found);
            }
        }
        let script = match ch.script() {
            Script::Han | Script::Bopomofo => self.han.to_owned(),
            Script::Hiragana | Script::Katakana => "Noto Sans CJK JP".to_owned(),
            Script::Hangul => "Noto Sans CJK KR".to_owned(),
            Script::Braille => "FreeMono".to_owned(),
            script => format!("Noto Sans {}", script.name()),
        };
        for family in std::iter::once(script.as_str()).chain(FALLBACK_FAMILIES) {
            if let Some(found) = self.query(family, style).and_then(|id| has(self, id)) {
                return Some(found);
            }
        }
        (0..self.ids.len()).find_map(|i| has(self, self.ids[i]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        index::{Column, Line, Point},
        selection::SelectionRange,
        term::{cell::Cell, color::Colors},
        vte::ansi::{Color, Rgb},
    };

    /// The bundled interface font makes results independent of the machine.
    fn rasterizer() -> Rasterizer {
        let mut db = Database::new();
        for bytes in [
            include_bytes!("../assets/fonts/Inter-Regular.ttf").as_slice(),
            include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        ] {
            db.load_font_data(bytes.to_vec());
        }
        Rasterizer {
            fonts: Some(Fonts::new(db)),
            ..Rasterizer::new()
        }
    }

    fn screen(columns: usize, rows: usize, text: &str) -> Screen {
        let mut cells = vec![Cell::default(); columns * rows];
        for (y, line) in text.lines().enumerate() {
            for (x, c) in line.chars().enumerate() {
                cells[y * columns + x].c = c;
            }
        }
        Screen {
            size: Size {
                columns,
                rows,
                width: 9,
                height: 21,
            },
            cells,
            cursor: (0, 0, CursorShape::Hidden),
            colors: Colors::default(),
            offset: 0,
            history: 0,
            origin: Default::default(),
            alternate: false,
            selection: None,
        }
    }

    fn at(image: &RgbaImage, x: u32, y: u32) -> u32 {
        let [b, g, r, a] = image.get_pixel(x, y).0;
        assert_eq!(a, 255);
        u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b)
    }

    /// Total distance from the background within one cell of an unscaled image.
    fn weight(image: &RgbaImage, column: u32, background: u32) -> u32 {
        (0..21)
            .flat_map(|y| (0..9).map(move |x| (column * 9 + x, y)))
            .map(|(x, y)| {
                let [a, b] = [at(image, x, y), background].map(bgr);
                a.iter()
                    .zip(b)
                    .map(|(a, b)| u32::from(a.abs_diff(b)))
                    .sum::<u32>()
            })
            .sum()
    }

    #[test]
    fn moves_between_threads() {
        fn send<T: Send>() {}
        fn share<T: Send + Sync>() {}
        send::<Rasterizer>();
        share::<Screen>();
    }

    #[test]
    fn minimum_contrast_changes_pale_text_only() {
        let pale = Color::Spec(Rgb {
            r: 0xf0,
            g: 0xe6,
            b: 0x8c,
        });
        let mut s = screen(8, 1, "aa█aaa a");
        for cell in &mut s.cells[..5] {
            cell.fg = pale;
        }
        s.cells[1].flags = Flags::DIM;
        s.cells[3].bg = pale;
        s.cells[4].flags = Flags::HIDDEN;
        s.cells[6].bg = pale;
        let paper = Theme {
            background: 0xf5f2eb,
            foreground: 0x302e2b,
            ..Theme::default()
        };
        let mut r = rasterizer();
        let mut render = |contrast| r.render(&s, Theme { contrast, ..paper }, "Inter");
        use crate::contrast::Level;
        let (off, on) = (render(Level::Original), render(Level::Auto));
        let ink = |image, column| weight(image, column, paper.background);
        assert!(ink(&on, 0) > ink(&off, 0) * 2, "pale text");
        assert!(ink(&on, 1) > ink(&off, 1) * 2, "dimmed text");
        assert!(ink(&on, 1) < ink(&on, 0), "dimming still shows");
        for column in 2..8 {
            assert_eq!(ink(&on, column), ink(&off, column), "cell {column}");
        }
    }

    #[test]
    fn filtering_at_the_preview_edges_repeats_the_nearest_pixel() {
        for (w, h) in [(1, 1), (1, 4), (5, 1), (5, 4)] {
            let mut canvas = Canvas::new(w, h);
            for y in 0..h {
                for x in 0..w {
                    canvas.fill(x..x + 1, y..y + 1, (y * w + x) as u32);
                }
            }
            let image = canvas.finish();
            assert_eq!(image.dimensions(), (w as u32 + 2, h as u32 + 2));
            for (x, y, pixel) in image.enumerate_pixels() {
                let column = (x as usize).clamp(1, w) - 1;
                let row = (y as usize).clamp(1, h) - 1;
                assert_eq!(pixel.0, [(row * w + column) as u8, 0, 0, 255]);
            }
        }
    }

    #[test]
    fn keeps_aspect_and_never_enlarges() {
        let mut r = rasterizer();
        let mut size = |columns, rows| {
            r.render(&screen(columns, rows, ""), Theme::default(), "Inter")
                .dimensions()
        };
        assert_eq!(size(20, 5), (180, 105));
        assert_eq!(size(110, 32), (510, 346));
        assert_eq!(size(40, 60), (146, 510));
        assert_eq!(size(2048, 1), (510, 1));
    }

    #[test]
    fn colors_are_opaque_bgra_and_follow_cell_flags() {
        let theme = Theme::default();
        let mut s = screen(6, 1, "");
        s.cells[0].bg = Color::Spec(Rgb { r: 1, g: 2, b: 3 });
        s.cells[1].bg = Color::Named(NamedColor::Red);
        s.cells[2].flags = Flags::INVERSE;
        s.cells[3].bg = Color::Indexed(46);
        s.colors[NamedColor::Red as usize] = Some(Rgb {
            r: 200,
            g: 100,
            b: 50,
        });
        let row = Line(0);
        s.selection = Some(SelectionRange::new(
            Point::new(row, Column(4)),
            Point::new(row, Column(4)),
            false,
        ));
        let image = rasterizer().render(&s, theme, "Inter");
        assert_eq!(image.get_pixel(4, 10).0, [3, 2, 1, 255]);
        let expected = [
            0x010203,
            0xc86432,
            theme.foreground,
            0x00ff00,
            theme.selection,
            theme.background,
        ];
        for (i, color) in expected.into_iter().enumerate() {
            let left = i as u32 * 9;
            assert_eq!(at(&image, left, 0), color);
            assert_eq!(at(&image, left + 8, 20), color);
        }
    }

    #[test]
    fn selection_follows_scrollback() {
        let theme = Theme::default();
        let mut s = screen(2, 3, "");
        s.offset = 5;
        s.selection = Some(SelectionRange::new(
            Point::new(Line(-4), Column(0)),
            Point::new(Line(-4), Column(1)),
            false,
        ));
        let image = rasterizer().render(&s, theme, "Inter");
        assert_eq!(at(&image, 4, 10), theme.background);
        assert_eq!(at(&image, 4, 30), theme.selection);
        assert_eq!(at(&image, 4, 52), theme.background);
    }

    #[test]
    fn text_weight_dim_hidden_and_lines() {
        let theme = Theme::default();
        let mut s = screen(7, 1, "nnnn  n");
        s.cells[1].flags = Flags::BOLD;
        s.cells[2].flags = Flags::DIM;
        s.cells[3].flags = Flags::HIDDEN | Flags::UNDERLINE;
        s.cells[4].flags = Flags::UNDERCURL;
        s.cells[5].flags = Flags::STRIKEOUT;
        let image = rasterizer().render(&s, theme, "Inter");
        let [normal, bold, dim, hidden, underline, strikeout, again] =
            std::array::from_fn(|i| weight(&image, i as u32, theme.background));
        assert!(bold > normal * 11 / 10, "{bold} {normal}");
        assert!(dim < normal * 7 / 10 && dim > normal / 3, "{dim} {normal}");
        assert_eq!(hidden, 0);
        assert_eq!(normal, again);
        let line = 9 * bgr(theme.foreground)
            .iter()
            .zip(bgr(theme.background))
            .map(|(a, b)| u32::from(a.abs_diff(b)))
            .sum::<u32>();
        assert_eq!((underline, strikeout), (line, line));
    }

    #[test]
    fn small_letters_remain_distinct() {
        // 4.65 px cells, the scale of a 110 column terminal.
        let mut r = rasterizer();
        let mut draw = |text| r.render(&screen(110, 32, text), Theme::default(), "Inter");
        let letters = ["a", "e", "o", "c", "n", "u", "i", "l", "H", "#"].map(&mut draw);
        for (i, a) in letters.iter().enumerate() {
            for b in &letters[i + 1..] {
                let difference: u32 = a
                    .iter()
                    .zip(b.iter())
                    .map(|(a, b)| u32::from(a.abs_diff(*b)))
                    .sum();
                assert!(difference > 300, "{difference}");
            }
        }
    }

    #[test]
    fn letters_share_a_baseline() {
        let theme = Theme::default();
        let image = rasterizer().render(&screen(5, 1, "xdHnp"), theme, "Inter");
        let extent = |column: u32| {
            let inked = |y: &u32| {
                (0..9).any(|x| {
                    let [ink, paper] = [at(&image, column * 9 + x, *y), theme.background].map(bgr);
                    ink[1].abs_diff(paper[1]) > 90
                })
            };
            let mut lines = (0..21).filter(inked);
            let first = lines.next().unwrap();
            (first, lines.next_back().unwrap())
        };
        let [x, d, h, n, p] = std::array::from_fn(|i| extent(i as u32));
        assert_eq!([d.1, h.1, n.1], [x.1; 3]);
        assert!(d.0 < x.0 && h.0 < x.0);
        assert!(p.1 > x.1 && p.0.abs_diff(x.0) <= 1);
    }

    #[test]
    fn combining_accents_compose() {
        let theme = Theme::default();
        let mut r = rasterizer();
        let mut s = screen(3, 1, "e");
        s.cells[0].push_zerowidth('\u{301}');
        s.cells[0].push_zerowidth('\u{fe0f}');
        let combined = r.render(&s, theme, "Inter");
        let composed = r.render(&screen(3, 1, "é"), theme, "Inter");
        assert!(combined == composed);
        assert!(composed != r.render(&screen(3, 1, "e"), theme, "Inter"));
    }

    #[test]
    fn stray_hangul_parts_are_safe_in_a_preview() {
        let mut r = rasterizer();
        for (c, mark) in [('\u{1112}', '\u{11c2}'), ('\u{ac00}', '\u{1161}')] {
            let mut s = screen(3, 1, "");
            s.cells[0].c = c;
            s.cells[0].push_zerowidth(mark);
            assert_eq!(unicode_normalization::char::compose(c, mark), None);
            let image = r.render(&s, Theme::default(), "Inter");
            assert!(image.width() > 0);
        }
    }

    #[test]
    fn wide_characters_are_selected_and_outlined_whole() {
        let theme = Theme::default();
        let mut s = screen(5, 1, "");
        s.cells[1].flags = Flags::WIDE_CHAR;
        s.cells[2].flags = Flags::WIDE_CHAR_SPACER;
        for half in [1, 2] {
            let cell = Point::new(Line(0), Column(half));
            s.selection = Some(SelectionRange::new(cell, cell, false));
            let image = rasterizer().render(&s, theme, "Inter");
            let colors: [_; 5] = std::array::from_fn(|i| at(&image, i as u32 * 9 + 4, 10));
            let (on, off) = (theme.selection, theme.background);
            assert_eq!(colors, [off, on, on, off, off]);
        }
        s.selection = None;
        s.cursor = (1, 0, CursorShape::Block);
        let image = rasterizer().render(&s, theme, "Inter");
        assert_eq!(at(&image, 17, 10), theme.background);
        assert_ne!(at(&image, 26, 10), theme.background);
    }

    #[test]
    fn cursor_is_an_outline_and_can_hide() {
        let theme = Theme::default();
        let mut r = rasterizer();
        let mut s = screen(4, 2, "");
        s.cursor = (3, 1, CursorShape::Block);
        let image = r.render(&s, theme, "Inter");
        let line = at(&image, 35, 41);
        assert!(line != theme.background && line != theme.cursor);
        assert_eq!(at(&image, 31, 31), theme.background);
        assert_eq!(at(&image, 26, 31), theme.background);
        for hidden in [(3, 1, CursorShape::Hidden), (3, 2, CursorShape::Block)] {
            s.cursor = hidden;
            assert!(r.render(&s, theme, "Inter") == r.render(&screen(4, 2, ""), theme, "Inter"));
        }
    }

    #[test]
    fn unknown_family_falls_back_and_reuse_is_exact() {
        let theme = Theme::default();
        let mut r = rasterizer();
        let s = screen(80, 24, "fallback");
        let inter = r.render(&s, theme, "Inter");
        assert!(inter == r.render(&s, theme, "No such font"));
        assert!(inter == r.render(&s, theme, "Inter"));
        assert!(inter == rasterizer().render(&s, theme, "Inter"));
    }

    #[test]
    fn extreme_grids_and_missing_characters_are_safe() {
        let theme = Theme::default();
        let mut r = rasterizer();
        let mut dense = screen(2048, 1024, "");
        dense.cells.iter_mut().for_each(|c| c.c = 'M');
        dense.cursor = (2047, 1023, CursorShape::Beam);
        let image = r.render(&dense, theme, "Inter");
        assert_eq!(image.dimensions(), (437, 510));
        assert!(at(&image, 200, 200) != theme.background);

        let mut s = screen(4, 1, "漢\u{10fffd}\u{7}");
        s.cells[0].flags = Flags::WIDE_CHAR;
        s.cells[1].flags = Flags::WIDE_CHAR_SPACER;
        s.cells.truncate(3);
        r.render(&s, theme, "Inter");
    }

    #[test]
    fn glyph_cache_is_bounded_and_keeps_recent_glyphs() {
        let mut cache = Glyphs::default();
        let key = |size| Key {
            ch: 'x',
            style: 0,
            size,
        };
        let glyph = Glyph {
            width: 64,
            height: 64,
            ..Glyph::default()
        };
        let draw = |n: u32| move || ([glyph; PHASES], vec![n as u8; 64 * 64]);
        cache.get(key(0), 0, draw(7));
        for n in 1..4000 {
            assert_eq!(cache.get(key(n), 1, draw(n)).1[4095], n as u8);
            assert_eq!(cache.get(key(0), 3, || panic!("evicted")).1[0], 7);
        }
        for page in [&cache.recent, &cache.older] {
            assert!(page.pixels.len() <= PAGE_BYTES && page.glyphs.len() <= PAGE_GLYPHS);
        }
    }
}
