//! Preferences slide over the right edge, leaving the user's own terminals
//! visible as a live preview. Esc restores the precise pre-edit session state.
mod choices;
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
        let frame = area.inset(if area.w >= 460. && area.h > 440. {
            12.
        } else {
            6.
        });
        let width = frame.w.min(410.);
        let full = Rect::new(frame.right() - width, frame.y, width, frame.h);
        let entry = self.motion.animate(
            Key::Menu,
            Pose::new(full.offset(35., 0.), 0., 1.),
            Pose::new(full, 1., 1.),
            210.,
        );
        let r = entry.rect.rounded();
        p.alpha = entry.alpha;
        self.hit(Target::Dismiss, area);
        self.hit(Target::Menu, r);
        p.shadow(r, radius::FLOAT, 26., 0.34);
        let base = mix(t.background, t.foreground, 0.024);
        let rule = t.ink(0.125);
        p.panel(r, radius::FLOAT, base, Some(t.ink(0.16)));
        let header = if area.h > 365. { 60. } else { 40. };
        let footer = if area.h > 365. { 66. } else { 48. };
        // Reserve any warning above Save before placing the list and picker.
        let message = self.save_error.as_deref().or_else(|| desk.message());
        let lines = message.and_then(|text| p.wrap_once(text, r.w - 42., 12.5, W::MEDIUM));
        let note_height = match (message, lines) {
            (None, _) => 0.,
            (_, Some(_)) => 44.,
            _ => 28.,
        };
        let content = Rect::new(
            r.x + 1.,
            r.y + header,
            r.w - 2.,
            r.h - header - footer - note_height,
        );
        let row = if area.h >= 740. { 40. } else { 36. };
        let section = 31.;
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
                r.x + 10.,
                content.y + position(i) - offset,
                r.w - 20.,
                row - 2.,
            )
        };
        let selected = slot(self.choice);
        let below = selected.bottom() + 3.;
        let options = Rect::new(r.x + 15., below, r.w - 30., content.bottom() - below - 6.);
        if let Some(picker) = &state.picker
            && picker.needs_drawer(options.h)
        {
            // Leave the parent controls out of both the paint and hit lists.
            return self.draw_options(r, true, p);
        }

        p.text(
            Rect::new(r.x + 21., r.y, r.w - 42., header),
            "Preferences",
            16.,
            W::SEMIBOLD,
            t.text(),
        );
        if let Some(text) = message {
            let note = Rect::new(
                r.x + 21.,
                r.bottom() - footer - note_height + 9.,
                r.w - 42.,
                17.,
            );
            let color = mix(t.text(), t.ansi[1], 0.56);
            if let Some((first, second)) = lines {
                p.text(note, first, 12.5, W::MEDIUM, color);
                p.text(note.offset(0., 17.), second, 12.5, W::MEDIUM, color);
            } else {
                p.text(note, text, 12.5, W::MEDIUM, color);
            }
        }
        let highlight = self.motion.rect(Key::Choice, selected, selected, 110.);
        p.clip(content, |p| {
            p.round(highlight, radius::CONTROL, mix(base, t.accent, 0.09));
            for (i, label) in sections {
                let a = slot(i);
                let area = Rect::new(a.x + 11., a.y - section, a.w - 22., section);
                let w = p.text(area, label, 12., W::SEMIBOLD, t.secondary(0.65));
                p.round(
                    Rect::new(area.x + w + 11., area.cy().round(), area.w - w - 11., 1.),
                    0.,
                    rule,
                );
            }
            for (i, &field) in FIELDS.iter().enumerate() {
                let a = slot(i);
                let visible = a.intersect(content);
                if visible.h <= 0. {
                    continue;
                }
                let hot = matches!(self.hover,Some(Target::Preference(k,_)) if k==i);
                if hot && i != self.choice {
                    p.round(a, radius::CONTROL, t.raised());
                }
                let active = i == self.choice || hot;
                let style = if active { W::MEDIUM } else { W::NORMAL };
                let label = if field == Field::Delay && !desk.settings.previews {
                    t.ink(0.58)
                } else if active {
                    t.text()
                } else {
                    t.ink(0.91)
                };
                let label_w = p.text(
                    Rect::new(a.x + 11., a.y, a.w * 0.48, a.h),
                    field.title(),
                    13.,
                    style,
                    label,
                );
                let value = field.display(desk);
                let value_color = if active { t.text() } else { t.ink(0.82) };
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
                    let v = enabled as u8 as f32;
                    let pose = Pose::new(Rect::default(), v, 1.);
                    let t0 = self.motion.animate(Key::Toggle(i), pose, pose, 155.).alpha;
                    let track = Rect::new(a.right() - 43., a.cy() - 9., 32., 18.);
                    let knob = Rect::new(track.x + 3. + 14. * t0, track.y + 3., 12., 12.);
                    p.round(track, 9., mix(t.ink(0.24), t.accent, t0));
                    p.round(knob, 6., mix(t.text(), t.on_accent(), t0));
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
                if !options.is_empty() {
                    let spare = (a.w - label_w - 39.).max(0.);
                    let mut widths: Vec<_> = options
                        .iter()
                        .map(|s| (p.measure(s, 12., W::MEDIUM) + 23.).ceil().max(48.))
                        .collect();
                    let width: f32 = widths.iter().sum();
                    if width > spare {
                        for piece in &mut widths {
                            *piece *= spare / width;
                        }
                    }
                    let width = width.min(spare);
                    let strip = Rect::new(a.right() - width - 15., a.cy() - 13., width + 4., 26.);
                    let index = options.iter().position(|v| *v == value).unwrap_or(0);
                    let piece = |j: usize| {
                        Rect::new(
                            strip.x + 2. + widths[..j].iter().sum::<f32>(),
                            strip.y + 2.,
                            widths[j],
                            strip.h - 4.,
                        )
                    };
                    p.round(strip, radius::SMALL, mix(base, t.foreground, 0.065));
                    let goal = piece(index);
                    let marker = self.motion.rect(Key::Segment(i), goal, goal, 130.);
                    p.panel(
                        marker,
                        radius::KEY,
                        mix(base, t.foreground, 0.145),
                        Some(t.ink(0.17)),
                    );
                    self.hit(Target::Preference(i, 1), visible);
                    for (j, option) in options.iter().enumerate() {
                        let b = piece(j);
                        let step = j as i8 - index as i8;
                        let selected =
                            j == index || self.hover == Some(Target::Preference(i, step));
                        p.centered(
                            b,
                            option,
                            12.,
                            W::MEDIUM,
                            if selected {
                                t.text()
                            } else {
                                t.secondary(0.72)
                            },
                        );
                        self.hit(Target::Preference(i, step), b.intersect(content));
                    }
                    continue;
                }
                if matches!(field, Field::Font | Field::Theme) {
                    let end = a.right() - 27.;
                    let width = (p.measure(&value, 13., W::MEDIUM).ceil() + 2.)
                        .min((end - a.x - label_w - 24.).max(8.));
                    let rect = Rect::new(end - width, a.y, width, a.h);
                    p.text(rect, &value, 13., W::MEDIUM, value_color);
                    if field == Field::Theme && rect.x - a.x - label_w > 112. {
                        for (j, &color) in t.ansi[1..=6].iter().enumerate() {
                            p.round(
                                Rect::new(rect.x - 85. + j as f32 * 12., a.cy() - 5., 10., 10.),
                                5.,
                                color,
                            );
                        }
                    }
                    p.icon(
                        Icon::Down,
                        Rect::new(end + 1., a.y, 22., a.h),
                        14.,
                        t.ink(0.69),
                    );
                    self.hit(Target::Preference(i, 0), visible);
                } else {
                    let step = Rect::new(a.right() - 67., a.cy() - 12., 56., 24.);
                    let label =
                        Rect::new(a.x + label_w + 20., a.y, step.x - a.x - label_w - 30., a.h);
                    let w = p.measure(&value, 13., W::MEDIUM).ceil() + 1.;
                    p.text(
                        Rect::new(label.right() - w, a.y, w, a.h),
                        &value,
                        13.,
                        W::MEDIUM,
                        value_color,
                    );
                    p.round(step, radius::SMALL, mix(base, t.foreground, 0.067));
                    p.round(
                        Rect::new(step.cx(), step.y + 5., 1., step.h - 10.),
                        0.,
                        t.ink(0.17),
                    );
                    for (delta, x) in [(-1, step.x), (1, step.cx())] {
                        let b = Rect::new(x, step.y, 28., 24.);
                        let target = Target::Preference(i, delta);
                        if self.hover == Some(target) {
                            p.round(b, radius::SMALL, mix(base, t.foreground, 0.14));
                        }
                        let color = t.ink(0.78);
                        p.round(b.center(10., 1.4), 1., color);
                        if delta > 0 {
                            p.round(b.center(1.4, 10.), 1., color);
                        }
                        self.hit(target, b.intersect(content));
                    }
                }
            }
            if max_offset > 0. {
                p.scroll_edges(content, base, offset, max_offset - offset);
                p.scroll_thumb(content, offset, max_offset - offset);
            }
        });
        let bottom = r.bottom() - footer;
        p.round(
            Rect::new(r.x + 21., bottom - note_height, r.w - 42., 1.),
            0.,
            rule,
        );
        let save = Rect::new(r.right() - 113., bottom + footer * 0.5 - 16., 92., 32.);
        let cancel = save.offset(-93., 0.);
        if self.saving_slowly() {
            p.centered(save, "Saving…", 13., W::MEDIUM, t.ink(0.72));
            p.alpha = 1.;
            return;
        }
        if self.hover == Some(Target::Cancel) {
            p.round(cancel, radius::CONTROL, t.raised());
        }
        p.centered(cancel, "Cancel", 13., W::MEDIUM, t.text());
        p.round(
            save,
            radius::CONTROL,
            if self.hover == Some(Target::Confirm) {
                mix(t.accent, t.text(), 0.11)
            } else {
                t.accent
            },
        );
        p.centered(save, "Save", 13., W::SEMIBOLD, t.on_accent());
        self.hit(Target::Cancel, cancel);
        self.hit(Target::Confirm, save);
        self.draw_options(options, false, p);
        p.alpha = 1.;
    }
}
