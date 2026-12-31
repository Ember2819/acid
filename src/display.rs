//! Window lifetime is shorter than shell lifetime. Serialize Wayland/X11
//! connect and disconnect operations so a fast reattach never gets lost.
use std::{cell::Cell, io::Write, process::ExitCode, rc::Rc, time::Duration};

use anyhow::{Context as _, Result};
use async_channel::{Receiver, Sender};
use gpui::{App, Entity, GraphicalEnvironment, QuitMode, WindowingRequest};

use crate::{
    Workspace,
    launch::{self, Instance, Options},
    view,
};

pub fn run(options: Options, instance: Instance) -> Result<ExitCode> {
    let mut display = GraphicalEnvironment::detect();
    // GPUI takes the activation token from the process when it starts.
    display.activation_token = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    let inherited = std::env::var_os("WAYLAND_SOCKET").is_some();
    let error = Rc::new(Cell::new(None));
    let failed = error.clone();
    let exit = Rc::new(Cell::new(ExitCode::SUCCESS));
    let command_result = exit.clone();
    let (app, selections) = gpui_platform_linux::application_with_selections();
    let start = move |result: Result<()>, cx: &mut App| {
        cx.set_global(selections);
        let startup = result
            .context("Could not connect to the display")
            .and_then(|()| {
                let workspace = Workspace::new(options, command_result, cx)?;
                if let Instance::Owner(listener) = instance {
                    let requests =
                        launch::listen(listener).context("Could not start the session listener")?;
                    listen(workspace.clone(), requests, cx);
                }
                view::open(workspace, None, cx);
                Ok(())
            });
        if let Err(e) = startup {
            failed.set(Some(e));
            cx.quit();
        }
    };

    let app = app.with_quit_mode(QuitMode::Explicit);
    if inherited {
        // An inherited Wayland file descriptor can only be consumed at startup.
        app.run(move |cx| start(Ok(()), cx));
    } else {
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
    error.take().map_or(Ok(exit.get()), Err)
}

pub struct Session {
    requests: Receiver<()>,
    idle: Sender<()>,
}

impl Session {
    pub fn end(&self) {
        self.requests.close();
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
    Show,
    Idle,
    End,
}

fn listen(workspace: Entity<Workspace>, requests: Receiver<()>, cx: &mut App) {
    let (idle, release) = async_channel::bounded(1);
    workspace.update(cx, |desk, _| {
        desk.session = Some(Session {
            requests: requests.clone(),
            idle,
        });
    });
    cx.spawn(async move |cx| {
        loop {
            let event = smol::future::or(
                async { requests.recv().await.map_or(Event::End, |()| Event::Show) },
                async { release.recv().await.map_or(Event::End, |()| Event::Idle) },
            )
            .await;
            match event {
                Event::End => break,
                Event::Show => {
                    // The windows of a display that just disappeared may still be closing.
                    while cx.update(|cx| {
                        cx.graphical_environment().is_none() && !cx.windows().is_empty()
                    }) {
                        cx.background_executor()
                            .timer(Duration::from_millis(5))
                            .await;
                    }
                    let connect = cx.update(|cx| {
                        cx.graphical_environment().is_none().then(|| {
                            cx.request_windowing(WindowingRequest::Windowed(
                                GraphicalEnvironment::detect(),
                            ))
                        })
                    });
                    if let Some(job) = connect
                        && let Err(error) = job.await
                    {
                        let _ = writeln!(
                            std::io::stderr(),
                            "Could not reconnect to the display: {error:#}"
                        );
                        continue;
                    }
                    cx.update(|cx| view::open(workspace.clone(), None, cx));
                }
                Event::Idle => {
                    let disconnect = cx.update(|cx| {
                        let desk = workspace.read(cx);
                        (desk.main.is_none()
                            && desk.detached.is_empty()
                            && desk.opening.is_empty()
                            && cx.graphical_environment().is_some())
                        .then(|| cx.request_windowing(WindowingRequest::Headless))
                    });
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
