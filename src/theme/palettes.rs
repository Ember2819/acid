//! Base and bright ANSI colors are independent, so dim text, syntax colors and
//! selection backgrounds remain legible in both polarities.
use super::Theme;

pub struct Preset {
    pub id: &'static str,
    pub name: &'static str,
    pub palette: Option<Theme>,
}

const fn palette(id: &'static str, name: &'static str, roles: [u32; 5], ansi: [u32; 16]) -> Preset {
    let [background, foreground, accent, selection, selection_text] = roles;
    Preset {
        id,
        name,
        palette: Some(Theme {
            background,
            foreground,
            accent,
            selection,
            selection_text,
            cursor: foreground,
            ansi,
            contrast: crate::contrast::Level::Auto,
        }),
    }
}

pub static PRESETS: &[Preset] = &[
    Preset {
        id: "system",
        name: "System",
        palette: None,
    },
    palette(
        "graphite",
        "Graphite",
        [0x191a1c, 0xe0dfdb, 0xd4c6ac, 0x494740, 0xfffdf7],
        [
            0x232426, 0xf18883, 0xa0c990, 0xebc485, 0x91b6e6, 0xc7a6e0, 0x84c8c2, 0xd9d9d7,
            0x828488, 0xffa49a, 0xb6dfaa, 0xffd59c, 0xaecafa, 0xdbbcfa, 0x9edfd6, 0xfcfbf9,
        ],
    ),
    palette(
        "ink",
        "Ink",
        [0x0f1115, 0xd3d9e5, 0x95baf6, 0x2c4061, 0xf3f7fc],
        [
            0x1a1d25, 0xfb8594, 0x85d6a3, 0xeabf78, 0x81acf1, 0xc0a3ef, 0x78cadc, 0xd2d8e6,
            0x747f97, 0xffabb5, 0xacf4bf, 0xffd69b, 0xa3c6ff, 0xdec1ff, 0x8de8f7, 0xf9fbff,
        ],
    ),
    palette(
        "ember",
        "Ember",
        [0x201c1b, 0xe8dcd0, 0xf3a175, 0x603f31, 0xfff4e2],
        [
            0x302825, 0xff8873, 0xb7ce88, 0xeaca83, 0x95bddc, 0xd8a3cb, 0x7dd0be, 0xe0d5ca,
            0x938078, 0xffa58e, 0xc7ecaa, 0xffde98, 0xb8dfff, 0xf8bee6, 0x99efe1, 0xfff8ee,
        ],
    ),
    palette(
        "pine",
        "Pine",
        [0x14201f, 0xd4e2dc, 0x86d1b1, 0x294d41, 0xf1fff8],
        [
            0x1c302d, 0xf29087, 0x89d8a4, 0xe9c478, 0x8abde3, 0xcca0e4, 0x79d8d3, 0xd3e3da,
            0x788f88, 0xffaca3, 0xa1efc1, 0xffdb9b, 0xa8d9f9, 0xe5baff, 0x98f3ed, 0xf8fffc,
        ],
    ),
    palette(
        "iris",
        "Iris",
        [0x1e1d2a, 0xe0dfee, 0xc4aff6, 0x493e66, 0xfffbff],
        [
            0x2c2b3d, 0xfe8f9d, 0xa0d9b1, 0xf1cd90, 0x94bafa, 0xd9a0e4, 0x81d0df, 0xd5d3e7,
            0x88839e, 0xffafbc, 0xb8f1c6, 0xffe6b6, 0xb8d0ff, 0xf3bfff, 0xadf0fb, 0xfcfaff,
        ],
    ),
    palette(
        "paper",
        "Paper",
        [0xf5f2eb, 0x302e2b, 0x9d4d26, 0xe5cfb7, 0x261d17],
        [
            0x2a2725, 0xae3928, 0x3f7139, 0x865a0d, 0x266097, 0x834993, 0x146e70, 0xc1bcb3,
            0x756d64, 0xbf4533, 0x457a2d, 0x976413, 0x366bab, 0x9253a0, 0x087b7d, 0xfffef8,
        ],
    ),
    PORCELAIN,
];

pub(super) const PORCELAIN: Preset = palette(
    "porcelain",
    "Porcelain",
    [0xf7f8fa, 0x222b37, 0x275caa, 0xcadaf3, 0x142239],
    [
        0x202632, 0xb22b3c, 0x1e703c, 0x815903, 0x225caa, 0x7441a2, 0x026d79, 0xbec7d0, 0x6a7380,
        0xd3324d, 0x24824c, 0x9c6608, 0x2768be, 0x8a4bb4, 0x007b8a, 0xffffff,
    ],
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::mix;
    fn luminance(rgb: u32) -> f32 {
        let channel = |shift: u32| {
            let v = ((rgb >> shift) & 255) as f32 / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    /// The line under the current match has to stand out from its fill.
    #[test]
    fn current_match_line_is_visible() {
        for preset in PRESETS {
            let p = preset.palette.unwrap_or_default();
            let (a, b) = (luminance(p.accent) + 0.05, luminance(p.selection) + 0.05);
            assert!(a.max(b) / a.min(b) >= 3., "{}", preset.id);
        }
    }

    #[test]
    fn readable_palettes() {
        for preset in PRESETS {
            // "System" has no palette of its own; check what it falls back to.
            let p = preset.palette.unwrap_or_default();
            let (base, panel) = (p.base(), p.panel());
            let tab_hover = mix(base, p.foreground, 0.06);
            let row = mix(panel, p.accent, 0.18);
            // Color 0, and 7 and 15 on light themes, are meant as backgrounds.
            let ansi = (1..7).chain(8..15).map(|i| (p.ansi[i], p.background));
            // The opacities are those of the view: placeholders, grid captions,
            // idle tab numbers, and details and red items on a selected row.
            for (fg, bg) in [
                (p.secondary(0.61), p.background),
                (p.secondary(0.61), panel),
                (p.secondary(0.6), base),
                (p.secondary(0.62), tab_hover),
                (p.ink(0.82), row),
                (mix(p.ansi[1], p.text(), 0.2), row),
                (p.accent, base),
                (p.accent, row),
                (p.foreground, p.background),
                (p.accent, p.background),
                (p.selection_text, p.selection),
                (p.on_accent(), p.accent),
            ]
            .into_iter()
            .chain(ansi)
            {
                let a = luminance(fg) + 0.05;
                let b = luminance(bg) + 0.05;
                assert!(
                    a.max(b) / a.min(b) >= 4.5,
                    "{} {fg:06x} on {bg:06x}",
                    preset.id
                );
            }
        }
    }
}
