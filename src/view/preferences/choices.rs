//! Small, searchable font and theme selectors contained in the settings drawer.
use super::super::parts::{FIELD, INSET, ROW};
use super::*;

const HEADER: f32 = FIELD + 1. + GUTTER;
const MAX_ROWS: usize = 10;

fn picker_height(rows: usize) -> f32 {
    HEADER + rows.clamp(1, MAX_ROWS) as f32 * ROW + GUTTER
}

#[derive(Clone)]
struct Entry {
    label: String,
    value: String,
    palette: Option<Theme>,
}

mod themes;
pub(super) use themes::{Themes, theme_name};

/// Wait for a short dwell so crossing the list doesn't flash a succession
/// of light and dark terminal backgrounds. The drawer keeps its own colors.
#[derive(Default)]
struct Preview {
    requested: Option<Theme>,
    visible: Option<Theme>,
    delay: Option<gpui::Task<()>>,
}

pub(super) struct Picker {
    field: Field,
    entries: Vec<Entry>,
    filter: menu::Editor,
    visible: Vec<usize>,
    index: usize,
    selected: usize,
    scroll: menu::ListScroll,
    preview: Preview,
    loading: bool,
    submit: bool,
}

impl Picker {
    pub(super) fn new(field: Field, desk: &Workspace, original: &Original) -> Self {
        let initial = &original.settings;
        let (entries, current): (Vec<_>, _) = if field == Field::Theme {
            (original.themes.entries.clone(), desk.settings.theme.clone())
        } else {
            let mut names = desk.fonts.families.as_ref().clone();
            if !initial.font.is_empty() && !names.contains(&initial.font) {
                names.push(initial.font.clone());
            }
            (
                names
                    .into_iter()
                    .enumerate()
                    .map(|(i, name)| Entry {
                        value: if i == 0 { String::new() } else { name.clone() },
                        label: name,
                        palette: None,
                    })
                    .collect(),
                desk.settings.font.clone(),
            )
        };
        let index = entries.iter().position(|e| e.value == current).unwrap_or(0);
        Self {
            field,
            visible: (0..entries.len()).collect(),
            entries,
            filter: menu::Editor::default(),
            index,
            selected: index,
            scroll: menu::ListScroll::default(),
            preview: Preview::default(),
            loading: field == Field::Theme && original.themes.loading(),
            submit: false,
        }
    }

    pub(super) fn query(&self) -> &str {
        self.filter.value()
    }

    pub(super) fn rows(&self) -> Vec<remote::Row> {
        self.visible
            .iter()
            .enumerate()
            .map(|(i, &entry)| remote::Row {
                reference: format!("option:{}", i + 1),
                label: self.entries[entry].label.clone(),
                detail: if entry == self.selected {
                    "Current".into()
                } else {
                    String::new()
                },
                selected: i == self.index,
            })
            .collect()
    }

    /// Filtering must not move the search field under the pointer.
    pub(super) fn needs_drawer(&self, available: f32) -> bool {
        picker_height(self.entries.len()) > available
    }

    fn next(&mut self, step: isize) {
        let count = self.visible.len().max(1);
        self.index = (self.index as isize + step).rem_euclid(count as isize) as usize;
    }

    fn edit(&mut self, k: &Keystroke, cx: &App) {
        self.filter.edit(k, cx);
        self.index = 0;
        self.scroll = menu::ListScroll::default();
        self.filter_entries();
    }

    fn filter_entries(&mut self) {
        let query = self.filter.value().to_lowercase();
        self.visible = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| e.label.to_lowercase().contains(&query).then_some(i))
            .collect();
    }
}

impl View {
    fn picker(&mut self) -> Option<&mut Picker> {
        self.preferences.as_mut()?.picker.as_mut()
    }

