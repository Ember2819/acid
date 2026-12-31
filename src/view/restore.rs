//! Stage shells on a worker while the picker stays open. No pending key or
//! click can reach the wrong terminal between choosing a layout and opening it.
use super::*;
use crate::blueprint::Blueprint;
use gpui::{FontWeight, Task};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Pending {
    stop: Arc<AtomicBool>,
    _open: Task<()>,
    _show: Task<()>,
    pub(super) slow: bool,
}

impl Drop for Pending {
    fn drop(&mut self) {
        // A blocking operation can outlive its awaiting task. Stop before
        // starting another shell even if a filesystem call took a while.
        self.stop.store(true, Ordering::Release);
    }
}

impl View {
    pub(super) fn open_layout(&mut self, name: String, cx: &mut Context<Workspace>) {
        self.menu = Some(Menu::Layouts);
        self.repeats.mute();
        let window = self.handle;
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let open = cx.spawn(async move |_, cx| {
            let result = match smol::unblock(move || Blueprint::load(&name)).await {
                Ok(saved) => {
                    let Ok(start) = window.update(cx, |view, w, cx| {
                        view.workspace.update(cx, |desk, _| {
                            desk.stage_layout(saved, draw::viewport(desk, w), cancelled.clone())
                        })
                    }) else {
                        return;
                    };
                    smol::unblock(start).await
                }
                Err(error) => Err(error),
            };
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            let _ = window.update(cx, |this, _, cx| {
                this.workspace.clone().update(cx, |desk, cx| {
                    this.hide_menu(desk);
                    match result {
                        Ok(staged) => {
                            let count = desk.append_layout(staged);
                            this.zoomed = false;
                            this.change_tab(desk.layout.focused(), desk);
                            let noun = if count == 1 { "terminal" } else { "terminals" };
                            this.flash(format!("Opened {count} {noun}"), cx);
                        }
                        Err(error) => desk.alert = Some(error.to_string()),
                    }
                    cx.notify();
                });
            });
        });
        let show = cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = window.update(cx, |view, _, cx| {
                if let Some(operation) = &mut view.restoring {
                    operation.slow = true;
                    cx.notify();
                }
            });
        });
        self.restoring = Some(Pending {
            stop,
            _open: open,
            _show: show,
            slow: false,
        });
    }

    pub(super) fn draw_opening(&mut self, p: &mut Paint, field: Rect) {
        let t = p.theme;
        let cancel = Rect::new(field.right() - 80., field.y + 3., 78., field.h - 6.);
        let hot = self.hover == Some(Target::Cancel);
        p.text(
            Rect::new(field.x + 10., field.y, field.w - 96., field.h),
            "Opening layout…",
            14.,
            FontWeight::MEDIUM,
            t.text(),
        );
        p.round(
            cancel,
            radius::CONTROL,
            t.ink(if hot { 0.16 } else { 0.09 }),
        );
        p.centered(cancel, "Cancel", 13., FontWeight::MEDIUM, t.text());
        self.hit(Target::Cancel, cancel);
    }
}
