//! Preferences slide over the right edge, leaving the user's own terminals
//! visible as a live preview. Esc restores the precise pre-edit session state.
mod choices;
use super::parts::{BUTTON, GUTTER, NOTE, TEXT, Tone};
use super::*;
use crate::{
    contrast::Level,
    icons::Icon,
    motion::Pose,
    settings::{Cursor, Motion as Animation, Settings},
    theme::{PRESETS, Theme, mix},
};
use gpui::{FontWeight as W, Keystroke};

pub(super) struct Original {
    settings: Settings,
    theme: Theme,
    font_size: f32,
    sidebar: bool,
    reduced: bool,
    picker: Option<choices::Picker>,
    themes: choices::Themes,
    offset: f32,
    viewport: f32,
    reveal: bool,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub(super) enum Field {
    Theme,
    Font,
    Size,
    Height,
    Padding,
    Cursor,
    Contrast,
    Tabs,
    Numbers,
    Activity,
    Preview,
    Delay,
    Motion,
    Copy,
    Inherit,
    Follow,
}

/// From the edge of the sheet to a row, and from there to its text.
const MARGIN: f32 = 6.;
const LEAD: f32 = 12.;

const FIELDS: &[Field] = &[
    Field::Theme,
    Field::Font,
    Field::Size,
    Field::Height,
    Field::Padding,
    Field::Cursor,
    Field::Contrast,
    Field::Tabs,
    Field::Numbers,
    Field::Activity,
    Field::Preview,
    Field::Delay,
    Field::Motion,
    Field::Copy,
    Field::Inherit,
    Field::Follow,
];

fn cycle<T: PartialEq + Clone>(list: &[T], current: &T, step: i8) -> T {
    let i = list.iter().position(|v| v == current).unwrap_or(0) as isize;
    list[(i + step as isize).rem_euclid(list.len() as isize) as usize].clone()
}

impl Field {
    fn title(self) -> &'static str {
        match self {
            Self::Theme => "Theme",
            Self::Font => "Typeface",
            Self::Size => "Font size",
            Self::Height => "Line height",
            Self::Padding => "Padding",
            Self::Cursor => "Cursor",
            Self::Contrast => "Text contrast",
            Self::Tabs => "Tabs",
            Self::Numbers => "Tab numbers",
            Self::Activity => "Job status",
            Self::Preview => "Preview on hover",
            Self::Delay => "Preview delay",
            Self::Motion => "Motion",
            Self::Copy => "Copy on select",
            Self::Inherit => "Inherit directory",
            Self::Follow => "Focus follows mouse",
        }
    }

