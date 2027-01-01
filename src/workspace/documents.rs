//! Read settings, theme and shortcuts together on a worker. A slow home
//! directory must not stop terminal input or animation during live reload.

use anyhow::Result;

use super::Workspace;
use crate::{
    bindings::Bindings,
    settings::{Settings, watch::Watcher},
    theme::Theme,
};

pub struct Documents {
    pub(super) bindings: Result<Bindings>,
    pub(super) settings: Result<(Settings, Theme)>,
}

impl Documents {
    pub fn validate(self) -> Result<()> {
        self.bindings?;
        self.settings?;
        Ok(())
    }

    pub fn read() -> Self {
        Self::load(None)
    }

    pub(super) fn observe() -> (Watcher, Self) {
        let mut watcher = Watcher::new();
        let documents = Self::load(Some(&mut watcher));
        (watcher, documents)
    }

    fn load(mut watcher: Option<&mut Watcher>) -> Self {
        let keys = Workspace::keys_path();
        if let Some(watch) = &mut watcher {
            watch.add(&Settings::path());
            watch.add(&keys);
        }
        let bindings = Bindings::load(&keys);
        let settings = Settings::load().and_then(|settings| {
            // Watch the requested theme before reading it. This includes
            // palettes which are temporarily missing or invalid.
            if let Some(watch) = watcher
                && let Some(path) = settings.theme_path()
            {
                watch.add(&path);
            }
            let palette = settings.palette()?;
            Ok((settings, palette))
        });
        Self { bindings, settings }
    }
}
