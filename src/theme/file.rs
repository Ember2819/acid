//! Personal and Omarchy palettes share a small set of color assignments.
//! Read quoted TOML, as well as older palettes that use bare hex values.
use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};

use super::{Theme, dark, mix, palettes::PORCELAIN};

const ANSI: [&str; 16] = [
    "background",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "foreground",
    "muted",
    "bright_red",
    "bright_green",
    "bright_yellow",
    "bright_blue",
    "bright_magenta",
    "bright_cyan",
    "bright_foreground",
];

fn color(value: &str) -> Option<u32> {
    let value = value.trim_start();
    let quote = value
        .starts_with(['"', '\''])
        .then(|| value.as_bytes()[0] as char);
    let digits = quote.map_or(value, |_| &value[1..]);
    let digits = digits.strip_prefix('#').unwrap_or(digits);
    let hex = digits.get(..6)?;
    let mut tail = &digits[6..];
    if let Some(quote) = quote {
        tail = tail.strip_prefix(quote)?;
    }
    let tail = tail.trim_start();
    if (!tail.is_empty() && !tail.starts_with('#')) || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(hex, 16).ok()
}

impl Theme {
    pub fn from_file(path: &Path) -> Result<Self> {
        let source = crate::settings::read_document(path)
            .map_err(|e| anyhow::anyhow!("Cannot load {} · {e}", path.display()))?;
        Self::parse(&source)
    }

    fn parse(source: &str) -> Result<Self> {
        let colors: HashMap<_, _> = source
            .lines()
            .filter_map(|line| {
                let (key, value) = line.split_once('=')?;
                Some((key.trim(), color(value)?))
            })
            .collect();
        let get = |key: &str| colors.get(key).copied();
        let first = |keys: &[&str]| keys.iter().find_map(|key| get(key));
        let (background, foreground) = first(&["background", "bg", "color0"])
            .zip(first(&["foreground", "fg", "color7"]))
            .context("Palette needs foreground and background colors")?;
        let is_dark = dark(background);
        let fallback = if is_dark {
            Self::default()
        } else {
            PORCELAIN.palette.unwrap()
        };

        // Omarchy uses the main colors as ANSI 0 and 7. A personal palette
        // with only a foreground and background keeps separate black and
        // white ink. Explicit colorN assignments always win.
        let semantic = ANSI
            .iter()
            .enumerate()
            .any(|(i, &name)| !matches!(i, 0 | 7) && get(name).is_some());
        let bright = first(&["bright_foreground", "bright_fg"]);
        let mut ansi = fallback.ansi;
        for (i, &name) in ANSI.iter().enumerate() {
            let named = match i {
                0 => semantic.then_some(background),
                5 => first(&[name, "purple"]),
                7 => semantic.then_some(foreground),
                8 => first(&[name, "dark_foreground", "dark_fg"]),
                13 => first(&[name, "bright_purple"]),
                15 => bright,
                _ => get(name),
            };
            if let Some(c) = get(&format!("color{i}")).or(named) {
                ansi[i] = c;
            } else if (9..=14).contains(&i) && get(ANSI[i - 8]).is_some() {
                ansi[i] = mix(ansi[i - 8], if is_dark { 0xffffff } else { 0 }, 0.2);
            }
        }
        let selection = first(&["selection_background", "selection"]).unwrap_or(fallback.selection);
        let selection_text = get("selection_foreground").unwrap_or_else(|| {
            if let Some(text) = bright
                && dark(text) != dark(selection)
            {
                text
            } else if dark(selection) {
                0xffffff
            } else {
                0x13151b
            }
        });
        Ok(Self {
            background,
            foreground,
            accent: get("accent").unwrap_or(fallback.accent),
            selection,
            selection_text,
            cursor: get("cursor").or(bright).unwrap_or(foreground),
            ansi,
            contrast: fallback.contrast,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_quoted_and_bare_theme_with_comments() {
        let t = Theme::parse(
            "background = \"#ffffff\" # paper\nforeground='#242424'\naccent = #4477aa\ncolor2 = 004200\ncolor17 = #112233",
        ).unwrap();
        assert_eq!(
            (t.background, t.cursor, t.accent, t.ansi[2]),
            (0xffffff, 0x242424, 0x4477aa, 0x4200)
        );
        assert!(dark(t.text()));
        assert!(!dark(t.base()));
        assert!(dark(t.ansi[1]));
    }

    #[test]
    fn named_colors_and_legacy_numbers_can_mix() {
        let source = "background='#eff1f5'\nforeground='#4c4f69'\nselection='#ccd0da'\nmuted='#acb0be'\nbright_foreground='#404364'\nblue='#1e66f5'\nbright_blue='#4793ff'\n";
        let t = Theme::parse(source).unwrap();
        assert_eq!((t.ansi[0], t.ansi[7]), (0xeff1f5, 0x4c4f69));
        assert_eq!(
            (t.ansi[4], t.ansi[8], t.ansi[12]),
            (0x1e66f5, 0xacb0be, 0x4793ff)
        );
        assert_eq!(
            (t.selection, t.selection_text, t.cursor),
            (0xccd0da, 0x404364, 0x404364)
        );
        let t = Theme::parse(&format!(
            "color4='#112233'\nselection_background='#445566'\n{source}"
        ))
        .unwrap();
        assert_eq!(
            (t.ansi[4], t.selection, t.selection_text),
            (0x112233, 0x445566, 0xffffff)
        );
        let t = Theme::parse("color0=#221100\ncolor7=#aaaeee\ncolor5=998877").unwrap();
        assert_eq!(
            (t.background, t.foreground, t.ansi[5]),
            (0x221100, 0xaaaeee, 0x998877)
        );
    }

    #[test]
    fn incomplete_edits_are_not_valid_palettes() {
        for value in [
            "",
            "#fffff",
            "#fffffff",
            "'ffffff",
            "\"#112233'",
            "fffffezzz",
            "#00xx00",
            "＋fffff",
            "00000☀",
        ] {
            assert!(Theme::parse(&format!("bg=#000000\nfg={value}")).is_err());
        }
    }
}
