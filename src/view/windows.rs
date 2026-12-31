//! Native windows share one workspace and move a live PTY between surfaces.
use super::*;

/// Returns after GPUI has drawn the first frame, or the existing window
/// has received the activation request.
pub fn open(
    workspace: Entity<Workspace>,
    startup: Option<Startup>,
    cx: &mut App,
) -> Task<Result<()>> {
    if let Some(handle) = workspace.read(cx).main {
        let result = handle.update(cx, |root, window, cx| {
            if let Ok(view) = root.downcast::<View>() {
                view.update(cx, |this, _| this.keep_open());
            }
            window.activate_window();
        });
        cx.activate(true);
        return Task::ready(result);
    }
    if workspace.update(cx, |desk, _| desk.opening.insert(None)) {
        return open_reserved(workspace, None, startup, cx);
    }
    // A pop-out may already be opening the main window to dock itself.
    cx.spawn(async move |cx| {
        while workspace.read_with(cx, |desk, _| desk.opening.contains(&None)) {
            cx.background_executor()
                .timer(Duration::from_millis(5))
                .await;
        }
        workspace.read_with(cx, |desk, _| desk.main.context("Could not open the window"))?;
        Ok(())
    })
}

/// Opens a window already listed in `Workspace::opening`.
fn open_reserved(
    workspace: Entity<Workspace>,
    pane: Option<Id>,
    startup: Option<Startup>,
    cx: &mut App,
) -> Task<Result<()>> {
    let floating = pane.is_some();
    let window_size = if floating {
        // Wayland has no primary display. The main window's own output also
        // has the right scale, so the frame and its Dock button fit on it.
        let screen = workspace
            .read(cx)
            .main
            .and_then(|main| main.update(cx, |_, w, cx| w.display(cx)).ok()?)
            .or_else(|| cx.primary_display())
            .map(|d| d.bounds().size)
            .unwrap_or(size(px(1280.), px(800.)));
        size(
            (screen.width * 0.72).clamp(px(320.), px(970.)),
            (screen.height * 0.72).clamp(px(200.), px(640.)),
        )
    } else {
        size(px(1180.), px(760.))
    };
    let options = WindowOptions {
        titlebar: None,
        app_id: Some("multi-term".into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            window_size,
            cx,
        ))),
        window_min_size: Some(size(px(320.), px(200.))),
        window_decorations: Some(WindowDecorations::Client),
        kind: if floating {
            WindowKind::Floating
        } else {
            WindowKind::Normal
        },
        ..Default::default()
    };
    let owner = workspace.clone();
    let launch_error = Rc::new(Cell::new(None));
    let failed = launch_error.clone();
    let task = cx.open_window(options, move |window, cx| {
        workspace.update(cx, |desk, cx| {
            desk.opening.remove(&pane);
            if let Some(startup) = startup
                && let Err(error) = desk.start(startup)
            {
                // GPUI needs a root view even for a window that will close
                // immediately. Skip the overview when no tabs were created.
                desk.overview_on_open = false;
                failed.set(Some(error));
                window.remove_window();
                return;
            }
            if desk.opened && desk.main.is_none() && desk.detached.is_empty() {
                desk.attach_ui();
            }
            desk.opened = true;
            if let Some(id) = pane {
                desk.detached.insert(id, window.window_handle());
            } else {
                desk.main = Some(window.window_handle());
            }
            cx.notify();
        });
        cx.new(|cx| View::new(workspace, pane, window, cx))
    });
    cx.activate(true);
    cx.spawn(async move |cx| {
        if let Err(error) = task.await {
            owner.update(cx, |desk, cx| {
                desk.opening.remove(&pane);
                if pane.is_none() {
                    desk.docking = None;
                }
                // Existing sessions stay alive and can try again.
                if desk.opened {
                    desk.alert = Some(format!("Window unavailable · {error}"));
                    if desk.main.is_none() && desk.detached.is_empty() && desk.ephemeral {
                        desk.quit(cx);
                    } else {
                        cx.notify();
                    }
                }
            });
            return Err(error).context("Could not open the window");
        }
        launch_error.take().map_or(Ok(()), Err)
    })
}