    pub(in crate::view) fn schedule_palette_preview(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.picker() else { return };
        if picker.field != Field::Theme {
            return;
        }
        let palette = picker
            .visible
            .get(picker.index)
            .and_then(|&i| picker.entries[i].palette);
        if palette == picker.preview.requested {
            return;
        }
        picker.preview.requested = palette;
        picker.preview.delay = None;
        let Some(palette) = palette else {
            picker.preview.visible = None;
            return;
        };
        picker.preview.delay = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(95))
                .await;
            let _ = weak.update(cx, |view, cx| {
                if let Some(picker) = view.picker()
                    && picker.preview.requested == Some(palette)
                {
                    picker.preview.visible = Some(palette);
                    cx.notify();
                }
            });
        }));
    }

    pub(in crate::view) fn preview_palette(&self) -> Option<Theme> {
        self.preferences.as_ref()?.picker.as_ref()?.preview.visible
    }

    pub(in crate::view) fn option_filter(&mut self) -> Option<&mut menu::Editor> {
        Some(&mut self.picker()?.filter)
    }

    pub(in crate::view) fn close_options(&mut self) {
        if let Some(state) = &mut self.preferences {
            state.picker = None;
        }
        self.hover = None;
    }

    pub(in crate::view) fn hover_option(&mut self, i: usize) {
        if let Some(picker) = self.picker()
            && i < picker.visible.len()
        {
            picker.index = i;
        }
    }

    pub(in crate::view) fn select_option(
        &mut self,
        i: usize,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(picker) = self.picker() else { return };
        let Some(&index) = picker.visible.get(i) else {
            return;
        };
        let mut next = desk.settings.clone();
        let value = picker.entries[index].value.clone();
        match picker.field {
            Field::Font => next.font = value,
            Field::Theme => next.theme = value,
            _ => return,
        }
        self.close_options();
        self.preview_setting(next, desk, cx);
    }

    pub(super) fn option_key(
        &mut self,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let Some(picker) = self.picker() else {
            return false;
        };
        let len = picker.visible.len();
        picker.submit = false;
        match k.key.as_str() {
            "enter" if picker.loading && len == 0 => picker.submit = true,
            "escape" => self.close_options(),
            "enter" => {
                let i = picker.index;
                self.select_option(i, desk, cx);
            }
            "up" => picker.next(-1),
            "down" => picker.next(1),
            "tab" => picker.next(if k.modifiers.shift { -1 } else { 1 }),
            "pageup" => picker.index = picker.index.saturating_sub(6),
            "pagedown" => picker.index = (picker.index + 6).min(len.saturating_sub(1)),
            _ => picker.edit(k, cx),
        }
        true
    }

    pub(in crate::view) fn scroll_preferences(&mut self, delta: f32) {
        if let Some(picker) = self.picker() {
            picker.scroll.scroll(&mut picker.index, delta);
        } else if let Some(prefs) = self.preferences.as_mut() {
            prefs.offset = (prefs.offset + delta).max(0.);
            prefs.reveal = false;
        }
    }

    pub(super) fn draw_options(&mut self, area: Rect, drawer: bool, p: &mut Paint) {
        let Some(picker) = self.preferences.as_mut().and_then(|s| s.picker.as_mut()) else {
            return;
        };
        let t = p.theme;
        let n = picker.visible.len();
        let cap = ((area.h - HEADER - GUTTER) / ROW).floor().max(1.) as usize;
        let rows = n.clamp(1, if drawer { cap } else { cap.min(MAX_ROWS) });
        let start = picker.scroll.reveal(picker.index, n, rows);
        // Animate in local coordinates. Moving or resizing the drawer should
        // never send a floating list through the header or Save button.
        let end = Rect::new(0., 0., area.w, picker_height(rows));
        let pose = self.motion.animate(
            Key::Options,
            Pose::new(end.offset(0., -5.), 0., 1.),
            Pose::new(end, 1., 1.),
            125.,
        );
        p.alpha *= pose.alpha;
        let r = if drawer {
            area
        } else {
            let r = Rect::new(
                area.x,
                area.y + pose.rect.y,
                area.w,
                pose.rect.h.min(area.h),
            )
            .rounded();
            p.surface(r);
            r
        };
        let placeholder = if picker.field == Field::Font {
            "Find a typeface"
        } else {
            "Find a theme"
        };
        let lead = INSET + 25.;
        let back = Rect::new(r.x + 6., r.y + (FIELD - BUTTON) * 0.5, BUTTON, BUTTON);
        if drawer {
            let hot = self.hover == Some(Target::OptionsBack);
            if hot {
                p.selected(back);
            }
            p.icon(Icon::Back, back, 16., t.secondary(0.76));
        } else {
            let slot = Rect::new(r.x + INSET, r.y, 15., FIELD);
            p.icon(Icon::Search, slot, 15., t.dim(false));
        }
        self.ime.field = Some(picker.filter.draw(
            p,
            Rect::new(r.x + lead, r.y, r.w - lead - INSET, FIELD),
            placeholder,
        ));
        p.rule(r.x + 1., r.y + FIELD, r.w - 2.);
        let rect = |i| {
            Rect::new(
                r.x + GUTTER,
                r.y + HEADER + (i - start) as f32 * ROW,
                r.w - 2. * GUTTER,
                ROW,
            )
        };
        let list = Rect::new(r.x, r.y + HEADER, r.w, r.h - HEADER - GUTTER);
        let mut hits = vec![];
        p.clip(list, |p| {
            if n == 0 {
                let message = if picker.loading {
                    "Loading themes…"
                } else {
                    "No results"
                };
                let line = rect(start);
                let line = Rect::new(r.x + INSET, line.y, r.w - 2. * INSET, line.h);
                p.body(line, message, t.dim(false));
            } else {
                let selected = (picker.index - start) as f32 * ROW;
                let y = self.motion.follow(Key::OptionsChoice, selected, 95.);
                p.selected(rect(start).offset(0., y));
                for i in start..start + rows {
                    let index = picker.visible[i];
                    let entry = &picker.entries[index];
                    let a = rect(i);
                    let mut width = a.w - 42.;
                    if let Some(palette) = entry.palette {
                        width -= 100.;
                        let strip = Rect::new(a.right() - 98., a.cy() - 8., 90., 16.).rounded();
                        p.panel(strip, 3., palette.background, Some(t.ink(0.16)));
                        p.round(
                            Rect::new(strip.x + 5., strip.y + 4., 22., 8.),
                            2.,
                            palette.accent,
                        );
                        for (i, color) in [
                            palette.foreground,
                            palette.ansi[2],
                            palette.ansi[4],
                            palette.ansi[1],
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let x = strip.x + 35. + i as f32 * 14.;
                            p.round(Rect::new(x, strip.y + 4., 8., 8.), 2., color);
                        }
                    }
                    let here = i == picker.index;
                    let label = Rect::new(r.x + lead, a.y, width, a.h);
                    p.body(label, &entry.label, t.text());
                    if index == picker.selected {
                        let slot = Rect::new(r.x + INSET, a.y, 15., a.h);
                        p.icon(Icon::Check, slot, 13., t.dim(here));
                    }
                    hits.push((Target::Option(i), a.intersect(list)));
                }
            }
        });
        self.hit(Target::CloseOptions, self.size);
        self.hit(Target::Menu, r);
        if drawer {
            self.hit(Target::OptionsBack, back);
        }
        for (target, rect) in hits {
            self.hit(target, rect);
        }
        p.alpha = 1.;
    }
}