    /// As in config.toml, with dashes.
    fn key(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Font => "font",
            Self::Size => "font-size",
            Self::Height => "line-height",
            Self::Padding => "padding",
            Self::Cursor => "cursor",
            Self::Contrast => "contrast",
            Self::Tabs => "vertical-tabs",
            Self::Numbers => "tab-numbers",
            Self::Activity => "activity",
            Self::Preview => "previews",
            Self::Delay => "preview-delay",
            Self::Motion => "motion",
            Self::Copy => "copy-on-select",
            Self::Inherit => "inherit-directory",
            Self::Follow => "focus-follows-mouse",
        }
    }

    fn display(self, desk: &Workspace) -> String {
        self.describe(&desk.settings, desk)
    }

    fn describe(self, s: &Settings, desk: &Workspace) -> String {
        let on = |v| if v { "On" } else { "Off" };
        match self {
            Self::Theme => choices::theme_name(&s.theme),
            Self::Font => desk.fonts.mono.family.to_string(),
            Self::Size => format!("{} px", s.font_size),
            Self::Height => format!("{:.2}×", s.line_height),
            Self::Padding => format!("{} px", s.padding),
            Self::Cursor => match s.cursor {
                Cursor::Beam => "Beam",
                Cursor::Block => "Block",
                Cursor::Underline => "Underline",
            }
            .into(),
            Self::Contrast => match s.contrast {
                Level::Original => "Original",
                Level::Auto => "Auto",
                Level::High => "High",
            }
            .into(),
            Self::Tabs => if s.vertical_tabs { "Left" } else { "Top" }.into(),
            Self::Numbers => on(s.tab_numbers).into(),
            Self::Activity => on(s.activity).into(),
            Self::Preview => on(s.previews).into(),
            Self::Delay => format!("{} ms", s.preview_delay),
            Self::Motion => match s.motion {
                Animation::Full => "Full",
                Animation::Quick => "Quick",
                Animation::Off => "Off",
            }
            .into(),
            Self::Copy => on(s.copy_on_select).into(),
            Self::Inherit => on(s.inherit_directory).into(),
            Self::Follow => on(s.focus_follows_mouse).into(),
        }
    }

    fn change(self, desk: &Workspace, original: &Original, step: i8) -> Settings {
        let initial = &original.settings;
        let mut s = desk.settings.clone();
        match self {
            Self::Theme => s.theme = original.themes.cycle(&s.theme, step),
            Self::Font => {
                let mut options = desk.fonts.families.to_vec();
                if !initial.font.is_empty() && !options.contains(&initial.font) {
                    options.push(initial.font.clone());
                }
                s.font = cycle(&options, &desk.fonts.mono.family.to_string(), step);
                if s.font == options[0] {
                    s.font.clear();
                }
            }
            Self::Size => s.font_size = s.font_size.saturating_add_signed(step as i16).clamp(9, 36),
            Self::Height => {
                s.line_height = ((s.line_height * 20.).round() + step as f32).clamp(20., 44.) / 20.
            }
            Self::Padding => s.padding = s.padding.saturating_add_signed(2 * step as i16).min(64),
            Self::Cursor => {
                s.cursor = cycle(
                    &[Cursor::Block, Cursor::Beam, Cursor::Underline],
                    &s.cursor,
                    step,
                )
            }
            Self::Contrast => {
                s.contrast = cycle(
                    &[Level::Original, Level::Auto, Level::High],
                    &s.contrast,
                    step,
                )
            }
            Self::Tabs => s.vertical_tabs = !s.vertical_tabs,
            Self::Numbers => s.tab_numbers = !s.tab_numbers,
            Self::Activity => s.activity = !s.activity,
            Self::Preview => s.previews = !s.previews,
            Self::Delay => {
                s.preview_delay = s
                    .preview_delay
                    .saturating_add_signed(50 * step as i64)
                    .min(5000)
            }
            Self::Motion => {
                s.motion = cycle(
                    &[Animation::Full, Animation::Quick, Animation::Off],
                    &s.motion,
                    step,
                )
            }
            Self::Copy => s.copy_on_select = !s.copy_on_select,
            Self::Inherit => s.inherit_directory = !s.inherit_directory,
            Self::Follow => s.focus_follows_mouse = !s.focus_follows_mouse,
        }
        s
    }
}

pub(super) fn key(index: usize) -> &'static str {
    FIELDS.get(index).map_or("unknown", |field| field.key())
}

/// For the control socket.
impl View {
    pub(super) fn loading_themes(&self) -> bool {
        self.preferences
            .as_ref()
            .is_some_and(|p| p.themes.loading())
    }

    pub(super) fn picking(&self) -> bool {
        self.preferences
            .as_ref()
            .is_some_and(|p| p.picker.is_some())
    }

    pub(super) fn option_text(&self) -> Option<String> {
        let picker = self.preferences.as_ref()?.picker.as_ref()?;
        Some(picker.query().to_owned())
    }

    /// The settings, or the choices for one of them if its list is open.
    pub(super) fn preference_rows(&self, desk: &Workspace) -> Vec<remote::Row> {
        let Some(original) = &self.preferences else {
            return vec![];
        };
        if let Some(picker) = &original.picker {
            return picker.rows();
        }
        FIELDS
            .iter()
            .enumerate()
            .map(|(i, field)| remote::Row {
                reference: format!("pref:{}", field.key()),
                label: field.title().into(),
                detail: field.display(desk),
                selected: i == self.choice,
            })
            .collect()
    }

    pub(super) fn preference_label(&self, i: usize, step: i8, desk: &Workspace) -> String {
        let (Some(field), Some(original)) = (FIELDS.get(i), &self.preferences) else {
            return String::new();
        };
        if step == 0 {
            return format!("{}: {}", field.title(), field.display(desk));
        }
        let next = field.change(desk, original, step);
        format!("{} → {}", field.title(), field.describe(&next, desk))
    }

    pub(super) fn reveal_preference(&mut self, key: &str) -> bool {
        if self.menu != Some(Menu::Preferences) {
            return false;
        }
        let found = FIELDS.iter().position(|field| field.key() == key);
        // An open list covers the sheet, which must not move under it.
        if let (Some(i), Some(original)) = (found, &mut self.preferences)
            && original.picker.is_none()
        {
            self.choice = i;
            original.reveal = true;
            return true;
        }
        false
    }
}

