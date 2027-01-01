//! Native windows share one workspace and move a live PTY between surfaces.
use super::*;

pub(super) struct Launch {
    request: Startup,
    result: async_channel::Sender<Result<()>>,
    fallback: Task<()>,
}

const PLACEMENT_FRAMES: u8 = 3;

/// Returns after GPUI has drawn the first frame and started the terminals, or the existing window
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
        titlebar: cfg!(target_os = "macos").then(gpui::TitlebarOptions::default),
        app_id: Some("acid".into()),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            window_size,
            cx,
        ))),
        window_min_size: Some(size(px(320.), px(200.))),
        window_decorations: Some(WindowDecorations::Client),
        // Only the cut-out corners of a Wayland pop-out are transparent.
        // Keep the terminal itself opaque, including on uncomposited X11.
        window_background: if floating && cx.compositor_name() == "Wayland" {
            gpui::WindowBackgroundAppearance::Transparent
        } else {
            gpui::WindowBackgroundAppearance::Opaque
        },
        kind: if floating {
            WindowKind::Floating
        } else {
            WindowKind::Normal
        },
        ..Default::default()
    };
    let (result, ready) = async_channel::bounded(1);
    let first_launch = startup.is_some();
    let owner = workspace.clone();
    let task = cx.open_window(options, move |window, cx| {
        workspace.update(cx, |desk, cx| {
            desk.opening.remove(&pane);
            if desk.opened && desk.main.is_none() && desk.detached.is_empty() {
                desk.indicator = None;
                desk.attach_ui();
            }
            if let Some(id) = pane {
                desk.detached.insert(id, window.window_handle());
            } else {
                desk.main = Some(window.window_handle());
            }
            cx.notify();
        });
        let launch = startup.map(|request| Launch {
            request,
            result,
            fallback: fallback(window, cx, 1200),
        });
        let view = cx.new(|cx| View::new(workspace, pane, launch, window, cx));
        settle(view.downgrade(), window, PLACEMENT_FRAMES);
        view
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
        if first_launch {
            ready
                .recv()
                .await
                .context("Window closed before the terminal could start")??;
        }
        Ok(())
    })
}

/// Even a command launched on an invisible workspace should run. Allow
/// for the first graphics setup, then time from the first display callback.
/// Starting the terminal normally drops this task before it can fire.
fn fallback(window: &Window, cx: &App, ms: u64) -> Task<()> {
    let handle = gpui::WindowHandle::<View>::new(window.window_handle().window_id());
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(ms))
            .await;
        let _ = handle.update(cx, |view, window, cx| view.start(window, cx));
    })
}

/// GPUI draws once at the requested size. The compositor can then choose a
/// different tile and scale after the first buffer. Sway acknowledges that
/// buffer just before sending the new size, so the third frame sees both.
///
/// Avoid telling existing jobs about transient sizes. Editors can permanently
/// change their split ratios even when the final size is unchanged. Count
/// display callbacks, since typing can cause extra draws between them.
fn settle(view: gpui::WeakEntity<View>, window: &Window, frames: u8) {
    window.on_next_frame(move |window, cx| {
        let open = view.update(cx, |this, cx| {
            if frames == PLACEMENT_FRAMES
                && let Some(launch) = this.starting.as_mut()
            {
                launch.fallback = fallback(window, cx, 180);
            }
            if frames == 1 {
                this.settled = true;
                this.start(window, cx);
            }
            cx.notify();
        });
        if frames > 1 && open.is_ok() {
            settle(view, window, frames - 1);
        }
    });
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
    /// Use the latest placement exactly once, whether picked up by a frame,
    /// early input, or the fallback for an invisible window.
    pub(super) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(launch) = self.starting.take() else {
            return;
        };
        let result = self.workspace.update(cx, |desk, cx| {
            desk.start(launch.request, draw::viewport(desk, window))?;
            desk.opened = true;
            if std::mem::take(&mut desk.overview_on_open) {
                self.mode = Mode::Grid(desk.layout.focused());
            }
            cx.notify();
            Ok(())
        });
        if result.is_err() {
            window.remove_window();
        }
        let _ = launch.result.try_send(result);
    }

    pub(super) fn dock_focus(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            self.workspace.clone().update(cx, |desk, cx| {
                if desk.far().is_none() && !desk.ephemeral {
                    crate::projects::activated(&desk.name);
                }
                #[cfg(target_os = "linux")]
                {
                    self.from_main = desk.main.is_some_and(|main| {
                        gpui_platform_linux::keyboard_focus_from() == Some(main.window_id())
                    });
                }
                self.finish_dock(desk, cx);
            });
        } else {
            self.from_main = false;
            self.dock_close = None;
        }
    }

    /// A grid filter can be suspended by change_tab. Never let the same
    /// Return that invoked Dock accept a dialog over the main terminal.
    pub(super) fn can_receive_dock(&self) -> bool {
        self.single.is_none() && (self.menu.is_none() || self.filtering())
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
                if !view.can_receive_dock() {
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
        if self.can_receive_dock()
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
