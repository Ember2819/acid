//! Live inbox across sessions. A slow or unavailable machine cannot delay
//! local updates or hide reports from a different computer.
use super::*;
use crate::icons::Icon;
use backend::{
    hub::{self, Action as Mode, Board, Machine},
    remote::{link::Place, tailnet},
    session::automation::Status,
};
use gpui::FontWeight as W;
use parts::{FIELD, GUTTER, INSET};
use std::collections::BTreeMap;
const ROW: f32 = 52.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Page(bool),
    ToggleIdle,
    Open(usize),
    Connect,
    Setup,
    Share,
    CopyInstall,
    Confirm,
    Remove(usize),
}

enum Change {
    Share(bool),
    CopyInstall,
    Device(Machine),
    Install(String),
}
impl Change {
    fn prompt(&self) -> (String, &'static str) {
        match self {
            Self::CopyInstall => unreachable!(),
            Self::Share(true) => (
                "Only devices you approve can open shells here.".into(),
                "Start sharing",
            ),
            Self::Share(false) => (
                "Disconnect tailnet clients and stop sharing?".into(),
                "Stop sharing",
            ),
            Self::Install(host) => (
                format!("Install or replace acid-server on {host}?"),
                "Install server",
            ),
            Self::Device(m) if m.action == Mode::Allow => (
                format!(
                    "Match {} on {} before granting shell access.",
                    m.code, m.name
                ),
                "Allow",
            ),
            Self::Device(m) => (format!("Remove shell access for {}?", m.name), "Revoke"),
        }
    }
    fn apply(self) -> anyhow::Result<String> {
        match self {
            Self::Share(on) => tailnet::share(on),
            Self::Device(m) => match m.action {
                Mode::Allow => {
                    tailnet::allow(&m.host, &m.code)?;
                    Ok(format!("{} can connect now", m.name))
                }
                Mode::Revoke => {
                    tailnet::revoke(&m.host)?;
                    Ok(format!("Removed access for {}", m.name))
                }
                _ => tailnet::pair(&m.host),
            },
            Self::Install(_) | Self::CopyInstall => unreachable!(),
        }
    }
}
#[derive(Default)]
pub(super) struct Hub {
    machines: bool,
    show_idle: bool,
    boards: BTreeMap<String, Result<Board, String>>,
    peers: Vec<Machine>,
    poll: Option<Task<()>>,
    search: Option<Task<()>>,
    error: Option<String>,
    seen: bool,
    confirm: Option<Change>,
    work: Option<Change>,
    busy: Option<Task<()>>,
    message: Option<String>,
    sharing: tailnet::Sharing,
    local: Option<String>,
    scanned: bool,
    navigated: bool,
    page_size: usize,
    labels: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    host: Option<String>,
    session: String,
    id: Option<Id>,
    saved: bool,
    title: String,
    detail: String,
    location: String,
    label: String,
    age: String,
    status: Status,
}

impl Hub {
    fn rows(&self, query: &str) -> Vec<Row> {
        self.inbox(query).0
    }