impl View {
    pub(super) fn start_preferences(
        &mut self,
        desk: &mut Workspace,
        w: &Window,
        cx: &mut Context<Workspace>,
    ) {
        self.show_menu(Menu::Preferences, desk);
        self.preferences = Some(Original {
            settings: desk.settings.clone(),
            theme: desk.theme,
            font_size: desk.font_size,
            sidebar: desk.sidebar,
            reduced: desk.reduced_motion,
            picker: None,
            themes: choices::Themes::new(desk, self.handle, cx),
            offset: 0.,
            viewport: 0.,
            reveal: true,
        });
        desk.editing = Some(w.window_handle().window_id());
    }

    pub(super) fn change_preference(
        &mut self,
        i: usize,
        step: i8,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(original) = &mut self.preferences else {
            return;
        };
        let Some(field) = FIELDS.get(i) else {
            return;
        };
        self.choice = i;
        original.reveal = true;
        if step == 0 {
            if matches!(field, Field::Theme | Field::Font) {
                original.picker = Some(choices::Picker::new(*field, desk, original));
                self.motion.remove(Key::Options);
                self.motion.remove(Key::OptionsChoice);
            }
            return;
        }
        let next = field.change(desk, original, step);
        self.preview_setting(next, desk, cx);
    }

    fn preview_setting(
        &mut self,
        next: Settings,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(original) = self.preferences.as_ref() else {
            return;
        };
        let theme = if next.theme == desk.settings.theme {
            desk.theme
        } else if let Some(theme) = original.themes.palette(&next.theme) {
            theme
        } else if next.theme == "system" && original.themes.loading() {
            // A shortcut can select System before the first frame. Keep the
            // current colors until its palette has been read.
            desk.theme
        } else {
            self.save_error = Some("The theme is unavailable".to_owned());
            cx.notify();
            return;
        };
        self.save_error = None;
        let moved = next.vertical_tabs != desk.settings.vertical_tabs;
        desk.apply(next, theme, cx);
        if moved {
            self.reveal_tab = true;
        }
        cx.notify();
    }

    pub(super) fn finish_preferences(
        &mut self,
        save: bool,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let Some(original) = self.preferences.as_ref() else {
            return;
        };
        if save && desk.settings != original.settings {
            let before = original.settings.clone();
            let after = desk.settings.clone();
            self.save_edit(
                move || {
                    if after.theme != before.theme {
                        // Don't leave a broken file reference in the user's settings if
                        // the palette changed or disappeared during the preview.
                        after.palette().map_err(|_| {
                            anyhow::anyhow!(
                                "Can’t read the “{}” theme. Check its file or choose another.",
                                choices::theme_name(&after.theme)
                            )
                        })?;
                    }
                    after.save(&before)
                },
                Self::end_preferences,
                cx,
            );
            return;
        }
        if !save {
            desk.apply(original.settings.clone(), original.theme, cx);
            desk.font_size = original.font_size;
            desk.sidebar = original.sidebar;
            desk.reduced_motion = original.reduced;
        }
        self.end_preferences(desk, cx);
        // Pick up what was saved elsewhere while the preview was open.
        desk.reload_later();
    }

    fn end_preferences(&mut self, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        self.preferences = None;
        self.save_error = None;
        desk.editing = None;
        self.menu = None;
        self.hover = None;
        self.reveal_tab = true;
        cx.notify();
    }

    pub(super) fn preference_key(
        &mut self,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if self.option_key(k, desk, cx) {
            return;
        }
        if let Some(original) = self.preferences.as_mut() {
            original.reveal = true;
        }
        let n = FIELDS.len();
        match k.key.as_str() {
            "escape" => self.finish_preferences(false, desk, cx),
            "enter" => self.finish_preferences(true, desk, cx),
            "home" => self.choice = 0,
            "end" => self.choice = n - 1,
            "up" => self.choice = (self.choice + n - 1) % n,
            "down" => self.choice = (self.choice + 1) % n,
            "tab" => self.choice = (self.choice + if k.modifiers.shift { n - 1 } else { 1 }) % n,
            "left" | "-" => self.change_preference(self.choice, -1, desk, cx),
            "space" if matches!(FIELDS[self.choice], Field::Theme | Field::Font) => {
                self.change_preference(self.choice, 0, desk, cx)
            }
            "right" | "=" | "+" | "space" => self.change_preference(self.choice, 1, desk, cx),
            _ => {}
        }
    }

