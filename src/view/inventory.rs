//! The selected pane supplies the project and host. Browsing another provider
//! never changes which terminal gets input when this panel closes.
use super::{
    parts::{FIELD, GUTTER, INSET, NOTE, TEXT, Tone},
    *,
};
use crate::{agents::Provider, icons::Icon, motion::Pose};
use backend::inventory::{Change, Entry, Report, Scope};
use gpui::{ClipboardItem, FontWeight as W};

const ROW: f32 = 44.;
const TOP: f32 = 3. * FIELD;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Provider(Provider),
    Servers(bool),
    Row(usize),
    Refresh,
    Copy,
    Toggle,
    Install,
    Apply,
    Cancel,
    Close,
}

#[derive(Default)]
pub(super) struct Inventory {
    pane: Id,
    providers: Vec<Provider>,
    provider: Option<Provider>,
    servers: bool,
    report: Option<Report>,
    request: Option<Change>,
    task: Option<Task<()>>,
    confirm: Option<(String, Change)>,
    notice: Option<String>,
    error: Option<String>,
    saving: bool,
}

impl Inventory {
    pub(super) fn locked(&self) -> bool {
        self.saving || self.confirm.is_some()
    }

    fn rows(&self, query: &str) -> Vec<&Entry> {
        Self::filtered(self.report.as_ref(), self.servers, query)
    }

    fn filtered<'a>(report: Option<&'a Report>, servers: bool, query: &str) -> Vec<&'a Entry> {
        let Some(report) = report else { return vec![] };
        let list = if servers {
            &report.servers
        } else {
            &report.skills
        };
        let query = query.trim().to_lowercase();
        list.iter()
            .filter(|e| {
                query.is_empty()
                    || [
                        &e.name[..],
                        &e.detail,
                        &e.source,
                        e.scope.label(),
                        if e.disabled { "disabled" } else { "" },
                    ]
                    .into_iter()
                    .any(|s| s.to_lowercase().contains(&query))
            })
            .collect()
    }
}

impl View {
    pub(super) fn open_inventory(&mut self, id: Id, preferred: Option<Provider>, desk: &Workspace) {
        self.show_menu(Menu::Inventory, desk);
        let mut providers = desk.providers();
        let active = desk
            .terms
            .get(&id)
            .and_then(|term| term.cli)
            .or_else(|| desk.member(id).map(|m| m.provider));
        let provider = preferred
            .or(active)
            .or_else(|| providers.first().copied())
            .unwrap_or(Provider::Codex);
        if providers.is_empty() {
            providers = Provider::ALL.to_vec();
        }
        if !providers.contains(&provider) {
            providers.insert(0, provider);
        }
        self.inventory = Inventory {
            pane: id,
            providers,
            provider: Some(provider),
            request: Some(Change::Refresh),
            ..Default::default()
        };
    }

