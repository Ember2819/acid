//! First run is a local desktop action. A command, a named session or a
//! remote connection must never get an unexpected dialog in its input path.
use super::*;
use crate::{
    agents::Provider,
    icons::Icon,
    settings::Settings,
    theme::{PRESETS, Theme},
};
use backend::control::skill;
use gpui::FontWeight as W;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Theme(usize),
    Sidebar(bool),
    Skill,
    Back,
    Skip,
    Next,
}

pub(super) struct Setup {
    original: Settings,
    themes: Vec<(&'static str, String, Theme)>,
    theme: usize,
    sidebar: bool,
    agents: Vec<Provider>,
    installed: bool,
    install: bool,
    second: bool,
}

impl Setup {
    fn new(desk: &Workspace) -> Self {
        let original = desk.settings.clone();
        let mut themes: Vec<_> = PRESETS
            .iter()
            .filter(|p| matches!(p.id, "acid" | "tide" | "dusk" | "linen"))
            .filter_map(|p| Some((p.name, p.id.to_owned(), p.palette?)))
            .collect();
        let theme = themes
            .iter()
            .position(|t| t.1 == original.theme)
            .unwrap_or_else(|| {
                themes.push(("Current", original.theme.clone(), desk.theme));
                themes.len() - 1
            });
        let agents = Provider::installed();
        let installed = skill::is_installed();
        Self {
            original,
            themes,
            theme,
            sidebar: desk.sidebar,
            install: !installed && !agents.is_empty(),
            agents,
            installed,
            second: false,
        }
    }

    fn apply(&self) -> Settings {
        let mut next = self.original.clone();
        next.theme.clone_from(&self.themes[self.theme].1);
        next.vertical_tabs = self.sidebar;
        next
    }
}

impl View {
    pub(super) fn open_welcome(&mut self, desk: &Workspace) {
        self.show_menu(Menu::Welcome, desk);
        self.welcome = Some(Setup::new(desk));
    }

    pub(super) fn welcome_palette(&self) -> Option<Theme> {
        let setup = self.welcome.as_ref()?;
        Some(setup.themes[setup.theme].2)
    }

    pub(super) fn welcome_key(&mut self, key: &Keystroke, cx: &mut Context<Workspace>) {
        let Some(s) = self.welcome.as_ref() else {
            return;
        };
        let hit = match key.key.as_str() {
            "escape" => Hit::Skip,
            "enter" => Hit::Next,
            "backspace" | "left" if s.second => Hit::Back,
            "space" if s.second => Hit::Skill,
            "space" | "tab" if !s.second => Hit::Sidebar(!s.sidebar),
            "left" | "right" if !s.second => {
                let count = s.themes.len();
                let step = if key.key == "left" { count - 1 } else { 1 };
                Hit::Theme((s.theme + step) % count)
            }
            _ => return,
        };
        self.welcome_click(hit, cx);
    }

    pub(super) fn welcome_click(&mut self, hit: Hit, cx: &mut Context<Workspace>) {
        let Some(s) = self.welcome.as_mut() else {
            return;
        };
        self.save_error = None;
        match hit {
            Hit::Theme(i) => s.theme = i,
            Hit::Sidebar(side) => s.sidebar = side,
            Hit::Skill if !s.installed => s.install = !s.install,
            Hit::Skill => {}
            Hit::Back => s.second = false,
            Hit::Next if !s.second => {
                self.repeats.mute();
                s.second = true;
            }
            Hit::Skip | Hit::Next => {
                let skip = hit == Hit::Skip;
                let install = !skip && s.install;
                let original = s.original.clone();
                let next = s.apply();
                let sidebar = next.vertical_tabs;
                self.save_edit(
                    move || {
                        if install {
                            skill::install()?;
                        }
                        if !skip {
                            next.save(&original)?;
                        }
                        // Failure to remember dismissal must never lock the user out.
                        if let Err(error) = crate::sessions::welcome_marker()
                            .and_then(|path| crate::settings::atomic_write(&path, "done\n", None))
                        {
                            eprintln!("Could not remember welcome choice: {error}");
                        }
                        Ok(())
                    },
                    move |view, desk, cx| {
                        desk.welcome = false;
                        if !skip {
                            desk.sidebar = sidebar;
                        }
                        view.hide_menu(desk);
                        if install {
                            view.flash("Acid skill installed for new agent sessions", cx);
                        }
                    },
                    cx,
                );
            }
        }
    }

