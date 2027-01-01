//! GPUI draws both the window chrome and terminal glyphs. All geometry here is
//! in logical pixels. GPUI handles monitor scale, rasterization and GPU atlases.
use alacritty_terminal::{
    term::{
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::{CursorShape, NamedColor},
};
use gpui::{
    App, Bounds, BoxShadow, ContentMask, Font, FontFeatures, FontId, FontWeight, GlyphId, Hsla,
    LineLayout, Pixels, ScaledPixels, ShapedLine, SharedString, StrikethroughStyle, TextAlign,
    TextRun, TransformationMatrix, UnderlineStyle, Window, checkerboard, fill, font, point, px,
    rgb, size, underline_y_offset,
};
use std::{cell::RefCell, collections::HashMap, ops::Range, rc::Rc, sync::Arc};

mod boxes;
mod underlines;

use crate::{
    activity::Mark,
    contrast::CellColors,
    icons::Icon,
    layout::Rect,
    previews::Miniature,
    terminal::{Screen, Size},
    theme::{Theme, mix, rgb24},
};
use underlines::Style;

#[derive(Clone)]
pub struct Fonts {
    pub ui: Font,
    pub mono: Font,
    pub families: Arc<Vec<String>>,
    cell_ratio: f32,
    /// Shared by clones. Selecting a family starts a new one.
    glyphs: Rc<RefCell<GlyphCache>>,
}

impl Fonts {
    pub fn load(cx: &App, preferred: &str) -> Self {
        let faces: &[&'static [u8]] = &[
            include_bytes!("../assets/fonts/Inter-Regular.ttf"),
            include_bytes!("../assets/fonts/Inter-Medium.ttf"),
            include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
        ];
        if let Err(e) = cx.text_system().add_fonts(
            faces
                .iter()
                .map(|&bytes| std::borrow::Cow::Borrowed(bytes))
                .collect(),
        ) {
            eprintln!("Could not load the interface fonts: {e}");
        }
        let available = cx.text_system().all_font_names();
        let choose = |names: &[&'static str]| {
            names
                .iter()
                .copied()
                .find(|n| available.iter().any(|s| s == n))
                .unwrap_or(names[names.len() - 1])
        };
        let ui = font(choose(&[
            "Inter",
            "Adwaita Sans",
            "Noto Sans",
            ".SystemUIFont",
        ]));
        let default = choose(&[
            "JetBrainsMono Nerd Font",
            "JetBrains Mono",
            "Iosevka",
            "Menlo",
            "Adwaita Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
            "monospace",
        ]);
        let mut families: Vec<String> = available
            .into_iter()
            .filter(|s| {
                let n = s.to_lowercase();
                n.contains("mono")
                    || n.contains("iosevka")
                    || n.contains("code")
                    || n.contains("inconsolata")
                    || n.contains("anonymous pro")
                    || n.contains("hack")
                    || n.contains("consolas")
                    || n.contains("cascadia")
                    || n.contains("menlo")
            })
            .collect();
        families.sort();
        families.dedup();
        families.retain(|s| s != default);
        families.insert(0, default.into());
        let mut fonts = Self {
            ui,
            mono: font(default),
            families: Arc::new(families),
            cell_ratio: 0.6,
            glyphs: Rc::default(),
        };
        fonts.select(preferred, cx);
        fonts
    }

    pub fn select(&mut self, preferred: &str, cx: &App) {
        let family = if preferred.is_empty() {
            &self.families[0]
        } else {
            preferred
        };
        let mut mono = font(family.to_owned());
        mono.features = FontFeatures(Arc::new(vec![("calt".into(), 0), ("liga".into(), 0)]));
        let sys = cx.text_system();
        let id = sys.resolve_font(&mono);
        self.cell_ratio = sys
            .ch_advance(id, px(100.))
            .map(|n| f32::from(n) / 100.)
            .unwrap_or(0.6)
            .clamp(0.4, 1.);
        self.mono = mono;
        self.glyphs = Rc::default();
    }

    fn styled(&self, style: Flags) -> Font {
        let mut font = self.mono.clone();
        if style.contains(Flags::BOLD) {
            font = font.bold();
        }
        if style.contains(Flags::ITALIC) {
            font = font.italic();
        }
        font
    }

    pub fn metrics(&self, size: f32, height: f32, scale: f32) -> Metrics {
        Metrics::new(size, self.cell_ratio, height, scale)
    }
}

/// How to draw one character in one style. Sizes don't matter: GPUI shapes
/// without hinting, so glyphs only scale.
#[derive(Clone, Copy)]
enum Glyph {
    Blank,
    Single(FontId, GlyphId, bool),
    /// Several glyphs, or one away from the pen. Shaped on each use, for which
    /// GPUI caches the layouts of the last frame.
    Shaped,
}

/// Characters outside ASCII that are remembered, over all styles.
const MAX_GLYPHS: usize = 4096;
/// Below this font size, words are drawn as bars.
const SMALLEST_TEXT: f32 = 3.2;
/// A cell without anything to draw in the foreground.
const NO_INK: u32 = u32::MAX;

/// Which glyph the shaper picks for a character on its own, so that new text
/// made of known characters needs no shaping at all.
struct GlyphCache {
    ascii: [[Option<Glyph>; 128]; 4],
    other: HashMap<(char, u8), Glyph>,
    /// The foreground of each visible cell. Only kept to reuse the memory.
    inks: Vec<u32>,
}

impl Default for GlyphCache {
    fn default() -> Self {
        Self {
            ascii: [[None; 128]; 4],
            other: HashMap::new(),
            inks: Vec::new(),
        }
    }
}

impl GlyphCache {
    fn get(&mut self, c: char, style: Flags, shape: impl FnOnce() -> Arc<LineLayout>) -> Glyph {
        let i = usize::from(style.contains(Flags::BOLD))
            | usize::from(style.contains(Flags::ITALIC)) << 1;
        let known = match self.ascii[i].get(c as usize) {
            Some(glyph) => *glyph,
            None => self.other.get(&(c, i as u8)).copied(),
        };
        if let Some(glyph) = known {
            return glyph;
        }
        let layout = shape();
        let mut glyphs = layout
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| (run.font_id, glyph)));
        let glyph = match (glyphs.next(), glyphs.next()) {
            (None, _) => Glyph::Blank,
            (Some((font, glyph)), None)
                if glyph.position.x.abs() < px(0.01) && glyph.position.y.abs() < px(0.01) =>
            {
                Glyph::Single(font, glyph.id, glyph.is_emoji)
            }
            _ => Glyph::Shaped,
        };
        if let Some(slot) = self.ascii[i].get_mut(c as usize) {
            *slot = Some(glyph);
        } else {
            if self.other.len() >= MAX_GLYPHS {
                self.other.clear();
            }
            self.other.insert((c, i as u8), glyph);
        }
        glyph
    }
}

/// Letters that change shape or order next to each other: Hebrew and Arabic,
/// Indic scripts, and Myanmar and Khmer.
fn joins(c: char) -> bool {
    c >= '\u{590}'
        && matches!(c,
            '\u{590}'..='\u{dff}' | '\u{f00}'..='\u{109f}' | '\u{1780}'..='\u{18af}'
            | '\u{a840}'..='\u{abff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'
            | '\u{10800}'..='\u{11fff}')
}