    pub(super) fn draw_preferences(&mut self, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let area = self.size;
        let width = area.w.min(376.);
        let full = Rect::new(area.right() - width, area.y, width, area.h);
        let entry = self.motion.animate(
            Key::Menu,
            Pose::new(full.offset(32., 0.), 0., 1.),
            Pose::new(full, 1., 1.),
            190.,
        );
        let r = entry.rect.rounded();
        p.alpha = entry.alpha;
        self.hit(Target::Dismiss, area);
        self.hit(Target::Menu, r);
        // A part of the window, so only the side toward the terminals has an edge.
        p.shadow(r, 0., 22., 0.3);
        p.round(r, 0., t.panel());
        if r.x > area.x {
            p.round(Rect::new(r.x - 1., r.y, 1., r.h), 0., t.ink(0.17));
        }
        let pad = MARGIN + LEAD;
        let header = if area.h > 365. { 48. } else { 38. };
        let footer = if area.h > 365. { 52. } else { 44. };
        // Reserve any warning above Save before placing the list and picker.
        let message = self.save_error.as_deref().or_else(|| desk.message());
        let lines = message.and_then(|text| p.wrap_once(text, r.w - 2. * pad, NOTE, W::NORMAL));
        let note_height = match (message, lines) {
            (None, _) => 0.,
            (_, Some(_)) => 44.,
            _ => 28.,
        };
        let content = Rect::new(r.x, r.y + header, r.w, r.h - header - footer - note_height);
        let row = if area.h >= 740. { 32. } else { 30. };
        let section = 34.;
        let n = FIELDS.len();
        self.choice = self.choice.min(n - 1);
        let sections = [
            (Field::Theme, "Appearance"),
            (Field::Tabs, "Workspace"),
            (Field::Motion, "Behavior"),
        ]
        .map(|(field, label)| (FIELDS.iter().position(|&f| f == field).unwrap(), label));
        let position = |i: usize| {
            let headings = sections.partition_point(|&(start, _)| start <= i);
            i as f32 * row + section * headings as f32
        };
        let max_offset = (position(n) + 8. - content.h).max(0.);
        let Some(state) = self.preferences.as_mut() else {
            return;
        };
        if state.reveal || state.viewport != content.h {
            state.viewport = content.h;
            let y = position(self.choice);
            state.offset = state
                .offset
                .min((y - section).max(0.))
                .max(y + row + 12. - content.h);
            state.reveal = false;
        }
        state.offset = state.offset.clamp(0., max_offset);
        let offset = state.offset.round();
        let slot = |i: usize| {
            Rect::new(
                r.x + MARGIN,
                content.y + position(i) - offset,
                r.w - 2. * MARGIN,
                row,
            )
        };
        let selected = slot(self.choice);
        let below = selected.bottom() + 3.;
        let options = Rect::new(
            r.x + MARGIN,
            below,
            r.w - 2. * MARGIN,
            content.bottom() - below - 6.,
        );
        if let Some(picker) = &state.picker
            && picker.needs_drawer(options.h)
        {
            // Leave the parent controls out of both the paint and hit lists.
            return self.draw_options(r, true, p);
        }

        let line = |y: f32, h: f32| Rect::new(r.x + pad, y, r.w - 2. * pad, h);
        p.text(line(r.y, header), "Preferences", 16., W::SEMIBOLD, t.text());
        if let Some(text) = message {
            let note = line(r.bottom() - footer - note_height + 7., 17.);
            let color = mix(t.text(), t.ansi[1], 0.56);
            if let Some((first, second)) = lines {
                p.note(note, first, color);
                p.note(note.offset(0., 17.), second, color);
            } else {
                p.note(note, text, color);
            }
        }
        let highlight = self.motion.rect(Key::Choice, selected, selected, 90.);
        p.clip(content, |p| {
            p.selected(highlight);
            for (i, label) in sections {
                let a = slot(i);
                let heading = line(a.y - 25., 20.);
                p.note(heading, label, t.dim(false));
            }
            for (i, &field) in FIELDS.iter().enumerate() {
                let a = slot(i);
                let visible = a.intersect(content);
                if visible.h <= 0. {
                    continue;
                }
                let hot = matches!(self.hover,Some(Target::Preference(k,_)) if k==i);
                let here = i == self.choice;
                if hot && !here {
                    p.hovered(a);
                }
                let off = field == Field::Delay && !desk.settings.previews;
                let label = if off { t.dim(here) } else { t.text() };
                let text = Rect::new(a.x + LEAD, a.y, a.w - 2. * LEAD, a.h);
                let label_w = p.body(text, field.title(), label);
                let value = field.display(desk);
                let s = &desk.settings;
                let toggle = match field {
                    Field::Numbers => Some(s.tab_numbers),
                    Field::Activity => Some(s.activity),
                    Field::Preview => Some(s.previews),
                    Field::Copy => Some(s.copy_on_select),
                    Field::Inherit => Some(s.inherit_directory),
                    Field::Follow => Some(s.focus_follows_mouse),
                    _ => None,
                };
                if let Some(enabled) = toggle {
                    let track = Rect::new(text.right() - 28., a.cy() - 8., 28., 16.).rounded();
                    p.round(
                        track,
                        8.,
                        if enabled {
                            mix(t.panel(), t.accent, 0.34)
                        } else {
                            t.ink(0.24)
                        },
                    );
                    let knob = Rect::new(
                        track.x + if enabled { 14. } else { 2. },
                        track.y + 2.,
                        12.,
                        12.,
                    );
                    p.round(knob, 6., if enabled { t.accent } else { t.dim(true) });
                    self.hit(Target::Preference(i, 1), visible);
                    continue;
                }
                let options: &[&str] = match field {
                    Field::Cursor => &["Block", "Beam", "Underline"],
                    Field::Contrast => &["Original", "Auto", "High"],
                    Field::Tabs => &["Top", "Left"],
                    Field::Motion => &["Full", "Quick", "Off"],
                    _ => &[],
                };
                // The fill of a value keeps the distance of a row to its panel.
                let end = a.right() - GUTTER;
                if !options.is_empty() {
                    let index = options.iter().position(|v| *v == value).unwrap_or(0);
                    let items: Vec<_> = (0_i8..)
                        .zip(options)
                        .map(|(j, &label)| (label, Target::Preference(i, j - index as i8)))
                        .collect();
                    let spare = (end - text.x - label_w - 12.).max(0.);
                    let width = p.values_width(&items).min(spare);
                    let slot = Rect::new(end - width, a.y + GUTTER, width, a.h - 2. * GUTTER);
                    self.hit(Target::Preference(i, 1), visible);
                    self.values(p, slot, &items, index, Key::Segment(i), content);
                    continue;
                }
                if matches!(field, Field::Font | Field::Theme) {
                    let width = (p.measure(&value, TEXT, W::NORMAL).ceil() + 1.)
                        .min((text.w - label_w - 40.).max(8.));
                    let end = text.right() - 20.;
                    p.body(Rect::new(end - width, a.y, width, a.h), &value, t.text());
                    let slot = Rect::new(end + 6., a.y, 14., a.h);
                    p.icon(Icon::Down, slot, 14., t.dim(here));
                    self.hit(Target::Preference(i, 0), visible);
                } else {
                    let side = a.h - 2. * GUTTER;
                    let more = Rect::new(end - side, a.y + GUTTER, side, side);
                    let less = more.offset(-side - 52., 0.);
                    let label = Rect::new(less.right(), a.y, 52., a.h);
                    p.centered(label, &value, TEXT, W::NORMAL, t.text());
                    for (delta, b, icon) in [(-1, less, Icon::Minus), (1, more, Icon::Plus)] {
                        let target = Target::Preference(i, delta);
                        self.icon_face(p, b, icon, target);
                        self.hit(target, b.intersect(content));
                    }
                }
            }
            if max_offset > 0. {
                p.scroll_edges(content, t.panel(), offset, max_offset - offset);
            }
        });
        let bottom = r.bottom() - footer;
        p.rule(r.x, bottom - note_height, r.w);
        let mut buttons = Rect::new(
            r.x + pad,
            bottom + (footer - BUTTON) * 0.5,
            r.w - pad - MARGIN - GUTTER,
            BUTTON,
        );
        if self.saving_slowly() {
            p.note_end(buttons, "Saving…", t.dim(false));
            p.alpha = 1.;
            return;
        }
        buttons.w = self.button(p, buttons, "Save", Target::Confirm, Tone::Main) - buttons.x;
        self.button(p, buttons, "Cancel", Target::Cancel, Tone::Plain);
        self.draw_options(options, false, p);
        p.alpha = 1.;
    }
}
