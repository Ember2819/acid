//! Prepare swatches without doing filesystem work during a keypress or paint.
//! Read only the dedicated theme directory, never the rest of the config tree.
use super::*;
use std::{
    fs,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(in crate::view::preferences) fn theme_name(value: &str) -> String {
    if let Some(preset) = PRESETS.iter().find(|p| p.id == value) {
        return preset.name.into();
    }
    let name = Path::new(value)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Custom");
    let name = crate::terminal::clean_label(name);
    if PRESETS.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
        format!("{name} · Custom")
    } else {
        name
    }
}

fn discover(dir: &Path, skip: &str, cancelled: &AtomicBool) -> Vec<Entry> {
    let Ok(files) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for file in files.flatten() {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(name) = file.file_name().into_string() else {
            continue;
        };
        if !name.ends_with(".toml") || name.starts_with('.') || name.chars().any(char::is_control) {
            continue;
        }
        let value = format!("themes/{name}");
        if value == skip {
            continue;
        }
        let Ok(palette) = Theme::from_file(&file.path()) else {
            continue;
        };
        entries.push(Entry {
            label: theme_name(&value),
            value,
            palette: Some(palette),
        });
    }
    entries.sort_by_cached_key(|e| (e.label.to_lowercase(), e.value.clone()));
    entries
}

pub(in crate::view::preferences) struct Themes {
    pub(super) entries: Vec<Entry>,
    scan: Option<gpui::Task<()>>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Themes {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Themes {
    pub(in crate::view::preferences) fn new(
        desk: &Workspace,
        window: gpui::WindowHandle<View>,
        cx: &mut Context<Workspace>,
    ) -> Self {
        let current = &desk.settings.theme;
        let mut entries: Vec<_> = PRESETS
            .iter()
            .map(|p| Entry {
                label: p.name.into(),
                value: p.id.into(),
                palette: p
                    .palette
                    .or_else(|| (p.id == current).then_some(desk.theme)),
            })
            .collect();
        // Keep the active theme visible, even if it is a path outside themes/.
        if !entries.iter().any(|e| e.value == *current) {
            entries.push(Entry {
                label: theme_name(current),
                value: current.clone(),
                palette: Some(desk.theme),
            });
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let current = current.clone();
        let scan = cx.spawn(async move |_, cx| {
            let (system, extra) = smol::unblock(move || {
                let system = Settings {
                    theme: "system".into(),
                    ..Default::default()
                }
                .palette()
                .ok();
                let dir = crate::settings::config_dir().join("themes");
                (system, discover(&dir, &current, &stop))
            })
            .await;
            let _ = window.update(cx, |view, _, cx| {
                let Some(state) = &mut view.preferences else {
                    return;
                };
                let themes = &mut state.themes;
                themes.scan = None;
                if let Some(entry) = themes.entries.iter_mut().find(|e| e.value == "system")
                    && entry.palette.is_none()
                {
                    entry.palette = system;
                    view.workspace.update(cx, |desk, cx| {
                        if desk.settings.theme == "system" {
                            if let Some(palette) = system {
                                desk.apply(desk.settings.clone(), palette, cx);
                                cx.notify();
                            } else {
                                view.save_error = Some(
                                    "Check the system palette or choose another theme.".into(),
                                );
                            }
                        }
                    });
                }
                themes.entries.extend(extra);
                if let Some(picker) = &mut state.picker
                    && picker.field == Field::Theme
                {
                    // Existing entries keep their indices, so loading personal
                    // palettes can never move the row under the pointer.
                    picker.entries.clone_from(&themes.entries);
                    picker.loading = false;
                    picker.filter_entries();
                    let index = picker.index;
                    if picker.submit && !picker.visible.is_empty() {
                        view.workspace
                            .clone()
                            .update(cx, |desk, cx| view.select_option(index, desk, cx));
                    }
                }
                cx.notify();
            });
        });
        Self {
            entries,
            scan: Some(scan),
            cancelled,
        }
    }

    pub(in crate::view::preferences) fn loading(&self) -> bool {
        self.scan.is_some()
    }

    pub(in crate::view::preferences) fn palette(&self, value: &str) -> Option<Theme> {
        self.entries.iter().find(|e| e.value == value)?.palette
    }

    pub(in crate::view::preferences) fn cycle(&self, value: &str, step: i8) -> String {
        let current = self
            .entries
            .iter()
            .position(|e| e.value == value)
            .unwrap_or(0) as isize;
        let index = (current + step as isize).rem_euclid(self.entries.len() as isize);
        self.entries[index as usize].value.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_palettes_are_named_filtered_and_sorted_without_recursing() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let palette = "background='#111111'\nforeground='#eeeeee'\n";
        for name in [
            "sunset.toml",
            "Paper.toml",
            "Atlas.toml",
            "current.toml",
            "copy.txt",
            ".draft.toml",
        ] {
            fs::write(dir.join(name), palette).unwrap();
        }
        fs::write(dir.join("bad.toml"), "accent='#223344'").unwrap();
        fs::create_dir(dir.join("nested.toml")).unwrap();
        std::os::unix::fs::symlink(dir.join("copy.txt"), dir.join("Blue hour.toml")).unwrap();
        let stop = AtomicBool::new(false);
        let entries = discover(dir, "themes/current.toml", &stop);
        assert_eq!(
            entries.iter().map(|e| e.label.as_str()).collect::<Vec<_>>(),
            ["Atlas", "Blue hour", "Paper · Custom", "sunset"]
        );
        assert_eq!(entries[1].value, "themes/Blue hour.toml");
        assert_eq!(entries[1].palette.unwrap().background, 0x111111);
        stop.store(true, Ordering::Relaxed);
        assert!(discover(dir, "", &stop).is_empty());
    }
}