/// Where the words that are shaped together with the one at `start` end. More
/// than one space separates columns, which must stay on their own cells.
fn phrase_end(row: &[Cell], start: usize, same: impl Fn(usize) -> bool) -> usize {
    let mut end = start + 1;
    for (i, cell) in row.iter().enumerate().skip(start + 1) {
        if !same(i) {
            break;
        }
        if joins(cell.c) {
            end = i + 1;
        } else if cell.c != ' ' || end != i {
            break;
        }
    }
    end
}

fn regional(c: char) -> bool {
    matches!(c, '\u{1f1e6}'..='\u{1f1ff}')
}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub font: f32,
    pub width: f32,
    pub height: f32,
}

impl Metrics {
    /// Cells are whole device pixels, not logical ones. Otherwise their widths
    /// alternate at a fractional scale, and the same letter is rasterized at
    /// several offsets within one line.
    fn new(font: f32, ratio: f32, height: f32, scale: f32) -> Self {
        // An exact half, as 13.5 px, must not depend on how `ratio` was rounded.
        let snap = |v: f32| (v * scale + 0.001).round().max(1.) / scale;
        Self {
            font,
            width: snap(font * ratio),
            height: snap(font * height),
        }
    }

    /// Programs are told the size of a cell in device pixels.
    pub fn fit(self, r: Rect, scale: f32) -> Size {
        // Cells of a fractional logical size may miss an exact fit by a rounding error.
        let count = |space: f32, cell: f32| (space / cell + 0.001).floor();
        Size {
            columns: count(r.w, self.width).clamp(2., 2048.) as usize,
            rows: count(r.h, self.height).clamp(1., 1024.) as usize,
            width: (self.width * scale).round() as u16,
            height: (self.height * scale).round() as u16,
        }
    }

    pub fn scaled(self, factor: f32) -> Self {
        Self {
            font: self.font * factor,
            width: self.width * factor,
            height: self.height * factor,
        }
    }

    /// Draw readable text before the pane stops moving. Scale the cell
    /// positions continuously but keep glyphs in a few reusable sizes.
    pub fn transition(
        self,
        native: Self,
        scale: f32,
        cells: &[Cell],
        large_card: bool,
    ) -> (Self, f32) {
        let (low, high) = if large_card {
            ((native.font * 0.54).min(6.5), (native.font * 0.80).min(8.))
        } else {
            (native.font * 0.67, native.font * 0.88)
        };
        if self.font <= low {
            return (self, 0.);
        }
        let smooth = |t: f32| {
            let t = t.clamp(0., 1.);
            t * t * (3. - 2. * t)
        };
        let mut text = self;
        let weight = if self.font < native.font && costly_to_scale(cells) {
            // A dense font chart can contain thousands of unique glyphs.
            // Don't upload a new atlas for every step of the motion.
            text.font = native.font;
            smooth((self.font / native.font - 0.92) / 0.07)
        } else {
            let delta = ((native.font - self.font) * scale).round() / scale;
            text.font = native.font - delta;
            smooth((self.font - low) / (high - low))
        };
        (text, weight)
    }

    pub fn preview(self, bounds: Rect, size: Size) -> Self {
        let scale = (bounds.w / (self.width * size.columns as f32))
            .min(bounds.h / (self.height * size.rows as f32))
            .clamp(0.02, 1.);
        self.scaled(scale)
    }
}

// Bound the amount of shaping and rasterization that motion can introduce.
// Repeated characters are cheap, regardless of script.
fn costly_to_scale(cells: &[Cell]) -> bool {
    if cells.len() > 32_768 {
        return true;
    }
    let mut distinct = std::collections::HashSet::new();
    let mut composed = 0;
    for cell in cells {
        if !cell.c.is_ascii()
            && distinct.insert((cell.c, cell.flags & Flags::BOLD_ITALIC))
            && distinct.len() > 96
        {
            return true;
        }
        if marks_of(cell).is_some() {
            composed += 1;
            if composed > 256 {
                return true;
            }
        }
    }
    false
}

pub fn bounds(r: Rect) -> Bounds<Pixels> {
    Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h)))
}

