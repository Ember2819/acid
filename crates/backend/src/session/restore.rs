//! Saved layouts: which directories to write down, and shells for one that is opened.
use super::Session;
use crate::{
    blueprint::Blueprint,
    layout::{Id, Layout},
    remote::{Answer, Ask},
    settings::{Revision, WriteOutcome},
    terminal::{Size, Terminal},
};
use anyhow::{Result, bail};
use std::{
    collections::HashMap,
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// An unpublished set of terminals. Cancelling or failing a restore drops
/// the entire set, shutting down the staged PTYs.
pub struct Restored {
    layout: Layout,
    terms: Vec<(Id, Terminal)>,
    settings: crate::settings::Settings,
    /// Opened by the other side of a session, which already has them.
    elsewhere: usize,
}

type Job<T> = Box<dyn FnOnce() -> Result<T> + Send>;

impl Session {
    /// Sample process directories at the keystroke. Do path lookups,
    /// serialization and the durable file write on a worker.
    pub fn layout_writer(&self, name: String, confirmed: Option<Revision>) -> Job<WriteOutcome> {
        if let Some(far) = self.far() {
            let link = far.link.clone();
            return Box::new(move || match link.ask(Ask::SaveLayout(name, confirmed))? {
                Answer::Saved(outcome) => Ok(outcome),
                _ => bail!("The other side gave an unexpected answer"),
            });
        }
        let layout = self.layout.clone();
        let candidates: HashMap<_, _> = self
            .terms
            .iter()
            .map(|(&id, term)| (id, term.layout_directories()))
            .collect();
        Box::new(move || {
            Blueprint::capture(&layout, |id| {
                let (foreground, shell) = &candidates[&id];
                // A new shell cannot return to a deleted temporary folder. The
                // parent shell is the next best choice, if it's available.
                if let Some(parent) = shell
                    && parent != foreground
                    && fs::metadata(foreground.join(".")).is_err()
                {
                    return parent.clone();
                }
                foreground.clone()
            })?
            .save(&name, confirmed)
        })
    }

    /// Reserve the pane IDs on the foreground thread. This is the only
    /// mutation before we know that all the new shells could be started.
    /// `sizes` belong to the panes of the first tab, in their order. The
    /// others stay small until someone looks at them.
    pub fn stage_layout(
        &mut self,
        saved: Blueprint,
        sizes: Vec<Size>,
        stop: Arc<AtomicBool>,
    ) -> Job<Restored> {
        if let Some(far) = self.far() {
            let (link, settings) = (far.link.clone(), self.settings.clone());
            return Box::new(move || {
                let saved = serde_json::to_string(&saved)?;
                match link.ask(Ask::OpenLayout(saved, sizes))? {
                    Answer::Count(elsewhere) => Ok(Restored {
                        layout: Layout::default(),
                        terms: vec![],
                        settings,
                        elsewhere,
                    }),
                    _ => bail!("The other side gave an unexpected answer"),
                }
            });
        }
        let theme = self.theme;
        let settings = self.settings.clone();
        let sender = self.sender.clone();
        let count = saved.count();
        let mut next = self.next_id;
        self.next_id += count as Id;
        Box::new(move || {
            crate::resources::batch(count)?;
            let mut layout = Layout::default();
            let mut directories = Vec::with_capacity(count);
            saved.append(&mut layout, |directory| {
                let id = next;
                next += 1;
                directories.push((id, directory.to_owned()));
                Ok(id)
            })?;
            let mut terms = Vec::with_capacity(count);
            let shown = layout.current().tree.ids();
            let sizes: HashMap<_, _> = shown.into_iter().zip(sizes).collect();
            for (id, directory) in directories {
                anyhow::ensure!(!stop.load(Ordering::Acquire), "Cancelled");
                let size = sizes.get(&id).copied().unwrap_or_default();
                let mut term = Terminal::spawn(id, directory, &[], size, theme, sender.clone())?;
                term.configure(settings.terminal_options());
                terms.push((id, term));
            }
            Ok(Restored {
                layout,
                terms,
                settings,
                elsewhere: 0,
            })
        })
    }

    pub fn append_layout(&mut self, restored: Restored) -> usize {
        if restored.elsewhere > 0 {
            return restored.elsewhere;
        }
        let count = restored.terms.len();
        self.layout.index = self.layout.tabs.len() + restored.layout.index;
        self.layout.tabs.extend(restored.layout.tabs);
        for (id, mut term) in restored.terms {
            if self.settings != restored.settings {
                term.configure(self.settings.terminal_options());
            }
            term.set_theme(self.theme);
            self.terms.insert(id, term);
            // An early notification may have arrived before the pane was
            // registered. Drain its mailbox even if that shell already exited.
            let _ = self.sender.try_send(id);
        }
        count
    }
}
