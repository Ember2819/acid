//! Preferences are plain TOML. The settings panel only writes fields the user
//! changed and re-reads the file before applying a patch, preserving comments.
pub(crate) mod watch;

use std::{
    env, fs,
    io::{ErrorKind, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

use alacritty_terminal::{term::Config, vte::ansi::CursorShape};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use toml_edit::DocumentMut;

use crate::theme::{PRESETS, Theme};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cursor {
    #[default]
    Block,
    Beam,
    Underline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Motion {
    #[default]
    Full,
    Quick,
    Off,
}

impl Motion {
    pub fn factor(self) -> f32 {
        match self {
            Self::Full => 1.,
            Self::Quick => 0.55,
            Self::Off => 0.,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub theme: String,
    pub font: String,
    pub font_size: u16,
    pub line_height: f32,
    pub padding: u16,
    pub cursor: Cursor,
    pub vertical_tabs: bool,
    pub tab_numbers: bool,
    pub activity: bool,
    pub previews: bool,
    pub preview_delay: u64,
    pub motion: Motion,
    pub copy_on_select: bool,
    pub scrollback: usize,
    pub inherit_directory: bool,
    pub focus_follows_mouse: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            font: String::new(),
            font_size: 15,
            line_height: 1.4,
            padding: 16,
            cursor: Cursor::Block,
            vertical_tabs: false,
            tab_numbers: true,
            activity: true,
            previews: true,
            preview_delay: 400,
            motion: Motion::Full,
            copy_on_select: false,
            scrollback: 10_000,
            inherit_directory: true,
            focus_follows_mouse: false,
        }
    }
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("Cannot read {}", path.display())),
    }
}

pub fn config_dir() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| env::home_dir().unwrap_or_default().join(".config"))
        .join("multi-term")
}

impl Settings {
    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    pub fn load() -> Result<Self> {
        let mut config = Self::parse(&read(&Self::path())?)?;
        if let Ok(font) = env::var("MULTI_TERM_FONT") {
            config.font = font;
        }
        if let Some(size) = env::var("MULTI_TERM_FONT_SIZE")
            .ok()
            .and_then(|n| n.parse::<u16>().ok())
        {
            config.font_size = size.clamp(9, 36);
        }
        if env::var_os("MULTI_TERM_REDUCE_MOTION").is_some() {
            config.motion = Motion::Off;
        }
        Ok(config)
    }

    pub fn parse(source: &str) -> Result<Self> {
        let config: Self = toml::from_str(source)
            .map_err(|e| anyhow::anyhow!("Invalid config.toml · {}", e.message()))?;
        ensure!(
            (9..=36).contains(&config.font_size),
            "font_size must be between 9 and 36"
        );
        ensure!(
            (1.0..=2.2).contains(&config.line_height),
            "line_height must be between 1.0 and 2.2"
        );
        ensure!(config.padding <= 64, "padding must be between 0 and 64");
        ensure!(
            config.preview_delay <= 5000,
            "preview_delay must be between 0 and 5000 ms"
        );
        ensure!(
            config.scrollback <= 100_000,
            "scrollback must be between 0 and 100000 lines"
        );
        ensure!(
            !config.font.chars().any(char::is_control),
            "Invalid font name"
        );
        ensure!(
            PRESETS.iter().any(|t| t.id == config.theme) || config.theme.ends_with(".toml"),
            "Theme must be a preset or a .toml palette"
        );
        Ok(config)
    }

    pub fn terminal_options(&self) -> Config {
        let mut config = Config {
            scrolling_history: self.scrollback,
            kitty_keyboard: true,
            vi_mode_cursor_style: Some(alacritty_terminal::vte::ansi::CursorStyle {
                shape: CursorShape::Block,
                blinking: false,
            }),
            ..Config::default()
        };
        config.default_cursor_style.shape = match self.cursor {
            Cursor::Block => CursorShape::Block,
            Cursor::Underline => CursorShape::Underline,
            Cursor::Beam => CursorShape::Beam,
        };
        config
    }