pub fn ink(color: u32, alpha: f32) -> Hsla {
    let mut c: Hsla = rgb(color).into();
    c.a = alpha.clamp(0., 1.);
    c
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Elide {
    Start,
    Middle,
    End,
}

/// Prefer a full component near the middle cut, especially when the
/// final component is just a number (e.g. "west-1" beside "west-2").
fn identifier_tail(text: &str, keep: usize) -> usize {
    let half = keep / 2;
    if keep < 6 || !text.is_ascii() {
        return half;
    }
    let candidates = half.saturating_sub(2).max(2)..=(half + 2).min(keep - 3);
    candidates
        .rev()
        .filter(|&n| {
            matches!(
                text.as_bytes()[text.len() - n - 1],
                b'-' | b'_' | b'/' | b':' | b'.' | b' '
            )
        })
        .min_by_key(|&n| n.abs_diff(half))
        .unwrap_or(half)
}

/// Elide at a grapheme boundary. GPUI's visual x-to-byte lookup is a
/// useful shortcut for plain ASCII, but can land at the opposite end of
/// an RTL run. Always check the advance after shaping the ellipsis.
fn ellipsize<T>(
    text: &str,
    side: Elide,
    ascii_count: usize,
    mut fit: impl FnMut(&str) -> Option<T>,
) -> Option<T> {
    use unicode_segmentation::UnicodeSegmentation;
    let boundaries = (!text.is_ascii()).then(|| {
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([text.len()])
            .collect::<Vec<_>>()
    });
    let count = boundaries.as_ref().map_or(text.len(), |b| b.len() - 1);
    let byte = |n: usize| boundaries.as_ref().map_or(n, |b| b[n]);
    let mut label = String::new();
    let mut probe = |keep: usize| {
        let tail = match side {
            Elide::End => 0,
            Elide::Start => keep,
            Elide::Middle => identifier_tail(text, keep),
        };
        label.clear();
        let prefix = &text[..byte(keep - tail)];
        label.push_str(if side == Elide::Middle {
            prefix.trim_end_matches([' ', '-', '_', '.', '/', ':'])
        } else {
            prefix
        });
        label.push('…');
        label.push_str(&text[byte(count - tail)..]);
        fit(&label)
    };
    if boundaries.is_none()
        && side != Elide::Middle
        && count > 0
        && let Some(result) = probe(ascii_count.min(count - 1))
    {
        return Some(result);
    }
    let mut best = None;
    let (mut start, mut end) = (0, count);
    while start < end {
        let mid = start + (end - start) / 2;
        if let Some(result) = probe(mid) {
            best = Some(result);
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    best
}

/// A reading pause at each end, then a constant speed independent of refresh rate.
fn title_shift(distance: f32, seconds: f32) -> f32 {
    let travel = distance / 36.;
    let half = travel + 0.7;
    let phase = seconds % (2. * half);
    let leg = (phase - half).abs();
    ((travel - leg + 0.35) * 36.).clamp(0., distance)
}

pub struct Paint<'a> {
    pub window: &'a mut Window,
    pub cx: &'a mut App,
    pub fonts: &'a Fonts,
    pub theme: Theme,
    pub window_radius: f32,
    pub alpha: f32,
}

impl Paint<'_> {
    pub fn clip(&mut self, area: Rect, draw: impl FnOnce(&mut Paint)) {
        if area.w < 0.5 || area.h < 0.5 {
            return;
        }
        let mask = ContentMask {
            bounds: bounds(area),
        };
        self.window.with_content_mask(Some(mask), |w| {
            draw(&mut Paint {
                window: w,
                cx: self.cx,
                fonts: self.fonts,
                theme: self.theme,
                window_radius: self.window_radius,
                alpha: self.alpha,
            });
        });
    }

    pub fn round(&mut self, r: Rect, radius: f32, color: u32) {
        self.panel(r, radius, color, None);
    }

    pub fn panel(
        &mut self,
        r: Rect,
        radius: impl Into<gpui::Corners<Pixels>>,
        color: u32,
        border: Option<u32>,
    ) {
        if r.w < 0.5 || r.h < 0.5 || self.alpha < 0.001 {
            return;
        }
        let limit = px(r.w.min(r.h) * 0.5);
        let mut q = fill(bounds(r), ink(color, self.alpha))
            .corner_radii(radius.into().map(|&x| x.clamp(px(0.), limit)));
        if let Some(c) = border {
            q = q.border_widths(px(1.)).border_color(ink(c, self.alpha));
        }
        self.window.paint_quad(q);
    }

    pub fn highlight(&mut self, r: Rect, radius: f32, color: u32, opacity: f32) {
        if r.w < 1. || r.h < 1. {
            return;
        }
        self.window.paint_quad(
            fill(bounds(r), ink(color, opacity * self.alpha))
                .corner_radii(px(radius.min(r.w.min(r.h) * 0.5)))
                .border_widths(px(1.))
                .border_color(ink(color, self.alpha)),
        );
    }

    /// A flat fill with the ink of the theme, on whatever is below.
    pub fn tint(&mut self, r: Rect, radius: f32, opacity: f32) {
        if r.w < 0.5 || r.h < 0.5 {
            return;
        }
        let color = ink(self.theme.foreground, opacity * self.alpha);
        let radius = px(radius.min(r.w.min(r.h) * 0.5));
        self.window
            .paint_quad(fill(bounds(r), color).corner_radii(radius));
    }

    /// Keep the thumb proportional to the part of the list in view. Menus
    /// scroll by whole rows, so their last visible action stays fully legible.
    pub fn scroll_thumb(&mut self, r: Rect, above: f32, below: f32) {
        let overflow = above + below;
        if overflow <= 0. || r.h <= 0. {
            return;
        }
        let h = (r.h * r.h / (r.h + overflow)).max(17.).min(r.h);
        let y = r.y + (r.h - h) * above / overflow;
        self.round(
            Rect::new(r.right() - 3.5, y, 2., h),
            1.,
            self.theme.ink(0.34),
        );
    }

    /// Soften a clipped row as it scrolls past the header or footer. Limit
    /// each fade to the amount cut off so a whole row always stays crisp.
    pub fn scroll_edges(&mut self, r: Rect, color: u32, above: f32, below: f32) {
        let limit = 18_f32.min(r.h * 0.2);
        let (top, bottom) = (above.min(limit), below.min(limit));
        for (h, y, angle) in [(top, r.y, 180.), (bottom, r.bottom() - bottom, 0.)] {
            if h < 0.5 {
                continue;
            }
            let fade = gpui::linear_gradient(
                angle,
                gpui::linear_color_stop(ink(color, self.alpha), 0.2),
                gpui::linear_color_stop(ink(color, 0.), 1.),
            );
            self.window
                .paint_quad(fill(bounds(Rect::new(r.x, y, r.w, h)), fade));
        }
    }

    pub fn shadow(&mut self, r: Rect, radius: f32, blur: f32, strength: f32) {
        if r.w < 0.5 || r.h < 0.5 || self.alpha < 0.001 {
            return;
        }
        let radius = radius.clamp(0., r.w.min(r.h) * 0.5);
        // On light surfaces a broad dark shadow obscures nearby text.
        let (blur, strength, offset) = if crate::theme::dark(self.theme.background) {
            (blur, strength, 0.43)
        } else {
            (blur * 0.74, strength * 0.47, 0.28)
        };
        let shadow = BoxShadow::new(
            px(0.),
            px(blur * offset),
            ink(0x000003, self.alpha * strength),
        )
        .blur_radius(px(blur));
        self.window
            .paint_drop_shadows(bounds(r), px(radius).into(), &[shadow]);
    }

    pub fn icon(&mut self, icon: Icon, area: Rect, sz: f32, color: u32) {
        if self.alpha <= 0.01 || sz < 1. {
            return;
        }
        let (key, svg) = icon.svg();
        let _ = self.window.paint_svg(
            bounds(area.center(sz, sz).snapped(self.window.scale_factor())),
            key.into(),
            Some(svg.as_bytes()),
            TransformationMatrix::unit(),
            ink(color, self.alpha),
            self.cx,
        );
    }

    fn shape(&self, text: &str, sz: f32, weight: FontWeight, color: u32) -> ShapedLine {
        let mut font = self.fonts.ui.clone();
        font.weight = weight;
        let run = TextRun {
            len: text.len(),
            font,
            color: ink(color, self.alpha),
            ..Default::default()
        };
        self.window
            .text_system()
            .shape_line(text.to_owned().into(), px(sz), &[run], None)
    }

    /// Use the number's baseline for activity so the label never shifts.
    /// Split the marks for an error and a question so they remain distinct without
    /// color.
    pub fn activity(&mut self, slot: Rect, mark: Mark) {
        if slot.h < 17. || mark == Mark::Quiet {
            return;
        }
        let left = (slot.cx() - 5.).round();
        let top = (slot.cy() + 9.).min(slot.bottom() - 2.).round();
        match mark {
            Mark::Quiet => {}
            Mark::Running => self.round(
                Rect::new(left, top, 10., 1.),
                0.5,
                self.theme.secondary(0.55),
            ),
            Mark::Ready => self.round(Rect::new(left, top, 10., 2.), 0., self.theme.accent),
            Mark::Failed => {
                for dx in [0., 6.] {
                    self.round(Rect::new(left + dx, top, 4., 2.), 0., self.theme.ansi[1]);
                }
            }
            Mark::Waiting => {
                for dx in [0., 4., 8.] {
                    self.round(Rect::new(left + dx, top, 2., 2.), 0., self.theme.ansi[3]);
                }
            }
        }
    }

    /// Tab numbers and pane addresses are ASCII drawn at 12 px in the
    /// configured terminal face. A third digit or a split must not overlap
    /// the label that follows it.
    pub fn number_width(&self, digits: usize) -> f32 {
        (self.fonts.cell_ratio * 12. * digits as f32 + 3.)
            .ceil()
            .max(18.)
    }

    pub fn mono_line(&self, text: &str, size: f32, color: u32) -> ShapedLine {
        let run = TextRun {
            len: text.len(),
            font: self.fonts.mono.clone(),
            color: ink(color, self.alpha),
            ..Default::default()
        };
        self.window
            .text_system()
            .shape_line(text.to_owned().into(), px(size), &[run], None)
    }

    pub fn number(&mut self, r: Rect, text: &str, color: u32) {
        let line = self.mono_line(text, 12., color);
        let origin = point(
            self.window.pixel_snap(px(r.cx()) - line.width * 0.5),
            self.window.pixel_snap(px(r.cy() - 10.)),
        );
        let _ = line.paint(origin, px(20.), TextAlign::Left, None, self.window, self.cx);
    }

    pub fn measure(&self, text: &str, sz: f32, weight: FontWeight) -> f32 {
        f32::from(self.shape(text, sz, weight, 0).width)
    }

    /// Keep the end of a left-to-right label, e.g. the domain in a long host name.
    pub fn fit_suffix<'a>(
        &self,
        text: &'a str,
        width: f32,
        size: f32,
        weight: FontWeight,
    ) -> std::borrow::Cow<'a, str> {
        let line = self.shape(text, size, weight, 0);
        if line.width <= px(width) {
            return text.into();
        }
        let cut = line.width - px(width - self.measure("…", size, weight));
        let index = line.index_for_x(cut).unwrap_or(text.len());
        let count = text.len().saturating_sub(index + 1);
        ellipsize(text, Elide::Start, count, |s| {
            (self.measure(s, size, weight) <= width).then(|| s.to_owned())
        })
        .unwrap_or_default()
        .into()
    }

    /// Wrap a short note once, using the same shaped glyphs as the label.
    pub fn wrap_once<'a>(
        &self,
        text: &'a str,
        width: f32,
        size: f32,
        weight: FontWeight,
    ) -> Option<(&'a str, &'a str)> {
        if width < 1. {
            return None;
        }
        // Repeatedly shaping the entire remaining brief makes wrapping
        // quadratic. Grow a bounded prefix only for unusually wide rows.
        let mut n = 512;
        let line = loop {
            let end = text.floor_char_boundary(n.min(text.len()));
            let line = self.shape(&text[..end], size, weight, 0);
            if line.width > px(width) {
                break line;
            }
            if end == text.len() {
                return None;
            }
            n *= 2;
        };
        let limit = text.floor_char_boundary(line.index_for_x(px(width))?);
        let at = text[..limit].rfind(char::is_whitespace).unwrap_or(limit);
        (at > 0 && at < text.len()).then(|| (&text[..at], text[at..].trim_start()))
    }

    /// Returns the actual advance so adjacent secondary labels don't need
    /// hard-coded offsets. Elide at the last whole glyph that fits.
    pub fn text(&mut self, r: Rect, text: &str, sz: f32, weight: FontWeight, color: u32) -> f32 {
        self.label(r, text, sz, weight, color, Elide::End).0
    }

    /// Keep both ends of the identifier visible, including distinguishing suffixes.
    pub fn identifier(&mut self, r: Rect, text: &str, size: f32, weight: FontWeight, color: u32) {
        self.label(r, text, size, weight, color, Elide::Middle);
    }

    /// Keep the original shaping (including ligatures and RTL runs) as the
    /// title moves. Only the text and its faded edges belong to this mask.
    pub fn travelling_label(
        &mut self,
        r: Rect,
        text: &str,
        weight: FontWeight,
        color: u32,
        face: u32,
        elapsed: Option<f32>,
    ) -> bool {
        if r.w < 2. {
            return false;
        }
        let line = self.shape(text, 13., weight, color);
        let overflow = f32::from(line.width) - r.w;
        if overflow <= 0. {
            self.paint_label(&line, r, 13.);
            return false;
        }
        let shift = elapsed.map_or(0., |seconds| title_shift(overflow, seconds));
        self.clip(r, |p| {
            p.paint_label(&line, r.offset(-shift, 0.), 13.);
            for (left, space, angle) in [(true, shift, 90.), (false, overflow - shift, 270.)] {
                let w = space.min(14.).min(r.w * 0.3);
                if w < 1. {
                    continue;
                }
                let edge = Rect::new(if left { r.x } else { r.right() - w }, r.cy() - 9., w, 18.);
                let fade = gpui::linear_gradient(
                    angle,
                    gpui::linear_color_stop(ink(face, p.alpha), 0.),
                    gpui::linear_color_stop(ink(face, 0.), 1.),
                );
                p.window.paint_quad(fill(bounds(edge), fade));
            }
        });
        if elapsed.is_some() {
            self.window.request_animation_frame();
        }
        true
    }

    fn label(
        &mut self,
        r: Rect,
        text: &str,
        sz: f32,
        weight: FontWeight,
        color: u32,
        side: Elide,
    ) -> (f32, bool) {
        if r.w < 2. || r.h < 1. || text.is_empty() || self.alpha < 0.01 {
            return (0., !text.is_empty());
        }
        let mut line = self.shape(text, sz, weight, color);
        let truncated = line.width > px(r.w);
        if truncated {
            let space = r.w - self.measure("…", sz, weight);
            if space < 0. {
                return (0., true);
            }
            let offset = line.index_for_x(px(space)).unwrap_or(text.len());
            let Some(short) = ellipsize(text, side, offset, |s| {
                let line = self.shape(s, sz, weight, color);
                (line.width <= px(r.w)).then_some(line)
            }) else {
                return (0., true);
            };
            line = short;
        }
        self.paint_label(&line, r, sz);
        (f32::from(line.width).min(r.w), truncated)
    }

    fn paint_label(&mut self, line: &ShapedLine, r: Rect, sz: f32) {
        let origin = point(
            self.window.pixel_snap(px(r.x)),
            self.window.pixel_snap(px(r.cy() - sz)),
        );
        let _ = line.paint(
            origin,
            px(sz * 2.),
            TextAlign::Left,
            None,
            self.window,
            self.cx,
        );
    }

    pub fn centered(&mut self, r: Rect, text: &str, sz: f32, weight: FontWeight, color: u32) {
        let w = self.measure(text, sz, weight).ceil().min(r.w);
        self.text(r.center(w, r.h), text, sz, weight, color);
    }

    /// Paint the same GPU atlas tile while a pane grows, shrinks or moves.
    pub fn preview(
        &mut self,
        area: Rect,
        thumbnail: Miniature,
        cell: f32,
        detail: f32,
        dim: f32,
        bg: u32,
    ) {
        if area.w < 1. || area.h < 1. || self.alpha < 0.025 {
            return;
        }
        let image = thumbnail
            .bounds(area, cell, detail)
            .snapped(self.window.scale_factor());
        let visible = bounds(area.intersect(image));
        let _ = self.window.paint_image(
            visible,
            bounds(thumbnail.texture_bounds(image)),
            px(0.).into(),
            thumbnail.image,
            0,
            false,
        );
        let opacity = dim * self.alpha;
        if opacity < 0.999 {
            self.window.paint_quad(fill(
                visible,
                ink(mix(self.theme.base(), bg, self.alpha), 1. - opacity),
            ));
        }
    }

    pub fn terminal(
        &mut self,
        area: Rect,
        screen: &Screen,
        metrics: Metrics,
        focused: bool,
        dim: f32,
    ) {
        if area.w < 2. || area.h < 2. || self.alpha < 0.01 {
            return;
        }
        self.clip(area, |p| p.draw_grid(area, screen, metrics, focused, dim));
    }

    /// GPUI draws a layer by kind: fills, then lines, then glyphs. So a whole
    /// terminal needs one step in the drawing order, not one for each row.
    pub fn layer(&mut self, draw: impl FnOnce(&mut Paint)) {
        self.window.paint_layer(|w| {
            draw(&mut Paint {
                window: w,
                cx: self.cx,
                fonts: self.fonts,
                theme: self.theme,
                window_radius: self.window_radius,
                alpha: self.alpha,
            });
        });
    }

    fn draw_grid(&mut self, area: Rect, screen: &Screen, m: Metrics, focused: bool, dim: f32) {
        let theme = self.theme;
        let default_bg = screen.colors[NamedColor::Background]
            .map(rgb24)
            .unwrap_or(theme.background);
        let cursor = screen.colors[NamedColor::Cursor]
            .map(rgb24)
            .unwrap_or(theme.cursor);
        let (cx, cy, shape) = screen.cursor;
        let cursor_columns = screen.cursor_columns();
        let cell_w = m.width;
        let cell_h = m.height;
        let cache = self.fonts.glyphs.clone();
        let cache = &mut *cache.borrow_mut();
        self.layer(|p| {
            let block = (focused && shape == CursorShape::Block).then_some((
                cx..cx + cursor_columns,
                cy,
                cursor,
            ));
            p.draw_backgrounds(area, screen, m, default_bg, block, dim, &mut cache.inks);
            if m.font >= SMALLEST_TEXT {
                p.draw_text(area, screen, m, default_bg, dim, cache);
            }
        });
        if cy < screen.size.rows && shape != CursorShape::Hidden {
            let r = Rect::new(
                area.x + cx as f32 * cell_w,
                area.y + cy as f32 * cell_h,
                cursor_columns as f32 * cell_w,
                cell_h,
            );
            let color = mix(default_bg, cursor, dim);
            if !focused || shape == CursorShape::HollowBlock {
                self.window.paint_quad(
                    fill(bounds(r), ink(0, 0.))
                        .border_widths(px(1.))
                        .border_color(ink(color, self.alpha * 0.68)),
                );
            } else if shape == CursorShape::Beam {
                self.round(Rect::new(r.x, r.y, 2., r.h), 0., color);
            } else if shape == CursorShape::Underline {
                self.round(Rect::new(r.x, r.bottom() - 2., r.w, 2.), 0., color);
            }
        }
    }

    /// Fills the backgrounds, and finds the foreground of every visible cell.
    #[allow(clippy::too_many_arguments)]
    fn draw_backgrounds(
        &mut self,
        area: Rect,
        screen: &Screen,
        m: Metrics,
        default_bg: u32,
        block: Option<(Range<usize>, usize, u32)>,
        dim: f32,
        inks: &mut Vec<u32>,
    ) {
        let theme = self.theme;
        let cell_w = m.width;
        let cell_h = m.height;
        let simple = m.font < SMALLEST_TEXT;
        let mut colors = CellColors::new(theme, &screen.colors, default_bg);
        let cols = visible(area.w, cell_w, screen.size.columns);
        inks.clear();

        for (y, row) in screen.cells.chunks(screen.size.columns).enumerate() {
            let top = area.y + y as f32 * cell_h;
            if top >= area.bottom() {
                break;
            }
            let mut span_start = 0;
            let mut span_bg = default_bg;
            let mut tiny = None;
            let mut tiny_color = 0;

            for (x, cell) in row.iter().take(cols).enumerate() {
                let (mut fg, mut bg) = colors.resolve(cell);
                if cell.flags.contains(Flags::HIDDEN) {
                    fg = NO_INK;
                }
                if screen.selected(x, y) {
                    bg = theme.selection;
                    fg = theme.selection_text;
                }
                if let Some((columns, cy, cursor)) = &block
                    && y == *cy
                    && columns.contains(&x)
                {
                    fg = default_bg;
                    bg = *cursor;
                }
                if span_bg != bg {
                    if span_bg != default_bg {
                        self.round(
                            Rect::new(
                                area.x + span_start as f32 * cell_w,
                                top,
                                (x - span_start) as f32 * cell_w,
                                cell_h,
                            ),
                            0.,
                            mix(default_bg, span_bg, dim),
                        );
                    }
                    span_start = x;
                    span_bg = bg;
                }

                if x + 1 == cols
                    && cols < screen.size.columns
                    && cell.flags.contains(Flags::WIDE_CHAR)
                {
                    fg = NO_INK;
                }
                if !simple {
                    inks.push(fg);
                    continue;
                }
                let ch = if fg == NO_INK
                    || cell.c.is_control()
                    || cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                {
                    ' '
                } else {
                    cell.c
                };
                if tiny.is_some() && (ch == ' ' || fg != tiny_color) {
                    let start = tiny.take().unwrap();
                    self.round(
                        Rect::new(
                            area.x + start as f32 * cell_w,
                            top + cell_h * 0.25,
                            (x - start) as f32 * cell_w,
                            (cell_h * 0.45).max(0.65),
                        ),
                        0.2,
                        mix(default_bg, tiny_color, dim * 0.76),
                    );
                }
                if ch != ' ' && tiny.is_none() {
                    tiny = Some(x);
                    tiny_color = fg;
                }
            }
            if span_bg != default_bg {
                self.round(
                    Rect::new(
                        area.x + span_start as f32 * cell_w,
                        top,
                        (cols - span_start) as f32 * cell_w,
                        cell_h,
                    ),
                    0.,
                    mix(default_bg, span_bg, dim),
                );
            }
            if let Some(start) = tiny {
                self.round(
                    Rect::new(
                        area.x + start as f32 * cell_w,
                        top + cell_h * 0.25,
                        (cols - start) as f32 * cell_w,
                        (cell_h * 0.45).max(0.65),
                    ),
                    0.2,
                    mix(default_bg, tiny_color, dim * 0.76),
                );
            }
        }
    }

    /// Every glyph is placed on its own cell. Text is only shaped to find out
    /// which glyphs that takes, never to lay out a row.
    fn draw_text(
        &mut self,
        area: Rect,
        screen: &Screen,
        m: Metrics,
        default_bg: u32,
        dim: f32,
        cache: &mut GlyphCache,
    ) {
        let theme = self.theme;
        let cell_w = m.width;
        let cell_h = m.height;
        let cols = visible(area.w, cell_w, screen.size.columns);
        let scale = self.window.scale_factor();
        let stroke = (m.font * scale * 0.08).round().max(1.) as i32;
        // One baseline for all rows, whichever fonts they fall back to.
        let base = self.layout("0", m.font, Flags::empty(), None);
        let padding = (px(cell_h) - base.ascent - base.descent) / 2.;
        // The same device pixel in every row, even if this is half of one.
        let baseline = f32::from(self.window.pixel_snap(padding + base.ascent));
        let underline = f32::from(underline_y_offset(px(cell_h), base.ascent, base.descent));
        let strikeout = (f32::from(base.ascent) * 0.5 + baseline) * 0.5;
        let pen = underlines::Pen::new(m.font, cell_w, cell_h, scale);
        // The edges that GPUI rounds a background to, as in `draw_box`.
        let edge = |v: f32| (v * scale - 0.5).ceil() as i32;
        let column = |x: usize| edge(area.x + x as f32 * cell_w);
        let mut text = String::new();
        let mut last = (NO_INK, ink(0, 0.));
        let inks = std::mem::take(&mut cache.inks);

        for (y, (row, inks)) in screen
            .cells
            .chunks(screen.size.columns)
            .zip(inks.chunks(cols))
            .enumerate()
        {
            let row = &row[..inks.len()];
            let top = area.y + y as f32 * cell_h;
            let mut lines = Flags::empty();
            let mut next = 0;
            while next < row.len() {
                let x = next;
                let cell = &row[x];
                next += 1;
                lines |= cell.flags;
                let marks = marks_of(cell);
                if inks[x] == NO_INK
                    || (cell.c == ' ' && marks.is_none())
                    || cell.c.is_control()
                    || cell.flags.contains(Flags::WIDE_CHAR_SPACER)
                {
                    continue;
                }
                if last.0 != inks[x] {
                    last = (inks[x], ink(mix(default_bg, inks[x], dim), self.alpha));
                }
                let color = last.1;
                let style = cell.flags & Flags::BOLD_ITALIC;
                let left = area.x + x as f32 * cell_w;
                let same =
                    |i: usize| inks[i] == inks[x] && row[i].flags & Flags::BOLD_ITALIC == style;

                if marks.is_none() {
                    if matches!(cell.c, '\u{2500}'..='\u{259f}') {
                        if boxes::stretches(cell.c) {
                            while next < row.len()
                                && row[next].c == cell.c
                                && inks[next] == inks[x]
                                && marks_of(&row[next]).is_none()
                            {
                                lines |= row[next].flags;
                                next += 1;
                            }
                        }
                        let right = area.x + next as f32 * cell_w;
                        let r = Rect::new(left, top, right - left, cell_h);
                        if self.draw_box(cell.c, r, stroke, color) {
                            continue;
                        }
                        next = x + 1;
                    }
                    if !joins(cell.c) && !regional(cell.c) {
                        let glyph = cache.get(cell.c, style, || {
                            self.layout(cell.c.encode_utf8(&mut [0; 4]), m.font, style, None)
                        });
                        match glyph {
                            Glyph::Blank => continue,
                            Glyph::Single(font, id, emoji) => {
                                // Reuse the same subpixel variant while a fractional
                                // advance carries this cell across the display.
                                let origin =
                                    point(self.window.pixel_snap(px(left)), px(top + baseline));
                                self.draw_glyph(origin, font, id, emoji, m.font, color);
                                continue;
                            }
                            Glyph::Shaped => {}
                        }
                    }
                }

                // The cells that have to be shaped together.
                let mut end = next;
                let mut forced = None;
                if joins(cell.c) {
                    end = phrase_end(row, x, same);
                } else if regional(cell.c)
                    && marks.is_none()
                    && row.get(next).is_some_and(|cell| regional(cell.c))
                {
                    end += 1;
                    forced = Some(px(cell_w));
                }
                text.clear();
                for cell in &row[x..end] {
                    text.push(cell.c);
                    text.extend(cell.zerowidth().into_iter().flatten());
                    lines |= cell.flags;
                }
                next = end;
                let layout = self.layout(&text, m.font, style, forced);
                for run in &layout.runs {
                    for glyph in &run.glyphs {
                        let origin = point(
                            px(left) + glyph.position.x,
                            px(top + baseline) + glyph.position.y,
                        );
                        self.draw_glyph(
                            origin,
                            run.font_id,
                            glyph.id,
                            glyph.is_emoji,
                            m.font,
                            color,
                        );
                    }
                }
            }

            if lines.intersects(Flags::ALL_UNDERLINES) {
                let (y, bottom) = (edge(top + underline), edge(top + cell_h));
                let key = |i: usize| {
                    let cell = &row[i];
                    let style = underline_style(cell.flags).filter(|_| inks[i] != NO_INK)?;
                    Some((style, underline_color(cell, theme, &screen.colors, inks[i])))
                };
                for (run, (style, color)) in runs(row.len(), key) {
                    let color = ink(mix(default_bg, color, dim), self.alpha);
                    let run = column(run.start)..column(run.end);
                    pen.draw(style, column(0), run, y, bottom, |shape| {
                        draw_underline(self.window, shape, scale, color);
                    });
                }
            }
            if lines.contains(Flags::STRIKEOUT) {
                let key = |i: usize| {
                    let struck = row[i].flags.contains(Flags::STRIKEOUT);
                    (struck && inks[i] != NO_INK).then_some(inks[i])
                };
                for (run, color) in runs(row.len(), key) {
                    let origin = point(px(area.x + run.start as f32 * cell_w), px(top + strikeout));
                    let width = px(run.len() as f32 * cell_w);
                    let style = StrikethroughStyle {
                        thickness: px(1.),
                        color: Some(ink(mix(default_bg, color, dim), self.alpha)),
                    };
                    self.window.paint_strikethrough(origin, width, &style);
                }
            }
        }
        cache.inks = inks;
    }

    fn layout(&self, text: &str, sz: f32, style: Flags, cell: Option<Pixels>) -> Arc<LineLayout> {
        let run = TextRun {
            len: text.len(),
            font: self.fonts.styled(style),
            ..Default::default()
        };
        self.window.text_system().layout_line(
            SharedString::from(text.to_owned()),
            px(sz),
            &[run],
            cell,
        )
    }

    fn draw_glyph(
        &mut self,
        origin: gpui::Point<Pixels>,
        font: FontId,
        id: GlyphId,
        emoji: bool,
        sz: f32,
        color: Hsla,
    ) {
        let _ = if emoji {
            self.window.paint_emoji(origin, font, id, px(sz))
        } else {
            self.window.paint_glyph(origin, font, id, px(sz), color)
        };
    }

    /// Returns false if the font has to draw this character.
    fn draw_box(&mut self, c: char, cell: Rect, stroke: i32, color: Hsla) -> bool {
        // The edges that GPUI rounds a background to, so that cells meet.
        let scale = self.window.scale_factor();
        let edge = |v: f32| (v * scale - 0.5).ceil() as i32;
        let (x, y) = (edge(cell.x), edge(cell.y));
        let (w, h) = (edge(cell.right()) - x, edge(cell.bottom()) - y);
        if !boxes::supports(c, w, h, stroke) {
            return false;
        }
        let place = |[left, top, right, bottom]: boxes::Edges| {
            let at = |v: i32| px(v as f32 / scale);
            Bounds::from_corners(
                point(at(x + left), at(y + top)),
                point(at(x + right), at(y + bottom)),
            )
        };
        let window = &mut *self.window;
        boxes::draw(c, w, h, stroke, |shape| match shape {
            boxes::Shape::Fill(edges) => window.paint_quad(fill(place(edges), color)),
            boxes::Shape::Shade(edges, opacity) => {
                window.paint_quad(fill(place(edges), color.opacity(opacity)));
            }
            boxes::Shape::Arc(edges, radius) => {
                let mask = ContentMask {
                    bounds: place([0, 0, w, h]),
                };
                let device = |v: i32| px(v as f32 / scale);
                let arc = fill(place(edges), ink(0, 0.))
                    .corner_radii(device(radius))
                    .border_widths(device(stroke))
                    .border_color(color);
                window.with_content_mask(Some(mask), |window| window.paint_quad(arc));
            }
        });
        true
    }
}