    pub(super) fn schedule_inventory(&mut self, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Inventory) {
            self.inventory = Inventory::default();
            return;
        }
        let Some(request) = self.inventory.request.take() else {
            return;
        };
        let Some(provider) = self.inventory.provider else {
            return;
        };
        let notice = match request {
            Change::Refresh => None,
            Change::InstallSkill => Some("Skill installed for new agents"),
            Change::Set { .. } => Some("Saved for new Codex sessions"),
        };
        let desk = self.workspace.read(cx);
        let load = desk.inventory_task(self.inventory.pane, provider, request);
        self.inventory.error = None;
        self.inventory.notice = None;
        self.inventory.task = Some(cx.spawn(async move |weak, cx| {
            let result = smol::unblock(load).await;
            let _ = weak.update(cx, |v, cx| {
                let ui = &mut v.inventory;
                ui.saving = false;
                ui.task = None;
                match result {
                    Ok(report) => {
                        v.workspace
                            .update(cx, |desk, _| desk.update_skill_status(report.installed));
                        ui.report = Some(report);
                        ui.notice = notice.map(String::from);
                    }
                    Err(error) => ui.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn inventory_click(
        &mut self,
        hit: Hit,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        if self.inventory.saving {
            return;
        }
        if self.inventory.confirm.is_some() && !matches!(hit, Hit::Cancel | Hit::Apply | Hit::Close)
        {
            return;
        }
        if matches!(hit, Hit::Install | Hit::Toggle) {
            if self.inventory.task.is_some() || self.inventory.request.is_some() {
                return;
            }
            self.cancel_field_paste();
        }
        self.inventory.notice = None;
        match hit {
            Hit::Close => self.hide_menu(desk),
            Hit::Provider(_) | Hit::Servers(_) => {
                self.cancel_field_paste();
                self.choice = 0;
                self.edit = Default::default();
                self.menu_scroll = Default::default();
                if let Hit::Servers(servers) = hit {
                    self.inventory.servers = servers;
                } else if let Hit::Provider(provider) = hit {
                    self.inventory.provider = Some(provider);
                    self.inventory.report = None;
                    self.inventory.request = Some(Change::Refresh);
                }
            }
            Hit::Row(i) => self.choice = i,
            Hit::Refresh => self.inventory.request = Some(Change::Refresh),
            Hit::Cancel => self.inventory.confirm = None,
            Hit::Apply => {
                if let Some((_, change)) = self.inventory.confirm.take() {
                    self.inventory.request = Some(change);
                    self.inventory.saving = true;
                }
            }
            Hit::Install => {
                self.inventory.confirm = Some((
                    "Install the Acid skill for Claude Code and shared agents on this host?".into(),
                    Change::InstallSkill,
                ))
            }
            Hit::Toggle | Hit::Copy => {
                let rows = self.inventory.rows(self.edit.value());
                let Some(item) = rows.get(self.choice) else {
                    return;
                };
                if hit == Hit::Copy && !item.source.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(item.source.clone()));
                    self.inventory.notice = Some("Path copied".into());
                } else if hit == Hit::Toggle
                    && let Some(target) = item.toggle.clone()
                {
                    let action = if item.disabled { "Enable" } else { "Disable" };
                    let question = format!(
                        "{action} “{}” in this host’s Codex user settings?",
                        item.name
                    );
                    let revision = self.inventory.report.as_ref().and_then(|r| r.revision);
                    self.inventory.confirm = Some((
                        question,
                        Change::Set {
                            target,
                            enabled: item.disabled,
                            revision,
                        },
                    ));
                }
            }
        }
        cx.notify();
    }

    pub(super) fn inventory_key(
        &mut self,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let key = k.key.as_str();
        let ctrl = k.modifiers.control;
        let hit = if self.inventory.confirm.is_some() {
            match key {
                "escape" => Hit::Cancel,
                "enter" => Hit::Apply,
                _ => return,
            }
        } else if self.inventory.saving {
            return;
        } else {
            match key {
                "escape" => Hit::Close,
                "g" if ctrl => Hit::Close,
                "r" if ctrl => Hit::Refresh,
                "e" if ctrl => Hit::Toggle,
                "enter" => Hit::Copy,
                "tab" => Hit::Servers(!self.inventory.servers),
                "left" | "right" if k.modifiers.alt || self.edit.value().is_empty() => {
                    let list = &self.inventory.providers;
                    let pos = list
                        .iter()
                        .position(|p| Some(*p) == self.inventory.provider)
                        .unwrap_or(0);
                    let offset = if key == "left" { list.len() - 1 } else { 1 };
                    Hit::Provider(list[(pos + offset) % list.len()])
                }
                "home" if self.edit.value().is_empty() => Hit::Row(0),
                "end" if self.edit.value().is_empty() => {
                    Hit::Row(self.inventory.rows("").len().saturating_sub(1))
                }
                _ => {
                    if let Some(step) = menu::Step::from_key(k) {
                        let count = self.inventory.rows(self.edit.value()).len();
                        step.apply(&mut self.choice, count);
                    } else {
                        self.edit.edit(k, cx);
                        self.choice = 0;
                        self.menu_scroll = Default::default();
                    }
                    self.inventory.notice = None;
                    return;
                }
            }
        };
        self.inventory_click(hit, desk, cx);
    }

    pub(super) fn draw_inventory(&mut self, desk: &Workspace, p: &mut Paint) {
        let area = self.size.inset(6.);
        let target = area.center(754., 512.).clamp_inside(area);
        let pose = self.motion.animate(
            Key::Menu,
            Pose::new(target.offset(0., -6.), 0., 1.),
            Pose::new(target, 1., 1.),
            155.,
        );
        let r = pose.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.alpha = pose.alpha;
        p.surface(r);
        p.clip(r, |p| self.inventory_content(r, desk, p));
        p.alpha = 1.;
    }

    fn inventory_content(&mut self, r: Rect, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let Some(provider) = self.inventory.provider else {
            return;
        };
        let servers = self.inventory.servers;
        let pane = self.inventory.pane;
        let pad = Rect::new(r.x + INSET, r.y, r.w - 2. * INSET, FIELD);
        let title = if r.w < 460. {
            "Skills & MCP"
        } else {
            "Skills & MCP servers"
        };
        let w = p.title(pad, title, t.text());
        let close = Rect::new(r.right() - 36., r.y + 5., 30., 30.);
        self.icon_button(p, close, Icon::Close, Target::Inventory(Hit::Close));
        let host = desk.far().map_or("Local", |f| f.link.place().label());
        let project = self
            .inventory
            .report
            .as_ref()
            .map(|v| v.project.as_str())
            .unwrap_or("");
        let project = project.rsplit('/').next().unwrap_or("");
        let label = desk
            .member(pane)
            .filter(|m| m.provider == provider)
            .map(|m| format!("{}  ·  ", m.title))
            .unwrap_or_default();
        let about = if project.is_empty() {
            host.to_owned()
        } else {
            format!("{label}{host}  /  {project}")
        };
        let avail = close.x - pad.x - w - 26.;
        if avail > 40. {
            let width = avail.min(p.measure(&about, NOTE, W::NORMAL).ceil() + 1.);
            p.identifier(
                Rect::new(close.x - width - 8., r.y, width, FIELD),
                &about,
                NOTE,
                W::NORMAL,
                t.dim(false),
            );
        }
        p.rule(r.x + 1., pad.bottom(), r.w - 2.);
        let providers = self.inventory.providers.clone();
        let each = pad.w / providers.len() as f32;
        let compact = each < 94.;
        let mut x = pad.x - 5.;
        for agent in providers {
            let label = agent.label();
            let width = if compact {
                each
            } else {
                (p.measure(label, TEXT, W::NORMAL).ceil() + 44.).min(each)
            };
            let slot = Rect::new(x, pad.bottom() + 6., width - 3., 28.);
            let hit = Target::Inventory(Hit::Provider(agent));
            self.hit(hit, slot);
            let active = agent == provider;
            if active {
                p.selected(slot);
            } else if self.hover == Some(hit) {
                p.hovered(slot);
            }
            let icon = Rect::new(
                if compact { slot.cx() - 8. } else { slot.x + 8. },
                slot.y,
                16.,
                slot.h,
            );
            p.icon(agents::sign(agent), icon, 16., agents::tint(agent, t));
            if !compact {
                p.body(
                    Rect::new(icon.right() + 6., slot.y, slot.w - 34., slot.h),
                    label,
                    if active { t.text() } else { t.dim(false) },
                );
            }
            x += width;
        }
        p.rule(r.x + 1., r.y + 2. * FIELD, r.w - 2.);
        let top = pad.offset(0., 2. * FIELD);
        let report = self.inventory.report.take();
        let (skills, mcps) = report
            .as_ref()
            .map_or((0, 0), |a| (a.skills.len(), a.servers.len()));
        let labels = if r.w < 500. {
            [format!("Skills  {skills}"), format!("MCP  {mcps}")]
        } else {
            [format!("Skills  {skills}"), format!("MCP servers  {mcps}")]
        };
        let items = [
            (&labels[0][..], Target::Inventory(Hit::Servers(false))),
            (&labels[1][..], Target::Inventory(Hit::Servers(true))),
        ];
        let slot = Rect::new(
            top.x - 5.,
            top.y + 7.,
            p.values_width(&items).min(top.w * 0.62),
            26.,
        );
        self.values(p, slot, &items, usize::from(servers), Key::Segment(107), r);
        let field = Rect::new(
            slot.right() + 14.,
            top.y + 6.,
            top.right() - slot.right() - 14.,
            28.,
        );
        p.field(field);
        p.icon(
            Icon::Search,
            Rect::new(field.x + 7., field.y, 16., field.h),
            14.,
            t.dim(false),
        );
        let input = Rect::new(field.x + 28., field.y, field.w - 34., field.h);
        let hint = if servers {
            "Filter servers…"
        } else {
            "Filter skills…"
        };
        if input.w > 0. {
            let active = !self.inventory.locked();
            let field = self.edit.paint_field(p, input, hint, active);
            self.ime.field = active.then_some(field);
        }
        let foot = Rect::new(r.x, r.bottom() - FIELD, r.w, FIELD);
        p.rule(r.x + 1., r.y + TOP, r.w - 2.);
        p.rule(r.x + 1., foot.y, r.w - 2.);
        let body = Rect::new(r.x, r.y + TOP + 1., r.w, (r.h - TOP - FIELD - 1.).max(0.));
        let rows = Inventory::filtered(report.as_ref(), servers, self.edit.value());
        let loading = self.inventory.task.is_some();
        if rows.is_empty() {
            let message = if loading {
                "Reading agent settings…".to_owned()
            } else if report.is_none() {
                "Couldn’t read this agent’s settings".into()
            } else if !self.edit.value().is_empty() {
                "No matches for this filter".into()
            } else if servers {
                format!("No MCP servers found for {}", provider.label())
            } else {
                format!("No skills found for {}", provider.label())
            };
            p.centered(body, &message, TEXT, W::NORMAL, t.dim(false));
        } else {
            self.inventory_list(p, body, &rows);
        }
        self.inventory.report = report;
        let line = Rect::new(foot.x + INSET, foot.y, foot.w - INSET - 6., foot.h);
        if let Some((question, _)) = &self.inventory.confirm {
            let question = question.clone();
            let end = self.button(
                p,
                line,
                "Confirm",
                Target::Inventory(Hit::Apply),
                Tone::Main,
            );
            let end = self.button(
                p,
                Rect {
                    w: end - line.x,
                    ..line
                },
                "Cancel",
                Target::Inventory(Hit::Cancel),
                Tone::Plain,
            );
            p.body(
                Rect {
                    w: end - line.x - 4.,
                    ..line
                },
                &question,
                t.text(),
            );
            return;
        }
        let end = self.button(
            p,
            line,
            "Refresh",
            Target::Inventory(Hit::Refresh),
            Tone::Plain,
        );
        let left = Rect {
            w: end - line.x - 8.,
            ..line
        };
        let can_install = !servers && self.inventory.report.as_ref().is_some_and(|a| !a.installed);
        let end = if can_install && left.w > 220. {
            self.button(
                p,
                left,
                "Install Acid skill",
                Target::Inventory(Hit::Install),
                Tone::Plain,
            )
        } else {
            end
        };
        let hint = if compact {
            provider.label()
        } else if servers {
            "Configured servers  ·  Connection status stays in the CLI"
        } else {
            "Tab   Switch list      ← →   Change agent      Enter   Copy path"
        };
        let warning = self
            .inventory
            .report
            .as_ref()
            .and_then(|a| a.warnings.first());
        let message = self
            .inventory
            .error
            .as_ref()
            .or(self.inventory.notice.as_ref())
            .or(warning);
        let color = if self.inventory.error.is_some() || warning.is_some() {
            t.ansi[3]
        } else {
            t.dim(false)
        };
        let text = if self.inventory.saving {
            "Saving…"
        } else {
            message.map_or(hint, String::as_str)
        };
        p.note(
            Rect {
                w: end - line.x - 6.,
                ..line
            },
            text,
            color,
        );
    }

    fn inventory_list(&mut self, p: &mut Paint, r: Rect, rows: &[&Entry]) {
        let t = p.theme;
        self.choice = self.choice.min(rows.len() - 1);
        let stacked = r.w < 540. && (r.h > 178. || r.w < 376.);
        let list = if stacked {
            Rect {
                h: (r.h * 0.48).floor().min((r.h - 106.).max(36.)),
                ..r
            }
        } else {
            Rect {
                w: (r.w * 0.42).floor(),
                ..r
            }
        };
        let details = if stacked {
            p.rule(r.x + 1., list.bottom(), r.w - 2.);
            Rect::new(r.x, list.bottom(), r.w, r.bottom() - list.bottom())
        } else {
            p.tint(Rect::new(list.right(), list.y, 1., list.h), 0., parts::EDGE);
            Rect::new(list.right() + 1., r.y, r.right() - list.right() - 1., r.h)
        };
        let list = list.inset(GUTTER);
        let height = if list.h < 150. { 28. } else { ROW };
        let visible = (list.h / height).floor().max(1.) as usize;
        let first = self.menu_scroll.reveal(self.choice, rows.len(), visible);
        let row = (list.h / visible as f32).min(height + 5.);
        for (i, entry) in rows.iter().enumerate().skip(first).take(visible) {
            let slot = Rect::new(list.x, list.y + row * (i - first) as f32, list.w, row).rounded();
            let active = i == self.choice;
            let hit = Target::Inventory(Hit::Row(i));
            self.hit(hit, slot);
            if active {
                p.selected(slot);
            } else if self.hover == Some(hit) {
                p.hovered(slot);
            }
            let icon = if self.inventory.servers {
                Icon::Plug
            } else {
                Icon::Book
            };
            let color = if active { t.accent } else { t.dim(false) };
            p.icon(
                icon,
                Rect::new(slot.x + 9., slot.y, 16., slot.h),
                15.,
                color,
            );
            let label = Rect::new(
                slot.x + 33.,
                slot.cy() - if height == ROW { 19. } else { 10. },
                slot.w - 43.,
                20.,
            );
            p.identifier(
                label,
                &entry.name,
                TEXT,
                W::MEDIUM,
                if entry.disabled {
                    t.dim(false)
                } else {
                    t.text()
                },
            );
            if height == ROW {
                let sub = label.offset(0., 18.);
                let w = if entry.disabled {
                    p.note_end(sub, "Disabled", t.dim(false))
                } else {
                    sub.w
                };
                p.note(Rect { w, ..sub }, entry.scope.label(), t.dim(active));
            }
        }
        self.menu_scroll.draw_thumb(p, list, row);
        let entry = rows[self.choice];
        p.clip(details, |p| {
            self.inventory_detail(p, details.inset(INSET), entry)
        });
    }

    fn inventory_detail(&mut self, p: &mut Paint, r: Rect, entry: &Entry) {
        let t = p.theme;
        let compact = r.h < 190.;
        let header = Rect::new(r.x, r.y, r.w, 22.);
        if r.h < 21. || r.w < 26. {
            return;
        }
        let status = if entry.disabled {
            "Disabled"
        } else if entry.scope == Scope::Session {
            "Joined"
        } else if entry.scope == Scope::Plugin {
            "On disk"
        } else if self.inventory.servers {
            "Configured"
        } else {
            "Installed"
        };
        let right = p.note_end(
            header,
            status,
            if entry.disabled { t.ansi[3] } else { t.accent },
        );
        p.identifier(
            Rect { w: right, ..header },
            &entry.name,
            15.,
            W::MEDIUM,
            t.text(),
        );
        if r.h < 51. {
            return;
        }
        let footer = Rect::new(r.x - 5., r.bottom() - 28., r.w + 10., 28.);
        let mut end = footer.right();
        if entry.toggle.is_some() {
            end = self.button(
                p,
                footer,
                if entry.disabled {
                    "Enable…"
                } else {
                    "Disable…"
                },
                Target::Inventory(Hit::Toggle),
                Tone::Plain,
            );
        }
        if !entry.source.is_empty() {
            self.button(
                p,
                Rect {
                    w: end - footer.x,
                    ..footer
                },
                "Copy path",
                Target::Inventory(Hit::Copy),
                Tone::Plain,
            );
        }
        if r.h < 74. {
            return;
        }
        let source_y = if compact {
            footer.y - 23.
        } else {
            footer.y - 50.
        };
        if !compact {
            p.rule(r.x, source_y - 12., r.w);
            p.note(
                Rect::new(r.x, source_y, r.w, 18.),
                &format!("{} source", entry.scope.label()),
                t.dim(false),
            );
        }
        let source = if entry.scope == Scope::Session {
            "Provided by Acid"
        } else {
            &entry.source
        };
        p.identifier(
            Rect::new(r.x, source_y + if compact { 0. } else { 19. }, r.w, 20.),
            source,
            NOTE,
            W::NORMAL,
            t.text(),
        );
        let mut y = header.bottom() + if compact { 4. } else { 13. };
        let mut text = if entry.detail.is_empty() {
            "No description provided"
        } else {
            entry.detail.as_str()
        };
        let bottom = source_y - if compact { 0. } else { 18. };
        while y + 19. <= bottom && !text.is_empty() {
            let (line, rest) = if y + 38. <= bottom {
                p.wrap_once(text, r.w, TEXT, W::NORMAL)
                    .unwrap_or((text, ""))
            } else {
                (text, "")
            };
            p.body(Rect::new(r.x, y, r.w, 19.), line, t.secondary(0.9));
            text = rest;
            y += 19.;
        }
    }
}