    /// Search always includes idle shells and recovery entries. Idle rows can
    /// never displace a question or failure when the board refreshes.
    fn inbox(&self, query: &str) -> (Vec<Row>, usize) {
        let mut idle = 0;
        let mut rows = vec![];
        let q = query.trim().to_lowercase();
        for (machine, result) in &self.boards {
            let Ok(board) = result else { continue };
            for s in &board.sessions {
                let host = if machine.is_empty() {
                    s.server.then(|| "local".to_string())
                } else {
                    Some(machine.clone())
                };
                let computer = match host.as_deref() {
                    None => "Desktop",
                    Some("local") => "Local server",
                    Some(host) => self.labels.get(host).map_or(host, String::as_str),
                };
                let path = format!("{computer}  ·  {}", s.name);
                if s.items.is_empty() {
                    rows.push(Row {
                        detail: computer.into(),
                        host,
                        session: s.name.clone(),
                        id: None,
                        saved: s.saved,
                        title: s.name.clone(),
                        location: path,
                        label: if s.saved { "Restore" } else { "Open" }.into(),
                        age: String::new(),
                        status: Status::Idle,
                    });
                    continue;
                }
                for item in &s.items {
                    if q.is_empty() && item.status == Status::Idle {
                        idle += 1;
                        if !self.show_idle {
                            continue;
                        }
                    }
                    let project = std::path::Path::new(&item.project)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy();
                    let has_task = !item.task.trim().is_empty() && item.task != item.title;
                    let title = if has_task { &item.task } else { &item.title }.clone();
                    let mut context = vec![];
                    if has_task {
                        context.push(item.title.as_str());
                    }
                    if !project.is_empty() && project != title {
                        context.push(project.as_ref());
                    }
                    if host.is_some() {
                        context.push(computer);
                    }
                    if context.is_empty() {
                        context.push(&s.name);
                    }
                    let detail = context.join("  ·  ");
                    let folder = if machine.is_empty() {
                        crate::terminal::short_path(std::path::Path::new(&item.project))
                    } else {
                        item.project.clone()
                    };
                    let location = format!(
                        "{path}  ·  {folder}  ·  #{}{}",
                        item.id,
                        if item.isolated { "  ·  Worktree" } else { "" }
                    );
                    let age = if item.status == Status::Idle {
                        String::new()
                    } else if item.seconds < 5 {
                        "Now".into()
                    } else {
                        crate::workspace::short_time(Duration::from_secs(item.seconds))
                    };
                    rows.push(Row {
                        host: host.clone(),
                        session: s.name.clone(),
                        id: Some(item.id),
                        saved: false,
                        title,
                        detail,
                        location,
                        label: item.label.clone(),
                        age,
                        status: item.status,
                    });
                }
            }
        }
        rows.retain(|r| {
            q.is_empty()
                || [&r.title, &r.detail, &r.label, &r.location]
                    .iter()
                    .any(|v| v.to_lowercase().contains(&q))
                || r.host
                    .as_ref()
                    .is_some_and(|h| h.to_lowercase().contains(&q))
        });
        rows.sort_by(|a, b| {
            (a.status.priority(), !a.saved, &a.host, &a.session, a.id).cmp(&(
                b.status.priority(),
                !b.saved,
                &b.host,
                &b.session,
                b.id,
            ))
        });
        (rows, idle)
    }
}

fn active_host(desk: &Workspace) -> Option<String> {
    desk.far().map(|f| match f.link.place() {
        Place::Here => "local".into(),
        Place::Ssh(host) | Place::Tailnet(host) => host.clone(),
    })
}