pub(super) fn open_later(
    desk: &mut Workspace,
    cx: &mut Context<Workspace>,
    id: Option<Id>,
) -> bool {
    // Reserve it now. This window may close, or the key repeat, before it opens.
    if desk.opening.contains(&id) {
        return true;
    }
    if !crate::resources::window() {
        desk.alert =
            Some("Open file limit reached. Close a terminal before opening a window.".into());
        return false;
    }
    desk.opening.insert(id);
    let desk = cx.entity();
    cx.defer(move |cx| {
        let task = open_reserved(desk, id, None, cx);
        cx.spawn(async move |_| {
            if let Err(error) = task.await {
                let _ = writeln!(std::io::stderr(), "{error:#}");
            }
        })
        .detach();
    });
    true
}

impl View {
    pub(super) fn dock_focus(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            self.workspace.clone().update(cx, |desk, cx| {
                self.from_main = desk.main_blur.take().is_some();
                self.finish_dock(desk, cx);
            });
        } else {
            // A direct focus transfer delivers leave and enter together.
            // Expire that evidence before a later visit, even on the same
            // output. Another application might then be next in line.
            if self.single.is_none() {
                self.workspace.update(cx, |desk, cx| {
                    desk.main_blur = Some(cx.spawn(async |weak, cx| {
                        let _ = weak.update(cx, |desk, _| desk.main_blur = None);
                    }));
                });
            }
            self.dock_close = None;
        }
    }

    /// Request focus while the pop-out still owns the press that allows
    /// activation. Keep it alive if the compositor only signals urgency.
    pub(super) fn request_dock(
        &mut self,
        id: Id,
        window: &mut Window,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        self.dock_close = None;
        if desk.docking == Some(id) {
            desk.docking = None;
            self.flash("Dock cancelled", cx);
            cx.notify();
            return;
        }
        if let Some(main) = desk.main {
            let main = gpui::WindowHandle::<Self>::new(main.window_id());
            let here = window.display(cx).map(|d| d.id());
            let local = main.update(cx, |view, w, cx| {
                if view.menu.is_some() {
                    return None;
                }
                w.activate_window();
                Some(
                    self.from_main
                        && here.is_some()
                        && w.is_visible()
                        && here == w.display(cx).map(|d| d.id()),
                )
            });
            match local {
                Ok(Some(true)) => {
                    // Some compositors only return focus after the child closes.
                    // On a direct trip from main, give activation and queued
                    // keystrokes a chance first. Losing focus cancels the task.
                    self.dock_close = Some(cx.spawn(async move |_, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(96))
                            .await;
                        let _ = main.update(cx, |view, w, cx| {
                            if w.is_visible()
                                && here == w.display(cx).map(|d| d.id())
                                && view.workspace.read(cx).docking == Some(id)
                            {
                                view.workspace
                                    .clone()
                                    .update(cx, |desk, cx| view.finish_dock(desk, cx));
                            }
                        });
                    }));
                }
                Ok(Some(false)) => {}
                Ok(None) => {
                    self.flash("Close the dialog in the main window first", cx);
                    return;
                }
                Err(_) => {
                    self.flash("Could not reach the main window", cx);
                    return;
                }
            }
        } else if !open_later(desk, cx, None) {
            return;
        }
        desk.docking = Some(id);
        cx.notify();
    }

    pub(super) fn finish_dock(&mut self, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        if self.single.is_none()
            && self.menu.is_none()
            && let Some(id) = desk.docking.take()
            && desk.detached.contains_key(&id)
        {
            Self::bring_here(id, desk, cx);
            self.change_tab(id, desk);
        }
    }

    // The user chose to work here. Move ownership now so even a key in
    // this batch reaches the shell. A Wayland compositor can decline to
    // activate another surface, and the PTY is independent of both windows.
    pub(super) fn bring_here(id: Id, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        desk.docking.take_if(|pending| *pending == id);
        if let Some(window) = desk.detached.remove(&id) {
            if let Some(term) = desk.terms.get_mut(&id) {
                term.focus(false);
            }
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, w, _| w.remove_window());
            });
            cx.notify();
        }
    }
}
