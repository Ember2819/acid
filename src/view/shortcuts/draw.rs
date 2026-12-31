use super::parts::{BUTTON, INSET, NOTE, Tone};
use super::*;
use crate::theme::mix;
use gpui::FontWeight as W;

impl View {
    pub(in crate::view) fn draw_recorder(&mut self, p: &mut Paint, r: Rect) {
        let Some(record) = &self.recorder else { return };
        let t = p.theme;
        let line = |y: f32, h: f32| Rect::new(r.x + INSET, r.y + y, r.w - 2. * INSET, h);
        let change = record.change.as_ref();
        let ready = change.is_some();
        let label = if record.conflict { "Reassign" } else { "Save" };
        let head = line(12., 20.);
        let used = p.title(head, &record.title, t.text()) + 16.;
        let current = if record.before.is_empty() {
            "Unassigned".to_string()
        } else {
            labels(&record.before)
        };
        let rest = Rect::new(head.x + used, head.y, head.w - used, head.h);
        p.note_end(rest, &current, t.dim(false));

        let field = line(42., (r.h - 132.).max(32.));
        p.field(field);
        let size = if ready && p.measure(&record.display, 18., W::MEDIUM) < field.w - 24. {
            18.
        } else {
            13.
        };
        let (weight, color) = if ready {
            (W::MEDIUM, t.text())
        } else {
            (W::NORMAL, t.dim(true))
        };
        p.centered(field.inset(7.), &record.display, size, weight, color);

        let detail = self.save_error.as_deref().unwrap_or(&record.detail);
        let color = if self.save_error.is_some() {
            mix(t.text(), t.ansi[1], 0.56)
        } else if record.conflict {
            mix(t.text(), t.ansi[3], 0.67)
        } else {
            t.dim(false)
        };
        let note = line(field.bottom() - r.y + 5., 32.);
        if let Some((first, second)) = p.wrap_once(detail, note.w, NOTE, W::NORMAL) {
            p.note(Rect { h: 16., ..note }, first, color);
            p.note(Rect::new(note.x, note.cy(), note.w, 16.), second, color);
        } else {
            p.note(Rect { h: 22., ..note }, detail, color);
        }

        let mut buttons = line(r.h - 12. - BUTTON, BUTTON);
        if self.saving_slowly() {
            p.note_end(buttons, "Saving…", t.dim(false));
            return;
        }
        let can_clear = !record.before.is_empty();
        let chosen = match change {
            Some(Change::Restore(_)) => Some(Target::ResetShortcut),
            Some(Change::Clear) => Some(Target::ClearShortcut),
            _ => None,
        };
        let left = buttons.x;
        // Keep its place until there is something to save.
        let (alpha, hits) = (p.alpha, self.hits.len());
        p.alpha *= if ready { 1. } else { 0.4 };
        buttons.w = self.button(p, buttons, label, Target::Confirm, Tone::Main) - left;
        p.alpha = alpha;
        if !ready {
            self.hits.truncate(hits);
        }
        buttons.w = self.button(p, buttons, "Cancel", Target::Cancel, Tone::Plain) - left;
        let mut x = r.x + INSET - 12.;
        for (text, action, enabled) in [
            ("Clear", Target::ClearShortcut, can_clear),
            ("Default", Target::ResetShortcut, true),
        ] {
            let width = p.measure(text, 13., W::MEDIUM).ceil() + 25.;
            let slot = Rect::new(x, buttons.y, width, buttons.h);
            if !enabled || slot.right() > left + buttons.w {
                continue;
            }
            if chosen == Some(action) {
                p.selected(slot);
            }
            self.button(p, slot, text, action, Tone::Plain);
            x = slot.right() + 4.;
        }
    }
}
