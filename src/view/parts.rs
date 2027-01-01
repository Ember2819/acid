//! The pieces that every surface shares. A surface has one edge. Inside it,
//! space and type do the work of boxes, and a flat fill shows the selection.
use super::*;
use crate::icons::Icon;
use gpui::FontWeight as W;

/// All text has one of two sizes. The smaller one is for what can be skipped.
pub(super) const TEXT: f32 = 13.;
pub(super) const NOTE: f32 = 12.;

/// A line of a list or menu.
pub(super) const ROW: f32 = 28.;
/// From the edge of a surface to the fill of a row, and to its text.
pub(super) const GUTTER: f32 = 4.;
pub(super) const INSET: f32 = 14.;
/// The field at the top of a list.
pub(super) const FIELD: f32 = 40.;
pub(super) const BUTTON: f32 = 28.;

/// How much ink a line between two parts of a surface has.
pub(super) const EDGE: f32 = 0.1;
/// The same for the fill of a row.
const HOVERED: f32 = 0.055;
const SELECTED: f32 = crate::theme::SELECTED;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Plain,
    /// What Enter does.
    Main,
    /// The same, but something is lost.
    Danger,
}

impl Paint<'_> {
    /// Returns the width of the text, as the next two do.
    pub(super) fn body(&mut self, r: Rect, text: &str, color: u32) -> f32 {
        self.text(r, text, TEXT, W::NORMAL, color)
    }

    /// An even icon cell shares the label’s vertical midpoint at every scale.
    pub(super) fn leading_icon(&mut self, r: Rect, icon: Icon, color: u32) -> Rect {
        self.icon(icon, Rect { w: 16., ..r }, 16., color);
        Rect::new(r.x + 24., r.y, r.w - 24., r.h)
    }

    /// The name of a surface or of what is selected.
    pub(super) fn title(&mut self, r: Rect, text: &str, color: u32) -> f32 {
        self.text(r, text, TEXT, W::MEDIUM, color)
    }

    pub(super) fn note(&mut self, r: Rect, text: &str, color: u32) -> f32 {
        self.text(r, text, NOTE, W::NORMAL, color)
    }

    /// Ends at the right edge. Returns the width that is left before it.
    pub(super) fn note_end(&mut self, r: Rect, text: &str, color: u32) -> f32 {
        let width = (self.measure(text, NOTE, W::NORMAL).ceil() + 1.).min(r.w);
        self.note(Rect::new(r.right() - width, r.y, width, r.h), text, color);
        (r.w - width - 12.).max(0.)
    }

    pub(super) fn selected(&mut self, r: Rect) {
        self.tint(r, radius::ITEM, SELECTED);
    }

    pub(super) fn hovered(&mut self, r: Rect) {
        self.tint(r, radius::ITEM, HOVERED);
    }

    /// A place to type in, unless it is the first line of a surface.
    pub(super) fn field(&mut self, r: Rect) {
        self.tint(r, radius::ITEM, HOVERED);
    }

    pub(super) fn rule(&mut self, x: f32, y: f32, w: f32) {
        self.tint(Rect::new(x, y.round(), w, 1.), 0., EDGE);
    }

    /// Everything that floats above the terminals.
    pub(super) fn surface(&mut self, r: Rect) {
        let blur = (r.h * 0.2).clamp(6., 22.);
        self.shadow(r, radius::SURFACE, blur, 0.34);
        let (face, edge) = (self.theme.panel(), self.theme.ink(0.165));
        self.panel(r, radius::SURFACE, face, Some(edge));
    }

    /// A few words on a surface of their own.
    pub(super) fn bubble(&mut self, r: Rect, text: &str) {
        self.surface(r);
        self.centered(r, text, NOTE, W::NORMAL, self.theme.text());
    }

    pub(super) fn bubble_width(&self, text: &str) -> f32 {
        self.measure(text, NOTE, W::NORMAL).ceil() + 20.
    }
}

/// Around the text of one value.
const VALUE: f32 = 8.;

impl Paint<'_> {
    pub(super) fn values_width(&self, items: &[(&str, Target)]) -> f32 {
        let texts = items
            .iter()
            .map(|(label, _)| self.measure(label, TEXT, W::NORMAL).ceil());
        texts.map(|width| width + 2. * VALUE).sum()
    }
}

