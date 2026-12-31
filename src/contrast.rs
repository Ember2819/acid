//! Minimum contrast for terminal text.
//!
//! Programs pick colors without knowing the background. This moves a text color
//! that is too close to its background to the nearest luminance that is
//! readable. Light is additive: in linear RGB, scaling a color keeps its hue
//! and saturation exactly and scales its luminance, so no search is needed.
use std::sync::LazyLock;

use crate::theme::{Theme, dark, mix};
use alacritty_terminal::{
    term::{
        cell::{Cell, Flags},
        color::Colors,
    },
    vte::ansi::Color,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Original,
    #[default]
    Auto,
    High,
}

#[derive(PartialEq, Eq)]
struct Source {
    fg: Color,
    bg: Color,
    flags: Flags,
    art: bool,
}

/// Resolve ink once per run, identically for the live grid and the smaller
/// GPU previews. Selection and cursor colors are painted on top.
pub struct CellColors<'a> {
    theme: Theme,
    overrides: &'a Colors,
    contrast: Option<Contrast>,
    last: Option<(Source, (u32, u32))>,
}

impl<'a> CellColors<'a> {
    pub fn new(theme: Theme, overrides: &'a Colors, background: u32) -> Self {
        let tenths = match theme.contrast {
            Level::Original => 0,
            Level::Auto if dark(background) => 30,
            Level::Auto => 45,
            Level::High => 70,
        };
        Self {
            theme,
            overrides,
            contrast: Contrast::new(tenths),
            last: None,
        }
    }

    #[inline]
    pub fn resolve(&mut self, cell: &Cell) -> (u32, u32) {
        let source = Source {
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags & (Flags::INVERSE | Flags::DIM),
            art: self.contrast.is_some() && is_art(cell.c),
        };
        if let Some((key, colors)) = &self.last
            && *key == source
        {
            return *colors;
        }
        let mut fg = self.theme.color(cell.fg, self.overrides);
        let mut bg = self.theme.color(cell.bg, self.overrides);
        if source.flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let contrast = self.contrast.filter(|_| !source.art);
        fg = readable(fg, bg, source.flags.contains(Flags::DIM), contrast);
        self.last = Some((source, (fg, bg)));
        (fg, bg)
    }
}

/// Linear light for each sRGB channel value.
static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let v = i as f32 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
});

/// Absorbs rounding, so that an adjusted color passes when it is seen again.
const SLACK: f32 = 1e-5;

#[derive(Clone, Copy)]
struct Contrast {
    linear: &'static [f32; 256],
    ratio: f32,
}

impl Contrast {
    /// A WCAG ratio in tenths, from 11 to 210. Anything lower turns this off.
    fn new(tenths: u8) -> Option<Self> {
        (tenths > 10).then(|| Self {
            linear: &LINEAR,
            ratio: f32::from(tenths.min(210)) / 10.,
        })
    }

    fn text(self, fg: u32, bg: u32) -> u32 {
        self.reach(fg, bg, self.ratio)
    }

    /// Dimmed text only needs half of the way, so it still looks dimmed.
    fn dimmed(self, fg: u32, bg: u32) -> u32 {
        self.reach(fg, bg, (1. + self.ratio) / 2.)
    }

    fn reach(self, fg: u32, bg: u32, ratio: f32) -> u32 {
        // Text in the color of its background is meant to be invisible.
        if fg == bg {
            return fg;
        }
        let [f, b] = [fg, bg].map(|c| luminance(self.channels(c)));
        if f.max(b) + 0.05 + SLACK >= (f.min(b) + 0.05) * ratio {
            return fg;
        }
        let darker = (b + 0.05) / ratio - 0.05;
        let lighter = (b + 0.05) * ratio - 0.05;
        // Stay on the same side of the background if that side has room.
        let darken = match (darker >= 0., lighter <= 1.) {
            (true, true) => f < b,
            (false, false) => (b + 0.05) * (b + 0.05) > 0.05 * 1.05,
            (room, _) => room,
        };
        if darken {
            // A background that is not black leaves `f` above zero here.
            let scale = darker.max(0.) / f.max(f32::MIN_POSITIVE);
            self.pack(fg, |c| c * scale, false)
        } else {
            // Brighten the color itself first. Add white once a channel is full.
            let target = lighter.min(1.);
            let peak = self.channels(fg).into_iter().fold(0., f32::max);
            let scale = if peak > 0. {
                (target / f).min(1. / peak)
            } else {
                0.
            };
            let y = (f * scale).min(1.);
            let white = if y < target {
                (target - y) / (1. - y)
            } else {
                0.
            };
            self.pack(fg, |c| c * scale + (1. - c * scale) * white, true)
        }
    }