    pub(super) fn draw_welcome(&mut self, desk: &Workspace, p: &mut Paint) {
        let Some(s) = self.welcome.as_ref() else {
            return;
        };
        let t = p.theme;
        let area = self.size.inset(8.);
        let r = area.center(508., 408.).clamp_inside(area).rounded();
        let compact = r.h < 350.;
        let pad = if r.w < 420. { 14. } else { 26. };
        let line = |y, h| Rect::new(r.x + pad, r.y + y, r.w - 2. * pad, h);
        let head = if compact { 38. } else { 72. };
        let foot = if compact { 42. } else { 60. };
        let body = line(head, r.h - head - foot);
        let second = s.second;
        let install = s.install;
        let mut hits = vec![];
        p.alpha = 0.6;
        p.round(self.size, 0., t.base());
        p.alpha = 1.;
        p.surface(r);
        let header = line(0., head);
        let logo = Rect {
            w: if compact { 22. } else { 32. },
            ..header
        };
        p.icon(Icon::Acid, logo, logo.w, t.accent);
        let title = if second {
            "Agent setup"
        } else {
            "Welcome to Acid"
        };
        p.text(
            Rect::new(logo.right() + 12., header.y, header.w - logo.w - 62., head),
            title,
            if compact || r.w < 390. { 16. } else { 21. },
            W::SEMIBOLD,
            t.text(),
        );
        p.note_end(
            header,
            if second { "2 of 2" } else { "1 of 2" },
            t.dim(false),
        );
        if second {
            let info = line(head, 22.);
            let count = s.agents.len();
            let text = match count {
                0 => "No local agents found".to_owned(),
                1 => "1 local agent found".to_owned(),
                n => format!("{n} local agents found"),
            };
            p.title(info, &text, t.text());
            if !compact {
                for (i, &agent) in s.agents.iter().enumerate() {
                    let slot = Rect::new(
                        info.x + (i % 2) as f32 * info.w * 0.5,
                        info.bottom() + 4. + (i / 2) as f32 * 22.,
                        info.w * 0.5,
                        22.,
                    );
                    let text = p.leading_icon(slot, agents::sign(agent), agents::tint(agent, t));
                    p.body(text, agent.label(), t.dim(true));
                }
                if count == 0 {
                    p.note(
                        info.offset(0., 30.),
                        "You can install a coding CLI later.",
                        t.dim(false),
                    );
                }
            }
            let toggle = if compact {
                line(head + 22., 32.)
            } else {
                line(head + 114., 34.)
            };
            let mark = Rect::new(toggle.x, toggle.cy() - 8., 16., 16.);
            let checked = s.installed || install;
            if checked {
                p.round(mark, 4., t.accent);
                p.icon(
                    Icon::Check,
                    mark,
                    14.,
                    if crate::theme::dark(t.accent) {
                        0xffffff
                    } else {
                        0x111510
                    },
                );
            } else {
                p.panel(mark, 4., t.base(), Some(t.dim(false)));
            }
            let label = if s.installed {
                "Acid skill installed"
            } else if r.w < 400. {
                "Install the Acid skill"
            } else {
                "Install the Acid skill for all local agents"
            };
            let width = if s.installed {
                toggle.w
            } else {
                p.note_end(toggle, "Space", t.dim(false))
            };
            p.title(
                Rect::new(toggle.x + 26., toggle.y, width - 26., toggle.h),
                label,
                t.text(),
            );
            if !s.installed {
                hits.push((Hit::Skill, toggle));
                if self.hover == Some(Target::Welcome(Hit::Skill)) {
                    p.hovered(toggle.inset(-4.));
                }
            }
            let note = Rect::new(toggle.x, toggle.bottom(), toggle.w, 18.);
            if let Some(error) = &self.save_error {
                p.identifier(note, error, parts::NOTE, W::NORMAL, t.ansi[1]);
                if body.bottom() >= note.bottom() + 20. {
                    p.note(
                        note.offset(0., 20.),
                        if install {
                            "Uncheck the skill to continue, or skip setup."
                        } else {
                            "Go back to change settings or skip setup."
                        },
                        t.dim(true),
                    );
                }
            } else {
                p.note(
                    note,
                    if r.w < 360. {
                        "Agents can read panes and share tasks."
                    } else {
                        "Teaches agents to read panes and coordinate tasks."
                    },
                    t.dim(true),
                );
                if body.bottom() >= note.bottom() + 20. {
                    p.note(
                        note.offset(0., 20.),
                        "Uses the shared and Claude skill folders.",
                        t.dim(false),
                    );
                }
            }
            if body.h >= 260. {
                p.rule(body.x, body.bottom() - 66., body.w);
                for (i, (icon, label, action)) in [
                    (Icon::Agents, "Agents and teams", Action::Agents),
                    (Icon::Inbox, "Activity inbox", Action::Inbox),
                ]
                .into_iter()
                .enumerate()
                {
                    let hint = line(r.h - foot - 58. + i as f32 * 25., 24.);
                    let text = p.leading_icon(hint, icon, t.dim(true));
                    let w = p.note_end(text, &desk.bindings.label(action), t.dim(true));
                    p.body(Rect { w, ..text }, label, t.text());
                }
            }
        } else {
            if !compact {
                let copy = if r.w > 438. {
                    "Run terminals and coding agents side by side."
                } else {
                    "Your terminals and agents, together."
                };
                p.body(line(head, 20.), copy, t.dim(true));
            }
            let y = if compact { head + 4. } else { head + 44. };
            let h = if compact { 32. } else { 86. };
            let gap = if compact || r.w < 400. { 4. } else { 10. };
            let width = (body.w + gap) / s.themes.len() as f32 - gap;
            for (i, (name, _, palette)) in s.themes.iter().enumerate() {
                let card =
                    Rect::new(body.x + i as f32 * (width + gap), r.y + y, width, h).rounded();
                let hit = Hit::Theme(i);
                let selected = s.theme == i;
                let hot = self.hover == Some(Target::Welcome(hit));
                p.panel(
                    card,
                    8.,
                    palette.background,
                    Some(if selected {
                        t.accent
                    } else if hot {
                        t.dim(false)
                    } else {
                        t.ink(0.2)
                    }),
                );
                if !compact {
                    let sample = Rect::new(card.x, card.y + 9., card.w, 40.);
                    p.icon(Icon::Terminal, sample, 24., palette.accent);
                }
                let label = if compact {
                    card
                } else {
                    Rect::new(card.x, card.bottom() - 34., card.w, 28.)
                };
                let size = if card.w < 58. { 12. } else { 13. };
                p.centered(label, name, size, W::MEDIUM, palette.text());
                hits.push((hit, card));
            }
            let tabs = line(y + h + if compact { 6. } else { 18. }, 32.);
            p.title(tabs, "Tabs", t.text());
            for (i, (icon, name)) in [(Icon::Rows, "Top"), (Icon::Sidebar, "Left")]
                .into_iter()
                .enumerate()
            {
                let side = i == 1;
                let hit = Hit::Sidebar(side);
                let slot = Rect::new(tabs.right() - 160. + 80. * i as f32, tabs.y, 80., tabs.h);
                if side == s.sidebar {
                    p.selected(slot);
                } else if self.hover == Some(Target::Welcome(hit)) {
                    p.hovered(slot);
                }
                let label = p.leading_icon(
                    Rect::new(slot.x + 12., slot.y, slot.w - 12., slot.h),
                    icon,
                    if side == s.sidebar {
                        t.accent
                    } else {
                        t.dim(true)
                    },
                );
                p.body(label, name, t.text());
                hits.push((hit, slot));
            }
            if body.bottom() >= tabs.bottom() + 38. {
                let hints = line(r.h - foot - 42., 32.);
                if !compact && body.h >= 260. {
                    p.rule(body.x, body.bottom() - 54., body.w);
                }
                p.note(hints, "← →   Change theme", t.dim(true));
                p.note_end(hints, "Tab   Move tabs", t.dim(true));
            }
        }
        self.hit(Target::Menu, self.size);
        for (hit, bounds) in hits {
            self.hit(Target::Welcome(hit), bounds);
        }
        let footer = line(r.h - foot, foot);
        p.rule(r.x + 1., footer.y, r.w - 2.);
        let label = if self.saving_slowly() {
            "Saving…"
        } else if !second {
            "Continue"
        } else if install && r.w < 360. {
            "Install"
        } else if install {
            "Install & finish"
        } else {
            "Finish"
        };
        let end = self.button(
            p,
            footer,
            label,
            Target::Welcome(Hit::Next),
            parts::Tone::Main,
        );
        if second {
            self.button(
                p,
                Rect {
                    w: end - footer.x,
                    ..footer
                },
                "Back",
                Target::Welcome(Hit::Back),
                parts::Tone::Plain,
            );
        }
        self.button(
            p,
            Rect { w: 56., ..footer },
            "Skip",
            Target::Welcome(Hit::Skip),
            parts::Tone::Plain,
        );
    }
}
