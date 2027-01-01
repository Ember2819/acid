//! Window lifetime is shorter than shell lifetime. Serialize Wayland/X11
//! connect and disconnect operations so a fast reattach never gets lost.
use std::{
    cell::{Cell, RefCell},
    io::Write,
    process::ExitCode,
    rc::Rc,
    time::Duration,
};

use anyhow::{Context as _, Result};
use async_channel::{Receiver, Sender};
use backend::remote::link::Connected;
use gpui::{App, AsyncApp, Entity, QuitMode};
#[cfg(target_os = "linux")]
use gpui::{GraphicalEnvironment, WindowingRequest};
#[cfg(target_os = "linux")]
use gpui_platform_linux::Desktop;

use crate::{
    Workspace,
    control::{self, Server},
    launch::{self, Instance, Options, Request},
    view,
};

/// `far` is the other side of a session that runs in another process.
pub fn run(
    options: Options,
    instance: Instance,
    far: Option<Connected>,
    welcome: bool,
) -> Result<ExitCode> {
    let error = Rc::new(Cell::new(None));
    let failed = error.clone();
    let exit = Rc::new(Cell::new(ExitCode::SUCCESS));
    let command_result = exit.clone();
    let server = Rc::new(RefCell::new(None));
    let socket = server.clone();
    #[cfg(target_os = "linux")]
    let (app, desktop) = gpui_platform_linux::application_with_desktop();
    #[cfg(target_os = "macos")]
    let app =
        gpui::Application::with_platform(Rc::new(gpui_platform_macos::MacPlatform::new(false)));
    #[cfg(target_os = "macos")]
    let current = Rc::new(RefCell::new(None::<gpui::WeakEntity<Workspace>>));
    #[cfg(target_os = "macos")]
    {
        let current = current.clone();
        app.on_reopen(move |cx| {
            if let Some(desk) = current.borrow().as_ref().and_then(|w| w.upgrade()) {
                let open = view::open(desk, None, cx);
                cx.spawn(async move |_| {
                    if let Err(error) = open.await {
                        eprintln!("Could not reopen Acid: {error:#}");
                    }
                })
                .detach();
            }
        });
    }
    let start = move |result: Result<()>, cx: &mut App| {
        #[cfg(target_os = "linux")]
        cx.set_global(desktop);
        cx.spawn(async move |cx| {
            let startup = async {
                result.context("Could not connect to the display")?;
                let (name, ephemeral) = (options.name.clone(), options.ephemeral);
                let control = far
                    .is_none()
                    .then(|| {
                        Server::bind(&name, ephemeral)
                            .map_err(unreachable_session)
                            .ok()
                    })
                    .flatten();
                let (workspace, initial) =
                    cx.update(|cx| Workspace::prepare(options, far, command_result, cx))?;
                #[cfg(target_os = "macos")]
                current.replace(Some(workspace.downgrade()));
                cx.update(|cx| {
                    workspace.update(cx, |desk, _| desk.welcome = welcome);
                    view::open(workspace.clone(), Some(initial), cx)
                })
                .await?;
                // Leave any concurrent launches queued on the kernel socket until
                // the first window opens. A failed start releases the name.
                if let Instance::Owner(listener) = instance {
                    let requests =
                        launch::listen(listener).context("Could not start the session listener")?;
                    cx.update(|cx| listen(workspace.clone(), requests, cx));
                }
                // Nobody is told of this session until its window has opened.
                let control = control.and_then(|mut server| {
                    server.listen().map_err(unreachable_session).ok()?;
                    Some(server)
                });
                if let Some(server) = control {
                    let requests = server.requests.clone();
                    let replies = server.replies.clone();
                    // The socket file goes away with the event loop.
                    *socket.borrow_mut() = Some(server);
                    cx.update(|cx| control::listen(workspace, requests, replies, cx));
                }
                Ok(())
            }
            .await;
            if let Err(error) = startup {
                failed.set(Some(error));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    };

    let app = app.with_quit_mode(QuitMode::Explicit);
    #[cfg(target_os = "macos")]
    app.run(move |cx| {
        cx.activate(true);
        start(Ok(()), cx);
    });
    #[cfg(target_os = "linux")]
    if std::env::var_os("WAYLAND_SOCKET").is_some() {
        // An inherited Wayland file descriptor can only be consumed at startup.
        app.run(move |cx| start(Ok(()), cx));
    } else {
        let mut display = GraphicalEnvironment::detect();
        display.activation_token = launch::startup_token();
        // The fallible API reports stale sockets without panicking and without
        // launching commands in an invisible window.
        app.with_windowing(WindowingRequest::Headless)
            .run(move |cx| {
                let connect = cx.request_windowing(WindowingRequest::Windowed(display));
                cx.spawn(async move |cx| {
                    let result = connect.await;
                    cx.update(|cx| start(result, cx));
                })
                .detach();
            });
    }
    drop(server.take());
    error.take().map_or(Ok(exit.get()), Err)
}

fn unreachable_session(error: anyhow::Error) {
    let _ = writeln!(
        std::io::stderr(),
        "The command line cannot reach this session: {error:#}"
    );
}

pub struct Session {
    requests: Receiver<Request>,
    idle: Sender<()>,
    show: Sender<Sender<bool>>,
}

impl Session {
    pub fn end(&self) {
        self.requests.close();
    }

    /// Opens the main window, reconnecting to the display first if need be.
    /// Reports whether it did.
    pub fn show(&self) -> Receiver<bool> {
        let (reply, shown) = async_channel::bounded(1);
        let _ = self.show.try_send(reply);
        shown
    }

    pub fn last_window_closed(&self, cx: &App) {
        let idle = self.idle.clone();
        cx.spawn(async move |cx| {
            // Preserve the existing connection for a quick hide/show. By
            // the time this expires GPUI has released the last surface.
            cx.background_executor()
                .timer(Duration::from_millis(1100))
                .await;
            let _ = idle.try_send(());
        })
        .detach();
    }
}

enum Event {
    Launch(Request),
    Show(Sender<bool>),
    Idle,
    End,
}

fn listen(workspace: Entity<Workspace>, requests: Receiver<Request>, cx: &mut App) {
    let (idle, release) = async_channel::bounded(1);
    let (show, shows) = async_channel::unbounded();
    workspace.update(cx, |desk, _| {
        desk.session = Some(Session {
            requests: requests.clone(),
            idle,
            show,
        });
    });
    cx.spawn(async move |cx| {
        loop {
            let event = smol::future::or(
                smol::future::or(
                    async { requests.recv().await.map_or(Event::End, Event::Launch) },
                    async { shows.recv().await.map_or(Event::End, Event::Show) },
                ),
                async { release.recv().await.map_or(Event::End, |()| Event::Idle) },
            )
            .await;
            match event {
                Event::End => break,
                Event::Launch(mut request) => {
                    let token = request.token.take();
                    let shown = reopen(&workspace, token, cx).await;
                    request.finish(shown);
                }
                Event::Show(reply) => {
                    let _ = reply.try_send(reopen(&workspace, None, cx).await);
                }
                Event::Idle => {
                    // AppKit retains the Dock item so reopening can restore the window.
                    #[cfg(target_os = "linux")]
                    let disconnect = cx.update(|cx| {
                        let desk = workspace.read(cx);
                        (desk.main.is_none()
                            && desk.detached.is_empty()
                            && desk.opening.is_empty()
                            && cx.graphical_environment().is_some())
                        .then(|| cx.request_windowing(WindowingRequest::Headless))
                    });
                    #[cfg(target_os = "linux")]
                    if let Some(job) = disconnect {
                        // A failed transition keeps the existing connection.
                        let _ = job.await;
                    }
                }
            }
        }
    })
    .detach();
}

/// Opens the main window of a running session. Returns whether it did.
async fn reopen(workspace: &Entity<Workspace>, token: Option<String>, cx: &mut AsyncApp) -> bool {
    #[cfg(target_os = "macos")]
    let _ = token;
    #[cfg(target_os = "linux")]
    let token = {
        let mut token = token;
        // The windows of a display that just disappeared may still be closing.
        while cx.update(|cx| cx.graphical_environment().is_none() && !cx.windows().is_empty()) {
            cx.background_executor()
                .timer(Duration::from_millis(5))
                .await;
        }
        let connect = cx.update(|cx| {
            cx.graphical_environment().is_none().then(|| {
                // GPUI uses the token for the new connection's first window.
                let mut display = GraphicalEnvironment::detect();
                display.activation_token = token.take();
                cx.request_windowing(WindowingRequest::Windowed(display))
            })
        });
        if let Some(job) = connect
            && let Err(error) = job.await
        {
            let _ = writeln!(
                std::io::stderr(),
                "Could not reconnect to the display: {error:#}"
            );
            return false;
        }
        token
    };
    let shown = cx
        .update(|cx| view::open(workspace.clone(), None, cx))
        .await;
    #[cfg(target_os = "linux")]
    if shown.is_ok()
        && let Some(token) = token
    {
        cx.update(|cx| {
            if let Some(window) = workspace.read(cx).main {
                cx.global::<Desktop>().activate(window, token);
            }
        });
    }
    if let Err(error) = &shown {
        let _ = writeln!(std::io::stderr(), "{error:#}");
    }
    shown.is_ok()
}
