//! Paste file-manager selections into the pane under the pointer. The drag
//! itself never moves focus. Paths arrive as one paste, without an Enter.
use super::*;
use crate::paste::Selection;
use gpui::{DragMoveEvent, ExternalPaths, FontWeight as W};

pub(super) struct Incoming {
    target: Option<Id>,
}

impl View {
    fn file_target(&self, x: f32, y: f32, desk: &Workspace) -> Option<Id> {
        if self.input_paused(desk) || self.menu.is_some() && !self.filtering() {
            return None;
        }
        let id = match self.at(x, y)? {
            Target::Pane(i) | Target::Header(i) | Target::Thumbnail(i) => i,
            _ => return None,
        };
        let t = desk.terms.get(&id)?;
        if self.single.is_none() && desk.detached.contains_key(&id) {
            return None;
        }
        (t.accepts_paste() && t.paste_error.is_none()).then_some(id)
    }

    pub(super) fn drag_files(
        &mut self,
        e: &DragMoveEvent<ExternalPaths>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = e.event.position;
        let target = self.file_target(pos.x.into(), pos.y.into(), self.workspace.read(cx));
        let incoming = self.incoming.get_or_insert(Incoming { target: None });
        if incoming.target != target {
            incoming.target = target;
            cx.notify();
        }
    }

    /// A Wayland drag can arrive after typing, without a pointer enter.
    /// GPUI suppresses hover-based drops in keyboard modality. Capture the
    /// release and hit-test the compositor's actual drop position ourselves.
    pub(super) fn watch_files(view: Entity<Self>, window: &mut Window) {
        let leave = view.clone();
        window.on_mouse_event(move |event: &gpui::FileDropEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture
                && matches!(
                    event,
                    gpui::FileDropEvent::Exited | gpui::FileDropEvent::Ended
                )
            {
                leave.update(cx, |this, cx| {
                    if this.incoming.take().is_some() {
                        cx.notify();
                    }
                });
            }
        });
        window.on_mouse_event(move |release: &gpui::MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture
                && release.button == MouseButton::Left
                && cx.has_active_drag()
            {
                view.update(cx, |this, cx| {
                    if let Some(incoming) = this.incoming.take() {
                        cx.stop_active_drag(window);
                        cx.stop_propagation();
                        let pos = release.position;
                        this.drop_files(incoming, pos.x.into(), pos.y.into(), window, cx);
                        cx.notify();
                    }
                });
            }
        });
    }

    fn drop_files(
        &mut self,
        incoming: Incoming,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.clone().update(cx, |desk, cx| {
            let Some(id) = self.file_target(x, y, desk) else {
                return;
            };
            if incoming.target != Some(id) {
                return;
            }
            match self.mode {
                Mode::Grid(_) => self.lift(id, desk, cx),
                Mode::Tabs if self.single.is_none() => desk.focus(id),
                _ => {}
            }
            desk.paste(id, Selection::Files, cx);
            window.activate_window();
        });
    }

    /// Identify the exact recipient without covering the prompt or adding
    /// permanent controls to the chrome.
    pub(super) fn draw_file_hint(&self, p: &mut Paint) {
        let Some(Incoming { target: Some(id) }) = self.incoming.as_ref() else {
            return;
        };
        let id = *id;
        let Some(target) =
            self.hits.iter().rev().find(
                |hit| matches!(hit.target, Target::Pane(i) | Target::Thumbnail(i) if i == id),
            )
        else {
            return;
        };
        let r = target.bounds.inset(2.);
        let t = p.theme;
        let outer = match self.mode {
            _ if self.single.is_some() => p.window_radius,
            Mode::Lift(..) => radius::FLOAT,
            Mode::Grid(_) => radius::TILE,
            Mode::Tabs => radius::PANE,
        };
        p.highlight(r, (outer - 2.).max(0.), t.accent, 0.065);
        if r.h >= 54. && r.w >= 115. {
            let label = "Insert file paths";
            let w = (p.measure(label, 12., W::MEDIUM) + 26.)
                .ceil()
                .min(r.w - 16.);
            let mark = Rect::new(r.cx() - w / 2., r.bottom() - 40., w, 28.).rounded();
            p.popup(mark, radius::CONTROL, 7., 0.12);
            p.centered(mark.inset(4.), label, 12., W::MEDIUM, t.text());
        }
    }
}