/// Combining characters. Alacritty keeps an underline color in the same place,
/// and then returns an empty list, which must not look like text to shape.
fn marks_of(cell: &Cell) -> Option<&[char]> {
    cell.zerowidth().filter(|marks| !marks.is_empty())
}

/// The color that a program chose for underlines, or that of the text.
/// Selecting or inverting text keeps the former, so that errors stay red.
fn underline_color(cell: &Cell, theme: Theme, colors: &Colors, text: u32) -> u32 {
    let Some(color) = cell.underline_color() else {
        return text;
    };
    let color = theme.color(color, colors);
    if !cell.flags.contains(Flags::DIM) {
        return color;
    }
    let inverse = cell.flags.contains(Flags::INVERSE);
    let bg = if inverse { cell.fg } else { cell.bg };
    mix(theme.color(bg, colors), color, 0.58)
}

fn underline_style(flags: Flags) -> Option<Style> {
    if !flags.intersects(Flags::ALL_UNDERLINES) {
        return None;
    }
    Some(if flags.contains(Flags::UNDERCURL) {
        Style::Curly
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Style::Double
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Style::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Style::Dashed
    } else {
        Style::Single
    })
}

/// Neighbors with the same key, without those that have none.
fn runs<K: PartialEq>(
    count: usize,
    key: impl Fn(usize) -> Option<K>,
) -> impl Iterator<Item = (Range<usize>, K)> {
    let mut next = 0;
    std::iter::from_fn(move || {
        while next < count {
            let start = next;
            next += 1;
            if let Some(found) = key(start) {
                while next < count && key(next).as_ref() == Some(&found) {
                    next += 1;
                }
                return Some((start..next, found));
            }
        }
        None
    })
}