impl View {
    /// The values of a setting next to each other. Only the current one has a
    /// fill. They share the space if it is not enough for all.
    pub(super) fn values(
        &mut self,
        p: &mut Paint,
        r: Rect,
        items: &[(&str, Target)],
        current: usize,
        key: Key,
        visible: Rect,
    ) {
        let t = p.theme;
        let scale = (r.w / p.values_width(items)).min(1.);
        let mut x = r.x;
        for (i, item) in items.iter().enumerate() {
            let slot = Rect::new(x, r.y, p.values_width(&[*item]) * scale, r.h);
            x = slot.right();
            if i == current {
                // The row may scroll. Only a new value moves the fill.
                let place = slot.offset(-r.x, -r.y);
                let place = self.motion.rect(key, place, place, 110.);
                p.selected(place.offset(r.x, r.y).rounded());
            }
            let &(label, target) = item;
            let lit = i == current || self.hover == Some(target);
            let color = if lit { t.text() } else { t.dim(true) };
            p.centered(slot, label, TEXT, W::NORMAL, color);
            self.hit(target, slot.intersect(visible));
        }
    }

    pub(super) fn icon_button(&mut self, p: &mut Paint, r: Rect, icon: Icon, target: Target) {
        self.icon_face(p, r, icon, target);
        self.hit(target, r);
    }

    pub(super) fn icon_face(&self, p: &mut Paint, r: Rect, icon: Icon, target: Target) {
        let hot = self.hover == Some(target);
        if hot {
            p.selected(r);
        }
        let color = if hot {
            p.theme.text()
        } else {
            p.theme.secondary(0.76)
        };
        p.icon(icon, r, (r.h * 0.57).round(), color);
    }

    /// Ends at the right edge of `r`. Returns where the next one may end.
    pub(super) fn button(
        &mut self,
        p: &mut Paint,
        r: Rect,
        label: &str,
        target: Target,
        tone: Tone,
    ) -> f32 {
        let t = p.theme;
        let hot = self.hover == Some(target);
        let main = tone != Tone::Plain;
        let key = if main { 20. } else { 0. };
        let text = p.measure(label, TEXT, W::MEDIUM).ceil() + 1.;
        let width = (text + key + 24.).min(r.w);
        let r = Rect::new(r.right() - width, r.cy() - BUTTON * 0.5, width, BUTTON).rounded();
        let color = match tone {
            Tone::Main => {
                let face = if hot {
                    crate::theme::mix(t.accent, t.text(), 0.15)
                } else {
                    t.accent
                };
                p.round(r, radius::ITEM, face);
                if crate::theme::dark(face) {
                    0xffffff
                } else {
                    0x101410
                }
            }
            Tone::Danger => {
                p.selected(r);
                if hot {
                    p.hovered(r);
                }
                crate::theme::mix(t.ansi[1], t.text(), 0.2)
            }
            Tone::Plain => {
                if hot {
                    p.selected(r);
                }
                t.text()
            }
        };
        p.title(
            Rect::new(r.x + 12., r.y, r.w - key - 23., r.h),
            label,
            color,
        );
        if main {
            let slot = Rect::new(r.right() - 27., r.y, 16., r.h);
            p.icon(Icon::Return, slot, 14., color);
        }
        self.hit(target, r);
        r.x - 4.
    }
}

/// The color of a field on a surface with another color.
pub(super) fn field_face(surface: u32, t: crate::theme::Theme) -> u32 {
    crate::theme::mix(surface, t.foreground, HOVERED)
}

/// Without the zeros in front, which only line up numbers above each other.
pub(super) fn address(number: &str) -> String {
    let parts: Vec<_> = number
        .split('.')
        .map(|n| n.trim_start_matches('0'))
        .collect();
    parts.join(".")
}

/// The space that lines up every address.
pub(super) fn address_digits(desk: &Workspace) -> usize {
    desk.layout.address_digits() - usize::from(desk.layout.tabs.len() < 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_keeps_only_the_digits_that_say_something() {
        assert_eq!(address("01"), "1");
        assert_eq!(address("10"), "10");
        assert_eq!(address("02.3"), "2.3");
        assert_eq!(address("100.10"), "100.10");
    }
}