    fn channels(self, color: u32) -> [f32; 3] {
        [16, 8, 0].map(|shift| self.linear[(color >> shift & 255) as usize])
    }

    /// Back to sRGB, rounding away from the background so the ratio holds.
    fn pack(self, color: u32, change: impl Fn(f32) -> f32, up: bool) -> u32 {
        self.channels(color).into_iter().fold(0, |packed, c| {
            let c = change(c);
            let i = if up {
                self.linear.partition_point(|&v| v < c).min(255)
            } else {
                self.linear.partition_point(|&v| v <= c) - 1
            };
            packed << 8 | i as u32
        })
    }
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// The color of text after dimming and, if it is on, the minimum contrast.
fn readable(mut fg: u32, bg: u32, dim: bool, contrast: Option<Contrast>) -> u32 {
    if let Some(contrast) = contrast {
        fg = contrast.text(fg, bg);
    }
    if dim {
        fg = mix(bg, fg, 0.58);
        if let Some(contrast) = contrast {
            fg = contrast.dimmed(fg, bg);
        }
    }
    fg
}

/// Characters that draw shapes or pixels, where the color is the content and
/// often has to match a background next to it.
fn is_art(c: char) -> bool {
    c >= '\u{2500}'
        && matches!(c,
            '\u{2500}'..='\u{25ff}'         // Lines, blocks, geometric shapes
            | '\u{2800}'..='\u{28ff}'       // Braille plots
            | '\u{e0b0}'..='\u{e0d7}'       // Powerline separators
            | '\u{1cc00}'..='\u{1cebf}'     // Legacy computing supplement
            | '\u{1fb00}'..='\u{1fbff}'     // Legacy computing: sextants, wedges
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ratio(a: u32, b: u32) -> f32 {
        let c = Contrast::new(45).unwrap();
        let [a, b] = [a, b].map(|v| luminance(c.channels(v)) + 0.05);
        a.max(b) / a.min(b)
    }

    /// A spread of colors, including both ends of every channel.
    fn colors() -> impl Iterator<Item = u32> + Clone {
        const STEPS: [u32; 7] = [0, 1, 38, 95, 128, 201, 255];
        STEPS.into_iter().flat_map(|r| {
            STEPS
                .into_iter()
                .flat_map(move |g| STEPS.into_iter().map(move |b| r << 16 | g << 8 | b))
        })
    }

    #[test]
    fn respect_overrides_inversion_and_drawing_characters() {
        use crate::theme::ansi_rgb;
        use alacritty_terminal::vte::ansi::NamedColor;
        let mut screen = Colors::default();
        screen[NamedColor::Background] = Some(ansi_rgb(0xeeeeee));
        screen[1] = Some(ansi_rgb(0xffffff));
        let theme = Theme::default();
        let mut colors = CellColors::new(theme, &screen, 0xeeeeee);
        let mut cell = Cell {
            c: 'x',
            fg: Color::Indexed(1),
            ..Cell::default()
        };
        let normal = colors.resolve(&cell);
        assert_eq!(normal.1, 0xeeeeee);
        assert!(ratio(normal.0, normal.1) >= 4.5);
        cell.c = '█';
        assert_eq!(colors.resolve(&cell), (0xffffff, 0xeeeeee));
        cell.c = 'x';
        assert_eq!(colors.resolve(&cell), normal);
        cell.flags = Flags::INVERSE;
        let inverted = colors.resolve(&cell);
        assert_eq!(inverted.1, 0xffffff);
        assert!(ratio(inverted.0, inverted.1) >= 4.5);
        let original = Theme {
            contrast: Level::Original,
            ..theme
        };
        assert_eq!(
            CellColors::new(original, &screen, 0xeeeeee).resolve(&cell),
            (0xeeeeee, 0xffffff)
        );
    }

    #[test]
    fn every_pair_reaches_the_ratio_or_an_extreme() {
        for tenths in [11, 30, 45, 70, 210] {
            let c = Contrast::new(tenths).unwrap();
            for bg in colors() {
                for fg in colors().filter(|&fg| fg != bg) {
                    let new = c.text(fg, bg);
                    assert!(
                        ratio(new, bg) >= c.ratio - 0.002 || matches!(new, 0 | 0xffffff),
                        "{fg:06x} on {bg:06x} at {tenths}: {new:06x} {}",
                        ratio(new, bg)
                    );
                    assert_eq!(c.text(new, bg), new, "{fg:06x} on {bg:06x} moves twice");
                    if ratio(fg, bg) >= c.ratio {
                        assert_eq!(new, fg, "readable text changed");
                    }
                }
            }
        }
        // Black or white always reaches 4.5, so up to there it is a guarantee.
        let c = Contrast::new(45).unwrap();
        for bg in colors() {
            for fg in colors().filter(|&fg| fg != bg) {
                assert!(ratio(c.text(fg, bg), bg) >= 4.498);
            }
        }
    }

    #[test]
    fn text_changes_no_more_than_needed() {
        let c = Contrast::new(45).unwrap();
        for bg in [0xf5f2eb, 0xffffff, 0x191a1c, 0x000000] {
            for fg in colors().filter(|&fg| fg != bg && ratio(fg, bg) < 4.5) {
                let new = ratio(c.text(fg, bg), bg);
                // One step of each channel is all that rounding may add.
                assert!(new < 4.65, "{fg:06x} on {bg:06x}: {new}");
            }
        }
    }

    #[test]
    fn hues_keep_their_channel_order() {
        let c = Contrast::new(45).unwrap();
        for bg in [0xf5f2eb, 0x191a1c, 0x344f73] {
            for fg in colors().filter(|&fg| fg != bg) {
                let new = c.text(fg, bg);
                let [r, g, b] = [16, 8, 0].map(|s| (fg >> s & 255, new >> s & 255));
                for (x, y) in [(r, g), (g, b), (r, b)] {
                    let (low, high) = if x.0 <= y.0 { (x, y) } else { (y, x) };
                    assert!(low.1 <= high.1, "{fg:06x} on {bg:06x}: {new:06x}");
                }
            }
        }
    }

    #[test]
    fn intent_is_kept() {
        assert!([0, 1, 10].iter().all(|&t| Contrast::new(t).is_none()));
        let c = Contrast::new(45).unwrap();
        for color in colors() {
            assert_eq!(c.text(color, color), color, "concealed text");
            assert_eq!(c.dimmed(color, color), color, "concealed text");
        }
        // Dimmed text is readable, but never catches up with the same text.
        for (fg, bg) in [(0xc1bcb3, 0xf5f2eb), (0x5c6370, 0x191a1c)] {
            let normal = c.text(fg, bg);
            let dim = c.dimmed(mix(bg, normal, 0.58), bg);
            assert!(ratio(dim, bg) >= 2.74 && ratio(dim, bg) < ratio(normal, bg) - 1.);
        }
    }

    #[test]
    fn only_drawings_are_art() {
        assert!("─│╭█▀░▌■▲●⣿\u{e0b0}\u{1fb00}".chars().all(is_art));
        assert!(!" aé字→·✓❯⏺😀\u{f015}".chars().any(is_art));
    }
}
