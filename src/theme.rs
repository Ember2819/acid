mod palettes;
pub use palettes::PRESETS;

use std::{env, path::PathBuf};

use alacritty_terminal::{
    term::color::Colors,
    vte::ansi::{Color, Rgb},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Theme {
    pub background: u32,
    pub foreground: u32,
    pub accent: u32,
    pub selection: u32,
    pub selection_text: u32,
    pub cursor: u32,
    pub ansi: [u32; 16],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            background: 0x13161d,
            foreground: 0xdce2eb,
            accent: 0x71adff,
            selection: 0x344f73,
            selection_text: 0xf3f7fd,
            cursor: 0xe4e9f4,
            ansi: [
                0x161923, 0xf3818a, 0x87d6a2, 0xe5c28a, 0x81b5fa, 0xc5a2ee, 0x75cdd6, 0xd8dce6,
                0x778398, 0xff97a0, 0xa1e5b3, 0xf7d9a9, 0x9acaff, 0xddbcff, 0x93e3e8, 0xf7f9fd,
            ],
        }
    }
}

pub fn mix(a: u32, b: u32, f: f32) -> u32 {
    let component = |shift: usize| {
        let a = ((a >> shift) & 255) as f32;
        let b = ((b >> shift) & 255) as f32;
        (a + (b - a) * f.clamp(0., 1.)).round() as u32
    };
    component(16) << 16 | component(8) << 8 | component(0)
}

pub fn dark(color: u32) -> bool {
    ((color >> 16) & 255) * 299 + ((color >> 8) & 255) * 587 + (color & 255) * 114 < 147000
}

pub fn rgb24(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

pub fn ansi_rgb(color: u32) -> Rgb {
    Rgb {
        r: (color >> 16) as u8,
        g: (color >> 8) as u8,
        b: color as u8,
    }
}

impl Theme {
    pub fn path() -> PathBuf {
        if let Some(file) = env::var_os("MULTI_TERM_THEME") {
            return file.into();
        }
        let state = env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(".local/state")
            });
        state.join("omarchy/current/theme/colors.toml")
    }

    pub fn from_file(path: &std::path::Path) -> anyhow::Result<Theme> {
        let source = crate::settings::read_document(path)
            .map_err(|e| anyhow::anyhow!("Cannot load {} · {e}", path.display()))?;
        let role = |name: &str| {
            source.lines().any(|line| {
                line.split_once('=').is_some_and(|(key, value)| {
                    key.trim() == name && Self::parse_color(value).is_some()
                })
            })
        };
        anyhow::ensure!(
            role("foreground") && role("background"),
            "Palette needs foreground and background colors"
        );
        Ok(Self::parse(&source))
    }

    fn parse_color(value: &str) -> Option<u32> {
        let hex = value
            .trim_start()
            .trim_start_matches(['"', '\'', '#'])
            .get(..6)?;
        u32::from_str_radix(hex, 16).ok()
    }

    fn parse(text: &str) -> Self {
        let mut theme = Self::default();
        let mut selection_text = None;
        let mut cursor = None;
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let Some(color) = Self::parse_color(value) else {
                continue;
            };
            match key.trim() {
                "foreground" => theme.foreground = color,
                "background" => theme.background = color,
                "accent" => theme.accent = color,
                "selection_background" => theme.selection = color,
                "selection_foreground" => selection_text = Some(color),
                "cursor" => cursor = Some(color),
                key => {
                    if let Some(i) = key
                        .strip_prefix("color")
                        .and_then(|n| n.parse::<usize>().ok())
                        && let Some(c) = theme.ansi.get_mut(i)
                    {
                        *c = color;
                    }
                }
            }
        }
        theme.selection_text = selection_text.unwrap_or(if dark(theme.selection) {
            0xffffff
        } else {
            0x13151b
        });
        theme.cursor = cursor.unwrap_or(theme.foreground);
        theme
    }

    pub fn base(self) -> u32 {
        mix(
            self.background,
            if dark(self.background) {
                0x000107
            } else {
                0x818693
            },
            if dark(self.background) { 0.37 } else { 0.12 },
        )
    }
    pub fn ink(self, opacity: f32) -> u32 {
        mix(self.background, self.foreground, opacity)
    }
    /// Secondary text. The same mix has less contrast on a light background, so
    /// it needs more ink there. Rules, borders and fills keep using `ink`.
    pub fn secondary(self, opacity: f32) -> u32 {
        self.ink(if dark(self.background) {
            opacity
        } else {
            opacity + (1. - opacity) * 0.35
        })
    }
    pub fn raised(self) -> u32 {
        self.ink(0.052)
    }
    pub fn panel(self) -> u32 {
        if dark(self.background) {
            self.ink(0.073)
        } else {
            0xffffff
        }
    }
    pub fn text(self) -> u32 {
        mix(
            self.foreground,
            if dark(self.background) { 0xffffff } else { 0 },
            0.46,
        )
    }
    pub fn on_accent(self) -> u32 {
        let linear = |shift: u32| {
            let channel = ((self.accent >> shift) & 255) as f32 / 255.;
            if channel <= 0.04045 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        };
        let luminance = 0.2126 * linear(16) + 0.7152 * linear(8) + 0.0722 * linear(0);
        if luminance < 0.19 { 0xffffff } else { 0x0d1118 }
    }

    pub fn indexed(self, n: usize) -> u32 {
        match n {
            0..16 => self.ansi[n],
            16..232 => {
                let n = n - 16;
                let c = |n: usize| -> u32 { if n == 0 { 0 } else { 55 + n as u32 * 40 } };
                (c(n / 36) << 16) | (c(n / 6 % 6) << 8) | c(n % 6)
            }
            232..256 => (8 + (n as u32 - 232) * 10) * 0x010101,
            256 => self.foreground,
            257 => self.background,
            258 => self.cursor,
            259..267 => mix(self.background, self.ansi[n - 259], 0.6),
            267 => self.text(),
            268 => self.ink(0.65),
            _ => self.foreground,
        }
    }

    pub fn color(self, c: Color, colors: &Colors) -> u32 {
        let i = match c {
            Color::Spec(c) => return rgb24(c),
            Color::Indexed(i) => i as usize,
            Color::Named(c) => c as usize,
        };
        colors[i].map(rgb24).unwrap_or_else(|| self.indexed(i))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_quoted_and_bare_theme_with_comments() {
        let t = Theme::parse(
            "background = \"#ffffff\" # paper\nforeground='#242424'\naccent = #4477aa\ncolor2 = 004200\ncolor17 = #112233",
        );
        assert_eq!(
            (t.background, t.cursor, t.accent, t.ansi[2]),
            (0xffffff, 0x242424, 0x4477aa, 0x4200)
        );
        assert!(dark(t.text()));
        assert!(!dark(t.base()));
    }
    #[test]
    fn xterm_colors() {
        let t = Theme::default();
        assert_eq!(t.indexed(16), 0);
        assert_eq!(t.indexed(46), 0x00ff00);
        assert_eq!(t.indexed(231), 0xffffff);
        assert_eq!(t.indexed(232), 0x080808);
        assert_eq!(t.indexed(255), 0xeeeeee);
    }
}