    pub fn theme_path(&self) -> Option<PathBuf> {
        match self.theme.as_str() {
            "system" => Some(Theme::path()),
            custom if custom.ends_with(".toml") => {
                Some(if let Some(relative) = custom.strip_prefix("~/") {
                    env::home_dir().unwrap_or_default().join(relative)
                } else {
                    config_dir().join(custom)
                })
            }
            _ => None,
        }
    }

    pub fn palette(&self) -> Result<Theme> {
        if let Some(path) = self.theme_path() {
            if self.theme == "system" && !path.is_file() {
                return Ok(Theme::default());
            }
            return Theme::from_file(&path);
        }
        PRESETS
            .iter()
            .find(|p| p.id == self.theme)
            .and_then(|p| p.palette)
            .context("Unknown color theme")
    }

    pub fn save(&self, before: &Self) -> Result<()> {
        Self::write_to(&Self::path(), before, self)
    }

    fn write_to(path: &Path, before: &Self, after: &Self) -> Result<()> {
        if before == after {
            return Ok(());
        }
        let prior = toml::Table::try_from(before)?;
        let changes = toml::to_string(after)?.parse::<DocumentMut>()?;
        let mut file = read(path)?
            .parse::<DocumentMut>()
            .map_err(|_| anyhow::anyhow!("Could not save · config.toml contains invalid TOML"))?;
        let current = toml::Table::try_from(after)?;
        for (key, value) in &current {
            if prior.get(key) == Some(value) {
                continue;
            }
            let mut next = changes[key].clone();
            if let (Some(old), Some(new)) = (
                file.get(key).and_then(|i| i.as_value()),
                next.as_value_mut(),
            ) {
                *new.decor_mut() = old.decor().clone();
            }
            file[key] = next;
        }
        let data = file.to_string();
        Self::parse(&data)?;
        atomic_write(path, &data)
    }
}

pub fn atomic_write(path: &Path, data: &str) -> Result<()> {
    // Keep a dotfiles symlink intact. A stale or unresolvable link should fail
    // cleanly rather than being silently replaced.
    let path = if path.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let dir = path.parent().context("Missing configuration directory")?;
    fs::create_dir_all(dir)?;
    let temporary = dir.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id()
    ));
    let mut out = fs::OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let result = (|| -> Result<()> {
        out.write_all(data.as_bytes())?;
        out.sync_all()?;
        fs::rename(&temporary, &path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn realistic_inputs_and_limits() {
        let s =
            Settings::parse("font_size=17\ncursor='beam'\nmotion='quick'\nvertical_tabs=true\n")
                .unwrap();
        assert_eq!(s.font_size, 17);
        assert!(s.vertical_tabs);
        assert_eq!(
            s.terminal_options().default_cursor_style.shape,
            CursorShape::Beam
        );
        for bad in [
            "padding=1000",
            "font_size=4",
            "line_height=nan",
            "cursor='none'",
            "theme='unknown'",
            "scrollback=2000000000",
            "unknown=true",
        ] {
            assert!(Settings::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn partial_save_keeps_comments_external_changes_and_symlinks() {
        let dir = std::env::temp_dir().join(format!("multi-term-prefs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        let link = dir.join("link.toml");
        fs::write(
            &path,
            "# project defaults\nfont_size = 16 # pixels\npadding = 23\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let mut s = Settings::default();
        let before = s.clone();
        s.font_size = 20;
        s.previews = false;
        Settings::write_to(&link, &before, &s).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(link.is_symlink());
        assert!(text.contains("font_size = 20 # pixels"));
        assert!(text.contains("# project defaults"));
        assert_eq!(Settings::parse(&text).unwrap().padding, 23);
        assert!(!Settings::parse(&text).unwrap().previews);
        assert!(!text.contains("scrollback"));
        fs::remove_dir_all(dir).unwrap();
    }
}