impl View {
    pub(super) fn open_hub(&mut self, machines: bool, desk: &Workspace) {
        self.show_menu(Menu::Hub, desk);
        self.hub = Hub {
            machines,
            ..Default::default()
        };
    }
    pub(super) fn schedule_hub(&mut self, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Hub) {
            self.hub = Hub::default();
            return;
        }
        if let Some(action) = self.hub.work.take() {
            self.hub.busy = Some(cx.spawn(async move |weak, cx| {
                let result = smol::unblock(move || match action {
                    Change::CopyInstall => tailnet::install_command()
                        .map(|(command, note)| (Some(command), note.to_owned())),
                    action => action.apply().map(|note| (None, note)),
                })
                .await;
                let _ = weak.update(cx, |v, cx| {
                    match result {
                        Ok((command, note)) => {
                            if let Some(command) = command {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(command));
                            }
                            v.hub.message = Some(note)
                        }
                        Err(e) => v.hub.error = Some(e.to_string()),
                    }
                    v.hub.busy = None;
                    v.hub.search = None;
                    cx.notify();
                });
            }));
        }
        if !self.hub.machines {
            self.hub.search = None;
        }
        if self.hub.machines && self.hub.search.is_none() {
            self.hub.search = Some(cx.spawn(async move |weak, cx| {
                loop {
                    let directory = smol::unblock(hub::discover).await;
                    if weak
                        .update(cx, |v, cx| {
                            let peers = directory.machines;
                            if v.hub.navigated
                                && let Some(old) = v.hub.peers.get(v.choice)
                                && let Some(index) = peers.iter().position(|m| {
                                    m.host == old.host
                                        && (m.action == old.action
                                            || matches!(
                                                m.action,
                                                Mode::Connect | Mode::Pair | Mode::Waiting
                                            ) && matches!(
                                                old.action,
                                                Mode::Connect | Mode::Pair | Mode::Waiting
                                            ))
                                })
                            {
                                v.choice = index;
                            }
                            if v.hub.peers.iter().any(|p| {
                                p.action == Mode::Waiting
                                    && peers
                                        .iter()
                                        .any(|m| m.host == p.host && m.action == Mode::Connect)
                            }) {
                                v.hub.message =
                                    Some("Approved. Select Connect to open the session.".into());
                            }
                            v.hub.peers = peers;
                            v.hub.local = directory.local;
                            v.hub.sharing = directory.sharing;
                            v.hub.scanned = true;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor().timer(Duration::from_secs(4)).await;
                }
            }));
        }
        if self.hub.poll.is_some() {
            return;
        }
        let active = active_host(self.workspace.read(cx));
        self.hub.poll = Some(cx.spawn(async move |weak, cx| {
            let mut names = hub::saved();
            if let Some(extra) = active.filter(|s| s != "local" && !names.contains(s)) {
                names.push(extra);
            }
            names.push(String::new());
            let jobs = names.into_iter().map(|name| {
                let mut cx = cx.clone();
                let weak = weak.clone();
                async move {
                    loop {
                        let host = name.clone();
                        let (result, label) = smol::unblock(move || {
                            let label = host
                                .starts_with("ts:")
                                .then(|| tailnet::label(&host))
                                .flatten();
                            (
                                if host.is_empty() {
                                    hub::local(true)
                                } else {
                                    hub::remote(&host)
                                },
                                label,
                            )
                        })
                        .await;
                        if weak
                            .update(&mut cx, |v, cx| {
                                let query = v.edit.value();
                                let selected = (!v.hub.machines && v.hub.navigated)
                                    .then(|| v.hub.rows(query).get(v.choice).cloned())
                                    .flatten();
                                if let Some(label) = label {
                                    v.hub.labels.insert(name.clone(), label);
                                }
                                v.hub
                                    .boards
                                    .insert(name.clone(), result.map_err(|e| e.to_string()));
                                v.hub.seen = true;
                                if let Some(prev) = selected
                                    && let Some(i) = v.hub.rows(query).iter().position(|r| {
                                        (&r.host, &r.session, r.id)
                                            == (&prev.host, &prev.session, prev.id)
                                    })
                                {
                                    v.choice = i;
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                        cx.background_executor()
                            .timer(Duration::from_secs(if name.is_empty() { 2 } else { 6 }))
                            .await;
                    }
                }
            });
            futures_util::future::join_all(jobs).await;
        }));
    }

    pub(super) fn hub_click(
        &mut self,
        hit: Hit,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        self.hub.error = None;
        self.hub.message = None;
        if self.hub.busy.is_some() || self.hub.work.is_some() {
            return;
        }
        let confirm = self.hub.confirm.take();
        match hit {
            Hit::CopyInstall => self.hub.work = Some(Change::CopyInstall),
            Hit::Confirm => {
                if let Some(Change::Install(host)) = confirm {
                    match crate::sessions::setup(&host) {
                        Ok(()) => self.hide_menu(desk),
                        Err(e) => self.hub.error = Some(e.to_string()),
                    }
                } else {
                    self.hub.work = confirm;
                }
            }
            Hit::Share if self.hub.sharing == tailnet::Sharing::Foreground => {
                self.hub.message =
                    Some("Stop the foreground listener with Ctrl C in its terminal.".into());
            }
            Hit::Share => {
                self.hub.confirm = Some(Change::Share(self.hub.sharing == tailnet::Sharing::Off))
            }
            Hit::Setup => {
                if !self.edit.ready() {
                    return;
                }
                let host = self
                    .edit
                    .value()
                    .split_whitespace()
                    .next()
                    .or_else(|| self.hub.peers.get(self.choice).map(|m| m.host.as_str()))
                    .unwrap_or("");
                if let Err(e) = hub::validate(host) {
                    self.hub.error = Some(e.to_string());
                    return;
                }
                if host.starts_with("ts:") {
                    self.hub.error = Some("Select Pair on a discovered machine".into());
                    return;
                }
                self.hub.confirm = Some(Change::Install(host.into()));
            }
            Hit::ToggleIdle => {
                self.hub.show_idle = !self.hub.show_idle;
                self.hub.navigated = false;
                self.choice = 0;
                self.menu_scroll = Default::default();
            }
            Hit::Page(machine) => {
                self.cancel_field_paste();
                self.hub.machines = machine;
                self.hub.navigated = false;
                self.choice = 0;
                self.edit = Default::default();
                self.menu_scroll = Default::default();
            }
            Hit::Remove(i) => {
                if let Some(m) = self.hub.peers.get(i)
                    && m.saved
                {
                    if let Err(e) = hub::save(&m.host, false) {
                        self.hub.error = Some(e.to_string());
                        return;
                    }
                    self.open_hub(true, desk);
                }
            }
            Hit::Connect | Hit::Open(_) if self.hub.machines => {
                if !self.edit.ready() {
                    return;
                }
                let input = self.edit.value().trim();
                let (typed, session) = input.split_once(' ').unwrap_or((input, "main"));
                let selected = match hit {
                    Hit::Open(i) => Some(i),
                    _ if input.is_empty() => Some(self.choice),
                    _ => self.hub.peers.iter().position(|m| {
                        m.host.starts_with("ts:")
                            && !matches!(m.action, Mode::Allow | Mode::Revoke)
                            && (typed == m.host || typed.strip_prefix("ts:") == Some(&m.name))
                    }),
                };
                let (host, name) = if let Some(i) = selected {
                    let Some(m) = self.hub.peers.get(i) else {
                        return;
                    };
                    self.choice = i;
                    self.hub.navigated = true;
                    match m.action {
                        Mode::Allow | Mode::Revoke => {
                            self.hub.confirm = Some(Change::Device(m.clone()));
                            return;
                        }
                        Mode::Pair => {
                            self.hub.work = Some(Change::Device(m.clone()));
                            return;
                        }
                        Mode::Waiting => {
                            self.hub.message =
                                Some(format!("Approve {} in Machines on {}", m.code, m.name));
                            return;
                        }
                        Mode::Connect => (
                            m.host.as_str(),
                            if hit == Hit::Connect { session } else { "main" },
                        ),
                    }
                } else {
                    if typed.starts_with("ts:") {
                        self.hub.error =
                            Some("Select an online tailnet server to pair or connect".into());
                        return;
                    }
                    (typed, session)
                };
                let name = name.trim();
                if let Err(e) = crate::launch::validate_name(name).and_then(|_| {
                    if host == "local" {
                        Ok(())
                    } else {
                        hub::save(host, true)
                    }
                }) {
                    self.hub.error = Some(e.to_string());
                    return;
                }
                desk.open_on(name.into(), Some(host.to_owned()), None, true, None, cx);
                self.hide_menu(desk);
            }
            Hit::Connect => {}
            Hit::Open(i) => {
                let Some(row) = self.hub.rows(self.edit.value()).get(i).cloned() else {
                    return;
                };
                self.hide_menu(desk);
                if !desk.ephemeral
                    && row.host == active_host(desk)
                    && row.session == desk.session_name()
                {
                    if let Some(id) = row.id.filter(|id| desk.terms.contains_key(id)) {
                        Self::bring_here(id, desk, cx);
                        self.change_tab(id, desk);
                    }
                } else {
                    desk.open_on(row.session, row.host, row.id, row.saved, None, cx);
                }
            }
        }
    }

    pub(super) fn hub_key(
        &mut self,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) {
        let machines = self.hub.machines;
        if self.hub.confirm.is_some() {
            if k.key == "enter" {
                self.hub_click(Hit::Confirm, desk, cx);
            } else {
                self.hub.confirm = None;
            }
            return;
        }
        let n = if machines {
            self.hub.peers.len()
        } else {
            self.hub.rows(self.edit.value()).len()
        }
        .max(1);
        if matches!(
            k.key.as_str(),
            "down" | "up" | "home" | "end" | "pageup" | "pagedown"
        ) {
            self.hub.navigated = true;
        }
        match k.key.as_str() {
            "i" if !machines && k.modifiers.control && self.edit.value().trim().is_empty() => {
                self.hub_click(Hit::ToggleIdle, desk, cx)
            }
            "h" if machines && k.modifiers.control => self.hub_click(Hit::Share, desk, cx),
            "home" if self.edit.value().is_empty() => self.choice = 0,
            "end" if self.edit.value().is_empty() => self.choice = n - 1,
            "pageup" => self.choice = self.choice.saturating_sub(self.hub.page_size),
            "pagedown" => self.choice = (self.choice + self.hub.page_size).min(n - 1),
            "escape" => self.hide_menu(desk),
            "tab" => self.hub_click(Hit::Page(!machines), desk, cx),
            "s" if machines && k.modifiers.control => self.hub_click(Hit::Setup, desk, cx),
            "down" => self.choice = (self.choice + 1) % n,
            "up" => self.choice = (self.choice + n - 1) % n,
            "enter" => self.hub_click(
                if machines && !self.edit.value().trim().is_empty() {
                    Hit::Connect
                } else {
                    Hit::Open(self.choice)
                },
                desk,
                cx,
            ),
            "delete" if machines && self.edit.value().is_empty() => {
                self.hub_click(Hit::Remove(self.choice), desk, cx)
            }
            _ => {
                self.edit.edit(k, cx);
                self.hub.navigated = false;
                self.choice = 0;
                self.hub.error = None;
            }
        }
    }

    pub(super) fn draw_hub(&mut self, p: &mut Paint) {
        let machines = self.hub.machines;
        let t = p.theme;
        let area = self.size.inset(8.);
        let (rows, idle) = if machines {
            (vec![], 0)
        } else {
            self.hub.inbox(self.edit.value())
        };
        let r = if machines {
            area.center(720., 544.)
        } else {
            // Keep search under the pointer as the result set changes.
            let height = 3. * FIELD + 2. * GUTTER + ROW * rows.len().clamp(2, 7) as f32;
            let y = self
                .drop(area)
                .min((area.bottom() - 3. * FIELD - 2. * GUTTER - 7. * ROW).max(area.y));
            Rect::new(area.cx() - 310., y, 620., height)
        }
        .clamp_inside(area)
        .rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.surface(r);
        let line = |y, h| Rect::new(r.x + INSET, y, r.w - 2. * INSET, h);
        let items = [
            ("Inbox", Target::Hub(Hit::Page(false))),
            ("Machines", Target::Hub(Hit::Page(true))),
        ];
        let slot = Rect::new(
            r.x + 6.,
            r.y + 7.,
            p.values_width(&items).min(r.w - 12.),
            26.,
        );
        self.values(p, slot, &items, usize::from(machines), Key::Segment(106), r);
        if idle > 0 {
            let action = if self.hub.show_idle {
                "Hide idle"
            } else {
                "Show idle"
            };
            self.button(
                p,
                line(r.y, FIELD),
                &format!("{action} ({idle})"),
                Target::Hub(Hit::ToggleIdle),
                parts::Tone::Plain,
            );
        }
        p.rule(r.x + 1., r.y + FIELD, r.w - 2.);
        let mut field = line(r.y + FIELD, FIELD);
        if machines {
            let managed = matches!(
                self.hub.sharing,
                tailnet::Sharing::Starting | tailnet::Sharing::Active
            );
            let toggle = self.hub.sharing != tailnet::Sharing::Foreground && self.hub.scanned;
            if r.w > 420. && toggle {
                let share = if managed {
                    "Stop sharing…"
                } else {
                    "Share this machine…"
                };
                self.button(
                    p,
                    line(r.y, FIELD),
                    share,
                    Target::Hub(Hit::Share),
                    parts::Tone::Plain,
                );
            }
            let mut here = field;
            if r.w <= 420. && toggle {
                here.w = self.button(
                    p,
                    here,
                    if managed { "Stop…" } else { "Share…" },
                    Target::Hub(Hit::Share),
                    parts::Tone::Plain,
                ) - here.x
                    - 4.;
            }
            let title = match &self.hub.local {
                Some(name) => format!("{}   ·   {}", name, self.hub.sharing.label()),
                None if !self.hub.scanned => "Looking for your devices…".into(),
                None => "Start Tailscale to find your machines".into(),
            };
            p.title(
                here,
                &title,
                if matches!(
                    self.hub.sharing,
                    tailnet::Sharing::Active | tailnet::Sharing::Foreground
                ) && self.hub.local.is_some()
                {
                    t.ansi[2]
                } else {
                    t.text()
                },
            );
            field.y += FIELD;
            p.rule(r.x + 1., field.y, r.w - 2.);
            if !self.edit.value().trim().is_empty() {
                field.w = self.button(
                    p,
                    field,
                    "Connect",
                    Target::Hub(Hit::Connect),
                    parts::Tone::Main,
                ) - field.x
                    - 8.;
            }
        }
        let hint = if machines {
            "Manual connection  ·  ts:device or SSH host, then optional session"
        } else {
            field = p.leading_icon(field, Icon::Search, t.dim(false));
            "Search all terminals…"
        };
        self.ime.field = Some(self.edit.draw(p, field, hint));
        let top = field.bottom();
        p.rule(r.x + 1., top, r.w - 2.);
        let list = Rect::new(
            r.x + GUTTER,
            top + GUTTER,
            r.w - 2. * GUTTER,
            r.bottom() - top - FIELD - GUTTER,
        );
        let count = if machines {
            self.hub.peers.len()
        } else {
            rows.len()
        };
        self.choice = self.choice.min(count.saturating_sub(1));
        let positions = (list.h / ROW) as usize;
        self.hub.page_size = positions.max(1);
        let start = self.menu_scroll.reveal(self.choice, count, positions);
        let empty = if machines {
            if !self.hub.scanned {
                "Finding Acid servers…"
            } else {
                "No servers online. Choose Share this machine on your other computer."
            }
        } else if self.hub.seen && self.edit.value().trim().is_empty() {
            "No new activity"
        } else if self.hub.seen {
            "No matching terminals"
        } else {
            "Checking sessions…"
        };
        if count == 0 && machines && self.hub.scanned && list.h > 130. && list.w > 360. {
            let mid = list.cy() - 44.;
            let center = |y| line(mid + y, 22.);
            p.centered(
                center(0.),
                "No other servers online",
                14.,
                gpui::FontWeight::MEDIUM,
                t.text(),
            );
            p.centered(
                center(26.),
                "On your other computer, open Machines",
                13.,
                gpui::FontWeight::NORMAL,
                t.dim(false),
            );
            p.centered(
                center(46.),
                "and choose Share this machine.",
                13.,
                gpui::FontWeight::NORMAL,
                t.dim(false),
            );
            p.centered(
                center(76.),
                "Or copy the install command below.",
                12.,
                gpui::FontWeight::NORMAL,
                t.dim(false),
            );
        } else if count == 0 && !machines {
            let label = list.center(list.w, 24.);
            if list.h >= 90. {
                p.icon(Icon::Inbox, label.offset(0., -16.), 22., t.dim(false));
                p.centered(label.offset(0., 12.), empty, 13., W::MEDIUM, t.dim(true));
            } else {
                p.centered(label, empty, 13., W::NORMAL, t.dim(false));
            }
        } else if count == 0 {
            p.note(line(list.y, FIELD), empty, t.dim(false));
        }
        for i in start..(start + positions).min(count) {
            let row = Rect::new(list.x, list.y + ROW * (i - start) as f32, list.w, ROW);
            let hit = Target::Hub(Hit::Open(i));
            self.hit(hit, row);
            if i == self.choice {
                p.selected(row);
            } else if self.hover == Some(hit) {
                p.hovered(row);
            }
            let upper = line(row.y + 5., 22.);
            let lower = line(row.y + 25., 21.);
            if machines {
                let m = self.hub.peers[i].clone();
                let mut bounds = line(row.y, ROW);
                let label = match m.action {
                    Mode::Allow => "Review…",
                    Mode::Revoke => "Revoke…",
                    Mode::Pair => "Pair",
                    Mode::Waiting => "Pending",
                    Mode::Connect => "Connect",
                };
                if m.saved && r.w > 420. {
                    bounds.w = self.button(
                        p,
                        bounds,
                        "Forget",
                        Target::Hub(Hit::Remove(i)),
                        parts::Tone::Plain,
                    ) - bounds.x
                        - 6.;
                }
                if r.w > 240. {
                    bounds.w =
                        self.button(p, bounds, label, hit, parts::Tone::Plain) - bounds.x - 6.;
                }
                let (description, col) = match m.action {
                    Mode::Allow | Mode::Waiting => {
                        (format!("{}   ·   Code {}", m.kind, m.code), t.ansi[3])
                    }
                    Mode::Revoke => (format!("{}   ·   {}", m.kind, m.code), t.dim(false)),
                    Mode::Pair => ("Tailnet   ·   Request access".into(), t.accent),
                    Mode::Connect => match self.hub.boards.get(&m.host) {
                        Some(Ok(b)) => (
                            format!(
                                "{}   ·   {} {}",
                                m.kind,
                                b.sessions.len(),
                                if b.sessions.len() == 1 {
                                    "session"
                                } else {
                                    "sessions"
                                }
                            ),
                            t.ansi[2],
                        ),
                        Some(Err(e)) => (e.clone(), t.ansi[3]),
                        None => (
                            format!(
                                "{}   ·   {}",
                                m.kind,
                                if m.saved { "Connecting…" } else { "Ready" }
                            ),
                            t.dim(false),
                        ),
                    },
                };
                p.title(
                    Rect {
                        w: bounds.w,
                        ..upper
                    },
                    &m.name,
                    t.text(),
                );
                p.note(
                    Rect {
                        w: bounds.w,
                        ..lower
                    },
                    &description,
                    col,
                );
            } else {
                let item = &rows[i];
                let here = i == self.choice;
                let color = match item.status {
                    Status::Blocked => t.ansi[3],
                    Status::Failed => t.ansi[1],
                    Status::Reported => t.ansi[2],
                    Status::Working => t.ansi[4],
                    Status::Complete | Status::Idle => t.dim(here),
                };
                let mut text = line(row.y, ROW);
                let dot = Rect::new(text.x + 2., text.cy() - 3., 6., 6.);
                if matches!(
                    item.status,
                    Status::Blocked | Status::Failed | Status::Reported | Status::Working
                ) {
                    p.round(dot, 3., color);
                } else {
                    p.panel(dot, 3., t.panel(), Some(color));
                }
                text.x += 19.;
                text.w -= 19.;
                let label_width =
                    (p.measure(&item.label, parts::NOTE, W::MEDIUM).ceil() + 1.).min(text.w * 0.48);
                let status = Rect::new(text.right() - label_width, upper.y, label_width, upper.h);
                p.text(status, &item.label, parts::NOTE, W::MEDIUM, color);
                let title = Rect::new(text.x, upper.y, status.x - text.x - 12., upper.h);
                p.title(title, &item.title, t.text());
                let detail = Rect::new(text.x, lower.y, text.w, lower.h);
                let w = p.note_end(detail, &item.age, t.dim(here));
                p.note(Rect { w, ..detail }, &item.detail, t.dim(here));
            }
        }
        self.menu_scroll.draw_thumb(p, list, ROW);
        let bottom = r.bottom() - FIELD;
        p.rule(r.x + 1., bottom, r.w - 2.);
        let foot = line(bottom, FIELD);
        let mut foot = foot;
        if let Some(change) = &self.hub.confirm {
            let (prompt, label) = change.prompt();
            foot.w = self.button(p, foot, label, Target::Hub(Hit::Confirm), parts::Tone::Main)
                - foot.x
                - 8.;
            p.note(foot, &prompt, t.ansi[3]);
        } else if self.hub.busy.is_some() || self.hub.work.is_some() {
            p.note(foot, "Updating machine…", t.dim(false));
        } else if let Some(error) = &self.hub.error {
            p.note(foot, error, t.ansi[3]);
        } else if let Some(note) = &self.hub.message {
            p.note(foot, note, t.text());
        } else if !machines && self.hub.boards.values().any(Result::is_err) {
            p.note(
                foot,
                "A machine is offline. Check Machines for details.",
                t.ansi[3],
            );
        } else if !machines {
            if let Some(item) = rows.get(self.choice) {
                let w = p.note_end(
                    foot,
                    if item.saved {
                        "Enter to restore"
                    } else {
                        "Enter to open"
                    },
                    t.dim(true),
                );
                p.identifier(
                    Rect { w, ..foot },
                    &item.location,
                    parts::NOTE,
                    W::NORMAL,
                    t.dim(false),
                );
            } else if idle > 0 {
                p.note(foot, "Ctrl I   Show idle terminals", t.dim(false));
            } else {
                p.note(foot, "Tab   Machines", t.dim(false));
            }
        } else {
            let tip = if !self.edit.value().is_empty() && !self.edit.value().starts_with("ts:") {
                foot.w = self.button(
                    p,
                    foot,
                    "SSH setup…",
                    Target::Hub(Hit::Setup),
                    parts::Tone::Plain,
                ) - foot.x
                    - 8.;
                "Enter to connect and save"
            } else {
                foot.w = self.button(
                    p,
                    foot,
                    "Copy install command",
                    Target::Hub(Hit::CopyInstall),
                    parts::Tone::Plain,
                ) - foot.x
                    - 8.;
                "Select a server to pair or connect   ·   Ctrl H for sharing"
            };
            p.note(foot, tip, t.dim(false));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend::{hub::Session, session::automation::Item};

    fn board() -> Hub {
        let items = [
            Status::Idle,
            Status::Working,
            Status::Failed,
            Status::Blocked,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, status)| Item {
            id: i as Id + 1,
            title: format!("Worker {i}"),
            project: "/projects/client/atlas".into(),
            task: if i == 0 {
                "Audit typography".into()
            } else {
                String::new()
            },
            status,
            label: status.label().into(),
            seconds: 12,
            isolated: false,
        })
        .collect();
        let board = Board {
            sessions: vec![
                Session {
                    name: "studio".into(),
                    server: true,
                    saved: false,
                    items,
                },
                Session {
                    name: "backup".into(),
                    server: true,
                    saved: true,
                    items: vec![],
                },
            ],
        };
        let mut hub = Hub::default();
        hub.boards.insert("render-server".into(), Ok(board));
        hub.labels.insert("render-server".into(), "Laptop".into());
        hub
    }

    #[test]
    fn hide_idle_shells_without_hiding_recovery_or_interruptions() {
        let mut hub = board();
        let (rows, hidden) = hub.inbox("");
        assert_eq!(hidden, 1);
        assert_eq!(
            rows.iter().map(|r| r.id).collect::<Vec<_>>(),
            [Some(4), Some(3), Some(2), None]
        );
        assert!(rows.last().unwrap().saved);
        hub.show_idle = true;
        assert_eq!(hub.rows("").last().unwrap().id, Some(1));
    }

    #[test]
    fn search_finds_idle_tasks_by_name_status_project_worker_and_host() {
        let hub = board();
        for q in [
            "TypoGraphy",
            "ready",
            "client/",
            "atlas",
            "worker 0",
            "Laptop",
            "render-server",
            "studio",
        ] {
            let rows = hub.rows(q);
            let row = rows.iter().find(|r| r.id == Some(1)).unwrap();
            assert_eq!(row.title, "Audit typography");
            assert_eq!(row.detail, "Worker 0  ·  atlas  ·  Laptop");
        }
        assert!(hub.rows("unrelated").is_empty());
    }
}