/// Paints one primitive. Patterns start at their origin and are clipped to the
/// run, and the renderer skips the part outside.
fn draw_underline(window: &mut Window, shape: underlines::Shape, scale: f32, color: Hsla) {
    let at = |v: f32| px(v / scale);
    let line = |thickness: i32, wavy| UnderlineStyle {
        thickness: at(thickness as f32),
        color: Some(color),
        wavy,
    };
    match shape {
        underlines::Shape::Fill([left, top, right, bottom]) => window.paint_underline(
            point(at(left as f32), at(top as f32)),
            at((right - left) as f32),
            &line(bottom - top, false),
        ),
        underlines::Shape::Dashes {
            area: [left, top, right, bottom],
            origin,
            length,
        } => {
            let place = |left: i32, inset: f32| {
                Bounds::from_corners(
                    point(at(left as f32 + inset), at(top as f32 + inset)),
                    point(at(right as f32 - inset), at(bottom as f32 - inset)),
                )
            };
            let dashes = fill(place(origin, 0.), checkerboard(color, length as f32));
            // GPUI rounds a mask outward, so stay clear of the next pixel.
            let mask = ContentMask {
                bounds: place(left, 0.25),
            };
            window.with_content_mask(Some(mask), |window| window.paint_quad(dashes));
        }
        underlines::Shape::Wave {
            area: [left, top, right, _],
            origin,
            stroke,
        } => window.paint_underline_with_exclusions(
            point(at(origin as f32), at(top as f32)),
            at((right - origin) as f32),
            &line(stroke, true),
            &[ScaledPixels(origin as f32)..ScaledPixels(left as f32)],
        ),
    }
}

