//! A file sync can take seconds. Keep the current sheet open and the other
//! windows responsive until Save succeeds. Only show progress for a slow save.
use super::*;
use crate::workspace::Documents;

#[derive(Default)]
pub(super) struct Pending {
    close_after: bool,
    slow: bool,
}

impl View {
    /// An explicit launch supersedes a close requested during a slow save.
    pub(super) fn keep_open(&mut self) {
        if let Some(pending) = &mut self.saving {
            pending.close_after = false;
        }
    }

    pub(super) fn saving_slowly(&self) -> bool {
        self.saving.as_ref().is_some_and(|pending| pending.slow)
    }

    pub(super) fn save_edit(
        &mut self,
        write: impl FnOnce() -> anyhow::Result<()> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Workspace, &mut Context<Workspace>) + 'static,
        cx: &mut Context<Workspace>,
    ) {
        self.write_document(
            // Read the result on the same worker. The disk may still be slow.
            move || write().map(|()| Documents::read()),
            move |this, desk, cx, documents| {
                done(this, desk, cx);
                desk.saved(documents, cx);
                true
            },
            cx,
        );
    }

    /// A first attempt may need confirmation. Only a completed save can
    /// release a deferred window close.
    pub(super) fn write_document<T: Send + 'static>(
        &mut self,
        write: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Workspace, &mut Context<Workspace>, T) -> bool + 'static,
        cx: &mut Context<Workspace>,
    ) {
        if self.saving.is_some() {
            return;
        }
        self.repeats.mute();
        self.save_error = None;
        self.saving = Some(Pending::default());
        let window = self.handle;
        cx.spawn(async move |_, cx| {
            let mut saving = smol::unblock(write);
            let timer = cx.background_executor().timer(Duration::from_millis(180));
            let quick = smol::future::or(async { Some((&mut saving).await) }, async {
                timer.await;
                None
            })
            .await;
            let result = match quick {
                Some(result) => result,
                None => {
                    let _ = window.update(cx, |this, _, cx| {
                        if let Some(pending) = this.saving.as_mut() {
                            pending.slow = true;
                            cx.notify();
                        }
                    });
                    saving.await
                }
            };
            let _ = window.update(cx, |this, w, cx| {
                let Some(pending) = this.saving.take() else {
                    return;
                };
                let complete = this.workspace.clone().update(cx, |desk, cx| {
                    let finished = match result {
                        Ok(value) => done(this, desk, cx, value),
                        Err(error) => {
                            this.save_error = Some(error.to_string());
                            false
                        }
                    };
                    cx.notify();
                    finished
                });
                if pending.close_after && complete && this.can_close(cx) {
                    w.remove_window();
                }
            });
        })
        .detach();
    }

    pub(super) fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.starting.take().is_some() {
            return true;
        }
        if let Some(pending) = self.saving.as_mut() {
            pending.close_after = true;
            return false;
        }
        let workspace = self.workspace.clone();
        let desk = workspace.read(cx);
        let windows = desk.main.is_some() as usize + desk.detached.len();
        if desk.ephemeral
            && windows <= 1
            && desk.opening.is_empty()
            && (desk.terms.len() > 1 || desk.terms.values().any(|t| t.busy()))
        {
            workspace.update(cx, |desk, cx| {
                self.finish_preferences(false, desk, cx);
                self.show_menu(Menu::Quit, desk);
            });
            cx.notify();
            return false;
        }
        true
    }
}
