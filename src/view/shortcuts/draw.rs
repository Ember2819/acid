use super::*;
use crate::theme::mix;
use gpui::FontWeight as W;

impl View {
    pub(in crate::view) fn draw_shortcut_hint(
        &mut self,
        items: &[Command],
        p: &mut Paint,
        strip: Rect,
    ) {
        let t = p.theme;
        p.round(
            Rect::new(strip.x + 7., strip.y, strip.w - 14., 1.),
            0.,
            t.ink(0.11),
        );
        let editing = self.menu == Some(Menu::Shortcuts);
        if editing {
            p.text(
                Rect::new(strip.x + 16., strip.y, strip.w - 156., strip.h),
                "Keyboard shortcuts",
                12.,
                W::MEDIUM,
                t.ink(0.74),
            );
        }
        let Some(item) = items.get(self.choice) else {
            return;
        };
        let editable = target(item.action).is_some();
        let (action, label, shortcut) = if editing {
            (Target::EditShortcut(self.choice), "Edit", "Enter")
        } else if editable {
            let label = if item.shortcut.is_empty() {
                "Set shortcut"
            } else {
                "Edit shortcut"
            };
            (Target::EditShortcut(self.choice), label, "Ctrl K")
        } else {
            (Target::MenuItem(self.choice), "Open", "Enter")
        };
        let color = if self.hover == Some(action) {
            t.accent
        } else {
            t.ink(0.71)
        };
        let key = Rect::new(strip.right() - 59., strip.cy() - 10., 43., 20.);
        p.round(key, radius::KEY, mix(t.panel(), t.foreground, 0.075));
        p.centered(key, shortcut, 11., W::MEDIUM, color);
        let w = p.measure(label, 12., W::NORMAL).ceil() + 1.;
        p.text(
            Rect::new(key.x - w - 8., strip.y, w, strip.h),
            label,
            12.,
            W::NORMAL,
            color,
        );
        self.hit(
            action,
            Rect::new(key.x - w - 14., strip.y, w + 68., strip.h),
        );
    }

    pub(in crate::view) fn draw_recorder(&mut self, p: &mut Paint, r: Rect) {
        let Some(record) = &self.recorder else { return };
        let t = p.theme;
        let tight = r.w < 355.;
        let margin = if tight { 12. } else { 18. };
        let x = r.x + margin;
        let width = r.w - 2. * margin;
        let change = record.change.as_ref();
        let ready = change.is_some();
        let label = if record.conflict { "Reassign" } else { "Save" };
        let title = Rect::new(x, r.y + 10., width, 25.);
        p.text(title, &record.title, 15.5, W::SEMIBOLD, t.text());
        let current = if record.before.is_empty() {
            "Unassigned".to_string()
        } else {
            format!("Current    {}", labels(&record.before))
        };
        p.text(
            Rect::new(x, r.y + 33., width, 19.),
            &current,
            12.,
            W::NORMAL,
            t.ink(0.72),
        );

        let field = Rect::new(x, r.y + 61., width, (r.h - 148.).max(32.));
        p.panel(
            field,
            radius::CONTROL,
            t.background,
            Some(if ready {
                mix(t.panel(), t.accent, 0.68)
            } else {
                t.ink(0.22)
            }),
        );
        let font = if ready { W::SEMIBOLD } else { W::MEDIUM };
        let size = if ready && p.measure(&record.display, 18., font) < width - 24. {
            18.
        } else {
            14.
        };
        p.centered(
            field.inset(7.),
            &record.display,
            size,
            font,
            if ready { t.text() } else { t.ink(0.69) },
        );

        let detail = self.save_error.as_deref().unwrap_or(&record.detail);
        let color = if self.save_error.is_some() {
            mix(t.text(), t.ansi[1], 0.56)
        } else if record.conflict {
            mix(t.text(), t.ansi[3], 0.67)
        } else {
            t.ink(0.76)
        };
        let note = Rect::new(x, field.bottom() + 4., width, 32.);
        if let Some((first, second)) = p.wrap_once(detail, width, 12., W::NORMAL) {
            p.text(
                Rect::new(x, note.y, width, 16.),
                first,
                12.,
                W::NORMAL,
                color,
            );
            p.text(
                Rect::new(x, note.cy(), width, 16.),
                second,
                12.,
                W::NORMAL,
                color,
            );
        } else {
            p.text(note, detail, 12., W::NORMAL, color);
        }

        let save_width = if tight { 77. } else { 92. };
        let save = Rect::new(
            r.right() - margin - save_width,
            r.bottom() - 44.,
            save_width,
            31.,
        );
        if self.saving_slowly() {
            p.centered(save, "Saving…", 13., W::MEDIUM, t.ink(0.72));
            return;
        }
        let small = if tight { 0. } else { 8. };
        let clear = Rect::new(x - 4., save.y, 49. + small, save.h);
        let default = Rect::new(clear.right() + 1., save.y, 60. + small, save.h);
        let cancel = Rect::new(save.x - 67. - small, save.y, 63. + small, save.h);
        let can_clear = !record.before.is_empty();
        let chosen = match change {
            Some(Change::Restore(_)) => Some(Target::ResetShortcut),
            Some(Change::Clear) => Some(Target::ClearShortcut),
            _ => None,
        };
        for (button, text, action, enabled) in [
            (clear, "Clear", Target::ClearShortcut, can_clear),
            (default, "Default", Target::ResetShortcut, true),
            (cancel, "Cancel", Target::Cancel, true),
        ] {
            if enabled && (self.hover == Some(action) || chosen == Some(action)) {
                p.round(button, radius::CONTROL, t.raised());
            }
            p.centered(
                button,
                text,
                12.5,
                W::MEDIUM,
                if enabled { t.text() } else { t.ink(0.42) },
            );
            if enabled {
                self.hit(action, button);
            }
        }
        let (bg, fg) = if ready {
            let bg = if self.hover == Some(Target::Confirm) {
                mix(t.accent, t.text(), 0.11)
            } else {
                t.accent
            };
            self.hit(Target::Confirm, save);
            (bg, t.on_accent())
        } else {
            (t.raised(), t.ink(0.55))
        };
        p.round(save, radius::CONTROL, bg);
        p.centered(save, label, 12.5, W::SEMIBOLD, fg);
    }
}