/// The number of cells, at least partly inside of a pane that may be smaller
/// than its grid while it changes size.
fn visible(space: f32, cell: f32, count: usize) -> usize {
    // Fractional display scales can put an integer column boundary just
    // above the nearest float, even after snapping it to physical pixels.
    ((space / cell - 0.001).ceil() as usize).clamp(1, count.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    use alacritty_terminal::vte::ansi::Color;
    use gpui::{ShapedGlyph, ShapedRun};

    #[test]
    fn scrolling_title_stops_at_both_edges_then_reverses() {
        for (t, x) in [
            (0., 0.),
            (1.35, 36.),
            (2.7, 72.),
            (3.05, 72.),
            (4.05, 36.),
            (5.4, 0.),
        ] {
            assert!((title_shift(72., t) - x).abs() < 0.01);
        }
    }

    #[test]
    fn identifiers_keep_their_distinguishing_endings() {
        for last in ['1', '2'] {
            let title = format!("production-api-gateway-eu-west-{last}");
            let short = ellipsize(&title, Elide::Middle, 0, |s| {
                (s.chars().count() <= 13).then(|| s.to_owned())
            })
            .unwrap();
            assert_eq!(short, format!("produc…west-{last}"));
            assert_eq!(identifier_tail(&title, 9), 6);
            assert_eq!(identifier_tail(&title, 11), 6);
            assert_eq!(identifier_tail(&title, 18), 9);
        }
        let fit = |s: &str| (s.chars().count() <= 8).then(|| s.to_owned());
        assert_eq!(
            ellipsize("controller", Elide::End, 7, fit).unwrap(),
            "control…"
        );
    }

    #[test]
    fn elision_preserves_complete_graphemes_and_respects_the_measured_width() {
        use unicode_segmentation::UnicodeSegmentation;
        let fit = |s: &str| (s.graphemes(true).count() <= 3).then(|| s.to_owned());
        assert_eq!(ellipsize("مرحبا", Elide::End, 9, fit).unwrap(), "مر…");
        assert_eq!(ellipsize("á👩‍🚀cd", Elide::End, 1, fit).unwrap(), "á👩‍🚀…");
        assert_eq!(ellipsize("abcd🇧🇷ö", Elide::Start, 2, fit).unwrap(), "…🇧🇷ö");
        assert_eq!(ellipsize("runner", Elide::End, 5, fit).unwrap(), "ru…");
        assert_eq!(ellipsize("runner", Elide::Start, 5, fit).unwrap(), "…er");
        assert_eq!(ellipsize("test", Elide::Start, 1, |_| None::<()>), None);
        let mut probes = 0;
        ellipsize(&"🇧🇷".repeat(4096), Elide::End, 0, |s| {
            probes += 1;
            (s.len() <= 800).then_some(())
        });
        assert!(probes <= 13);
    }

    fn layout(glyphs: &[(u32, f32)]) -> Arc<LineLayout> {
        Arc::new(LineLayout {
            runs: vec![ShapedRun {
                font_id: FontId(7),
                glyphs: glyphs
                    .iter()
                    .map(|&(id, x)| ShapedGlyph {
                        id: GlyphId(id),
                        position: point(px(x), px(0.)),
                        index: 0,
                        is_emoji: false,
                    })
                    .collect(),
            }],
            ..Default::default()
        })
    }

    #[test]
    fn characters_are_shaped_once_per_style_and_the_cache_is_bounded() {
        let mut cache = GlyphCache::default();
        let calls = std::cell::Cell::new(0);
        let mut get = |c, style, glyphs: &[(u32, f32)]| {
            cache.get(c, style, || {
                calls.set(calls.get() + 1);
                layout(glyphs)
            })
        };
        for _ in 0..2 {
            for (i, style) in [
                Flags::empty(),
                Flags::BOLD,
                Flags::ITALIC,
                Flags::BOLD_ITALIC,
            ]
            .into_iter()
            .enumerate()
            {
                for c in ['a', '字'] {
                    let glyph = get(c, style, &[(i as u32, 0.)]);
                    assert!(
                        matches!(glyph, Glyph::Single(FontId(7), GlyphId(id), false) if id == i as u32)
                    );
                }
            }
        }
        assert_eq!(calls.get(), 8);
        assert!(matches!(get('b', Flags::empty(), &[]), Glyph::Blank));
        assert!(matches!(
            get('c', Flags::empty(), &[(1, 3.)]),
            Glyph::Shaped
        ));
        assert!(matches!(
            get('d', Flags::empty(), &[(1, 0.), (2, 0.)]),
            Glyph::Shaped
        ));
        for c in ('\u{4e00}'..).take(MAX_GLYPHS * 2) {
            get(c, Flags::empty(), &[(1, 0.)]);
        }
        assert!(cache.other.len() <= MAX_GLYPHS);
    }

    #[test]
    fn growing_text_keeps_its_grid_and_reuses_the_last_glyph_size() {
        for scale in [1., 1.25, 1.5, 1.6, 2.] {
            for font in [9., 15., 22., 36.] {
                let native = Metrics::new(font, 0.6, 1.4, scale);
                for large in [false, true] {
                    let mut previous = 0.;
                    for i in 1..=100 {
                        let grid = native.scaled(i as f32 / 100.);
                        let (text, alpha) = grid.transition(native, scale, &[], large);
                        assert_eq!((text.width, text.height), (grid.width, grid.height));
                        assert!((previous..=1.).contains(&alpha));
                        if alpha > 0. {
                            assert!((text.font - grid.font).abs() * scale <= 0.501);
                        }
                        if i == 100 {
                            assert_eq!((text.font, alpha), (font, 1.));
                        }
                        previous = alpha;
                    }
                }
            }
        }
    }

    #[test]
    fn motion_cost_depends_on_variety_not_language() {
        let cells = |text: String| {
            text.chars()
                .map(|c| Cell {
                    c,
                    ..Cell::default()
                })
                .collect::<Vec<_>>()
        };
        let simple = cells("かな한글あいう汉字".repeat(360));
        let many = cells(('\u{4e00}'..).take(2048).collect());
        assert!(!costly_to_scale(&simple));
        assert!(costly_to_scale(&many));
        let native = Metrics::new(15., 0.6, 1.4, 1.);
        let grid = native.scaled(0.82);
        assert_eq!(grid.transition(native, 1., &many, true).1, 0.);
        assert_eq!(grid.transition(native, 1., &simple, true).1, 1.);
        let (text, alpha) = native.scaled(0.95).transition(native, 1., &many, true);
        assert!(alpha > 0. && alpha < 1.);
        assert_eq!(text.font, native.font);
    }

    #[test]
    fn cells_are_whole_device_pixels_at_every_scale() {
        for scale in [1., 1.2, 1.25, 1.333_333_4, 1.5, 1.6, 1.75, 2., 3.] {
            for font in 9..=36 {
                for (ratio, height) in [(0.6, 1.4), (0.602, 1.), (0.55, 1.25)] {
                    let m = Metrics::new(font as f32, ratio, height, scale);
                    let edge = |v: f32| (v * scale - 0.5).ceil() as i32;
                    for (cell, ideal) in [(m.width, ratio), (m.height, height)] {
                        let size = edge(cell);
                        assert!((cell - font as f32 * ideal).abs() * scale <= 0.51);
                        for i in 0..400 {
                            assert_eq!(edge(i as f32 * cell), i * size, "{font} {scale}");
                        }
                        let exact = Rect::new(0., 0., m.width * 80., m.height * 24.);
                        let fit = m.fit(exact, scale);
                        assert_eq!((fit.columns, fit.rows), (80, 24));
                    }
                }
            }
        }
        let m = Metrics::new(15., 0.6, 1.4, 1.);
        assert_eq!((m.width, m.height), (9., 21.));
    }

    #[test]
    fn only_cells_inside_the_pane_are_visited() {
        assert_eq!(visible(80., 8., 10), 10);
        assert_eq!(visible(80.00001, 8., 20), 10);
        for n in 2..=2048 {
            let width = 11. / 1.75;
            assert_eq!(visible(n as f32 * width, width, 4096), n);
        }
        assert_eq!(visible(81., 8., 20), 11);
        assert_eq!(visible(400., 8., 20), 20);
        assert_eq!(visible(0., 8., 20), 1);
    }

    #[test]
    fn an_underline_color_is_not_a_combining_character() {
        let mut cell = Cell::default();
        assert_eq!(marks_of(&cell), None);
        cell.set_underline_color(Some(Color::Indexed(1)));
        assert_eq!(cell.zerowidth(), Some(&[][..]));
        assert_eq!(marks_of(&cell), None);
        cell.push_zerowidth('\u{301}');
        assert_eq!(marks_of(&cell), Some(&['\u{301}'][..]));
    }

    #[test]
    fn every_underline_has_its_style() {
        for (flag, style) in [
            (Flags::UNDERLINE, Style::Single),
            (Flags::DOUBLE_UNDERLINE, Style::Double),
            (Flags::DOTTED_UNDERLINE, Style::Dotted),
            (Flags::DASHED_UNDERLINE, Style::Dashed),
            (Flags::UNDERCURL, Style::Curly),
        ] {
            assert_eq!(underline_style(flag | Flags::BOLD), Some(style));
        }
        assert_eq!(underline_style(Flags::STRIKEOUT | Flags::BOLD), None);
    }

    #[test]
    fn underlines_have_their_own_color() {
        let (theme, colors) = (Theme::default(), Colors::default());
        let mut cell = Cell::default();
        assert_eq!(underline_color(&cell, theme, &colors, 0x123456), 0x123456);
        cell.set_underline_color(Some(Color::Indexed(196)));
        for flags in [Flags::empty(), Flags::INVERSE] {
            cell.flags = flags;
            assert_eq!(underline_color(&cell, theme, &colors, 0x123456), 0xff0000);
        }
        for (flags, bg) in [
            (Flags::DIM, theme.color(cell.bg, &colors)),
            (Flags::DIM | Flags::INVERSE, theme.color(cell.fg, &colors)),
        ] {
            cell.flags = flags;
            let color = underline_color(&cell, theme, &colors, 0x123456);
            assert_eq!(color, mix(bg, 0xff0000, 0.58));
        }
    }

    #[test]
    fn neighbors_with_the_same_key_form_one_run() {
        let keys = [None, Some(1), Some(1), Some(2), None, None, Some(2)];
        let found: Vec<_> = runs(keys.len(), |i| keys[i]).collect();
        assert_eq!(found, [(1..3, 1), (3..4, 2), (6..7, 2)]);
        assert_eq!(runs(0, |_| Some(0)).count(), 0);
        assert_eq!(runs(3, |_| Some(0)).collect::<Vec<_>>(), [(0..3, 0)]);
    }

    #[test]
    fn columns_of_joining_text_are_shaped_apart() {
        let row = |text: &str| -> Vec<Cell> {
            text.chars()
                .map(|c| Cell {
                    c,
                    ..Cell::default()
                })
                .collect()
        };
        for (text, end) in [
            ("שם", 2),
            ("שם טוב  ", 6),
            ("שם  טוב", 2),
            ("שם טוב      תיאור", 6),
            ("שם | טוב", 2),
            ("שםabc", 2),
        ] {
            assert_eq!(phrase_end(&row(text), 0, |_| true), end, "{text}");
        }
        assert_eq!(phrase_end(&row("שם טוב"), 0, |i| i < 4), 4);
    }

    #[test]
    fn scripts_that_need_their_neighbors() {
        assert!("שمनখကខ".chars().all(joins));
        assert!(!"aéжλ漢かไ한😀─\u{e0b0}".chars().any(joins));
    }
}
