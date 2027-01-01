//! What each request does to the workspace. Anything a person could be looking
//! at goes through the window's own methods in `view::remote`, so a dialog, the
//! overview and a zoomed pane react as they would to a click.
use super::*;
use crate::{
    activity::Mark,
    agents::{Provider, Setup, Start},
    blueprint::Blueprint,
    input::{clean_paste, encode_paste, key_event},
    layout::{Id, neighbor},
    settings::WriteOutcome,
    terminal::{SearchSource, clean_label},
    text_index::{Query, Syntax},
    view::remote as window,
    workspace::{Workspace, exit_code},
};
use alacritty_terminal::{grid::Scroll, term::TermMode};
use gpui::{App, AsyncApp, Entity};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    process::ExitStatus,
    time::Instant,
};

/// A client asks for an exit status soon after it launched a program.
const REMEMBERED: usize = 256;
/// Far more lines than any scrollback holds.
const MOST_LINES: i32 = 1_000_000;
/// Programs such as Codex take a Return that follows text too closely for a
/// part of a paste.
const RETURN_DELAY: Duration = Duration::from_millis(150);
const POLL: Duration = Duration::from_millis(100);
/// How long a prompt must stay unchanged, and how long any other program.
const PROMPT_QUIET: Duration = Duration::from_millis(300);
const PROGRAM_QUIET: Duration = Duration::from_secs(2);

/// The parts of a workspace that only clients of the socket care about.
#[derive(Default)]
pub struct Remote {
    /// Programs started from outside, and whether to keep their pane open.
    launched: HashMap<Id, bool>,
    ended: VecDeque<(Id, Option<i32>)>,
    waiting: Vec<(Id, Responder)>,
    replies: Replies,
    /// Closed when the session ends, so that new callers hear of it at once.
    requests: Option<async_channel::Receiver<Request>>,
    gestures: Option<async_channel::Sender<Pointing>>,
    /// What a drop made through the socket carries. The compositor holds the
    /// files of a real one.
    pub files: Option<gpui::ExternalPaths>,
}

impl Remote {
    pub fn launched(&self, id: Id) -> Option<bool> {
        self.launched.get(&id).copied()
    }

    pub fn exited(&mut self, id: Id, status: Option<ExitStatus>) {
        self.finished(id, status.map(exit_code));
    }

    /// A pane can close long after its program has exited.
    pub fn closed(&mut self, id: Id) {
        self.launched.remove(&id);
        match self.status(id) {
            None => self.finished(id, None),
            Some(status) => self.wake(id, status),
        }
    }

    fn finished(&mut self, id: Id, status: Option<i32>) {
        if self.ended.len() == REMEMBERED {
            self.ended.pop_front();
        }
        self.ended.push_back((id, status));
        self.wake(id, status);
    }

    fn wake(&mut self, id: Id, status: Option<i32>) {
        for (_, caller) in self.waiting.extract_if(.., |(pane, _)| *pane == id) {
            caller.send(Ok(ending(id, status)));
        }
        self.prune();
    }

    fn wait_for(&mut self, id: Id, caller: Responder) {
        // A script that times out again and again must not leave a trail.
        self.prune();
        self.waiting.push((id, caller));
    }

    fn prune(&mut self) {
        self.waiting.retain(|(_, caller)| !caller.abandoned());
    }

    fn status(&self, id: Id) -> Option<Option<i32>> {
        self.ended
            .iter()
            .rev()
            .find(|(pane, _)| *pane == id)
            .map(|(_, status)| *status)
    }

    /// The session is ending. Every pane ends with it.
    pub fn finish(&mut self) -> Replies {
        if let Some(requests) = &self.requests {
            requests.close();
        }
        for (id, caller) in self.waiting.drain(..) {
            caller.send(Ok(ending(id, None)));
        }
        self.replies.clone()
    }
}

/// `status` is null if the pane was closed before its program exited.
fn ending(id: Id, status: Option<i32>) -> Value {
    json!({ "pane": id, "status": status })
}

type Done<T = Value> = std::result::Result<T, Failure>;

/// A `ui` request waiting for its turn.
type Pointing = (Option<String>, Gesture, Responder);

pub fn listen(
    workspace: Entity<Workspace>,
    requests: async_channel::Receiver<Request>,
    replies: Replies,
    cx: &mut App,
) {
    let (gestures, queue) = async_channel::unbounded::<Pointing>();
    workspace.update(cx, |desk, _| {
        desk.remote.replies = replies;
        desk.remote.requests = Some(requests.clone());
        desk.remote.gestures = Some(gestures);
    });
    let desk = workspace.clone();
    // One at a time, in the order they came. Two pointers at once would tangle
    // each other's drags, menus and focus.
    cx.spawn(async move |cx| {
        while let Ok((window, gesture, caller)) = queue.recv().await {
            if !caller.abandoned() {
                let gone = caller.abandonment();
                let reply = window::gesture(&desk, window, gesture, &gone, cx).await;
                caller.send(reply);
            }
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok((call, caller)) = requests.recv().await {
            cx.update(|cx| answer(&workspace, call, caller, cx));
        }
    })
    .detach();
}

fn answer(workspace: &Entity<Workspace>, call: Call, caller: Responder, cx: &mut App) {
    // The last pane has closed and the event loop is about to stop. There is
    // nothing left to look at or act on.
    if workspace.read(cx).terms.is_empty() {
        return caller.send(Err(Failure::new(Code::Failed, "The session is ending")));
    }
    let desk = workspace.clone();
    /// Requests that take time must not hold up the ones behind them.
    macro_rules! later {
        ($work:expr) => {
            cx.spawn(async move |cx| caller.send($work(cx).await))
                .detach()
        };
    }
    match call {
        Call::New(new) => {
            let wait = new.wait;
            match open(workspace, new, cx) {
                Ok(id) if wait => workspace.update(cx, |desk, _| desk.remote.wait_for(id, caller)),
                result => caller.send(result.map(|id| placed(desk.read(cx), id))),
            }
        }
        Call::Wait { pane, until } => wait(workspace, &pane, until, caller, cx),
        Call::Ui { window, gesture } => {
            if let Some(queue) = &workspace.read(cx).remote.gestures {
                let _ = queue.try_send((window, gesture, caller));
            }
        }
        Call::Show => later!(async |cx: &mut AsyncApp| show(&desk, cx).await),
        Call::Send { pane, text, enter } => {
            later!(async |cx: &mut AsyncApp| send(&desk, &pane, text, enter, cx).await)
        }
        Call::Find {
            pane,
            pattern,
            regex,
            limit,
        } => {
            let gone = caller.abandonment();
            later!(async |cx: &mut AsyncApp| {
                find(&desk, pane.as_deref(), &pattern, regex, limit, gone, cx).await
            })
        }
        Call::SaveLayout { name, replace } => {
            later!(async |cx: &mut AsyncApp| save_layout(&desk, name, replace, cx).await)
        }
        Call::OpenLayout { name } => {
            later!(async |cx: &mut AsyncApp| open_layout(&desk, name, cx).await)
        }
        Call::Capture {
            pane,
            history,
            lines,
            wrapped,
        } => {
            let desk = desk.read(cx);
            match self::pane(desk, &pane) {
                Ok(id) => {
                    // Scrollback can be long. Only copying it needs the
                    // terminal, and none of it needs the UI thread.
                    let source = desk.terms[&id].search_source();
                    cx.background_executor()
                        .spawn(async move {
                            let text = capture(&source, history, lines, wrapped);
                            caller.send(Ok(json!({ "pane": id, "text": text })))
                        })
                        .detach();
                }
                Err(failure) => caller.send(Err(failure)),
            }
        }
        Call::Kill { force } => {
            let blocked = workspace
                .read(cx)
                .busy_panes(&workspace.read(cx).layout.all());
            if !force && !blocked.is_empty() {
                return caller.send(Err(busy(&blocked)));
            }
            caller.send(Ok(Value::Null));
            workspace.update(cx, |desk, cx| desk.quit(cx));
        }
        call => {
            let result = now(workspace, call, cx);
            workspace.update(cx, |_, cx| cx.notify());
            caller.send(result);
        }
    }
}

/// Requests that finish before the next frame.
fn now(workspace: &Entity<Workspace>, call: Call, cx: &mut App) -> Done {
    let find = |name: &str, cx: &App| pane(workspace.read(cx), name);
    match call {
        Call::Session => {
            // Without a window, nothing else follows the terminals.
            workspace.update(cx, |desk, _| {
                if desk.main.is_none() {
                    for term in desk.terms.values_mut() {
                        term.refresh_process();
                    }
                }
            });
            Ok(session(workspace, cx))
        }
        Call::Status { pane } => status(workspace, find(&pane, cx)?, cx),
        Call::Detach => {
            window::detach(workspace, cx)?;
            Ok(Value::Null)
        }
        Call::Close { pane, force } => {
            let id = find(&pane, cx)?;
            close(workspace, &[id], force, cx)
        }
        Call::CloseTab { tab: name, force } => {
            let desk = workspace.read(cx);
            let panes = desk.layout.tabs[tab(desk, &name)?].tree.ids();
            close(workspace, &panes, force, cx)
        }
        Call::Focus { pane } => {
            let id = find(&pane, cx)?;
            window::focus(workspace, id, cx);
            Ok(placed(workspace.read(cx), id))
        }
        Call::FocusTab { tab: name } => {
            let desk = workspace.read(cx);
            let id = desk.layout.tabs[tab(desk, &name)?].active;
            window::focus(workspace, id, cx);
            Ok(placed(workspace.read(cx), id))
        }
        Call::FocusSide { from, side, wrap } => {
            let from = find(from.as_deref().unwrap_or("focused"), cx)?;
            let id = beside(workspace, from, side, wrap, cx)
                .ok_or_else(|| Failure::missing(format!("No pane {} pane {from}", toward(side))))?;
            window::focus(workspace, id, cx);
            Ok(placed(workspace.read(cx), id))
        }
        Call::Keys { pane, keys } => {
            let id = find(&pane, cx)?;
            let keys = keys
                .iter()
                .map(|key| super::keys::parse(key))
                .collect::<Result<Vec<_>>>()
                .map_err(|e| Failure::new(Code::Usage, e.to_string()))?;
            workspace.update(cx, |desk, _| {
                for key in &keys {
                    let mode = writable(desk, id)?;
                    let mut bytes = key_event(key, None, mode, false, false);
                    bytes.extend(key_event(key, None, mode, false, true));
                    desk.terms.get_mut(&id).unwrap().input(bytes);
                }
                Ok(Value::Null)
            })
        }
        Call::Paste { pane, text } => {
            let id = find(&pane, cx)?;
            workspace.update(cx, |desk, _| {
                let mode = writable(desk, id)?;
                let bytes = encode_paste(clean_paste(text), mode);
                desk.terms.get_mut(&id).unwrap().input(bytes);
                Ok(Value::Null)
            })
        }
        Call::Move {
            pane,
            side,
            beside: target,
        } => {
            let (id, target) = (find(&pane, cx)?, find(&target, cx)?);
            distinct(id, target)?;
            window::arrange(workspace, &[id, target], cx, |layout| {
                layout.move_pane(id, target, side.into());
            });
            Ok(placed(workspace.read(cx), id))
        }
        Call::BreakOut { pane } => {
            let id = find(&pane, cx)?;
            window::arrange(workspace, &[id], cx, |layout| {
                layout.break_out(id);
            });
            Ok(placed(workspace.read(cx), id))
        }
        Call::Swap { first, second } => {
            let (a, b) = (find(&first, cx)?, find(&second, cx)?);
            distinct(a, b)?;
            window::arrange(workspace, &[a, b], cx, |layout| {
                layout.swap_panes(a, b);
            });
            Ok(placed(workspace.read(cx), a))
        }
        Call::Resize { pane, side, by } => {
            let id = find(&pane, cx)?;
            if !(by.is_finite() && by > 0. && by < 1.) {
                return Err(Failure::new(Code::Usage, "Resize by 1 to 99 percent"));
            }
            let edge = Edge::from(side);
            let mut moved = false;
            window::arrange(workspace, &[id], cx, |layout| {
                // As with the keyboard, move the divider on the other side of a
                // pane that has none here.
                moved = layout.resize_pane(id, edge, by)
                    || layout.resize_pane(id, edge.opposite(), -by);
            });
            if !moved {
                return Err(Failure::new(
                    Code::Failed,
                    format!("Pane {id} has no divider to move there"),
                ));
            }
            Ok(Value::Null)
        }
        Call::Balance { tab: name } => {
            let desk = workspace.read(cx);
            let index = tab(desk, &name)?;
            let id = desk.layout.tabs[index].active;
            window::arrange(workspace, &[id], cx, |layout| layout.equalize_tab(index));
            Ok(Value::Null)
        }
        Call::Zoom { pane, on } => {
            let id = find(&pane, cx)?;
            let zoomed = window::zoom(workspace, id, on, cx)?;
            Ok(json!({ "pane": id, "zoomed": zoomed }))
        }
        Call::Scroll { pane, to } => {
            let id = find(&pane, cx)?;
            let by = match to {
                ScrollTo::Top => Scroll::Top,
                ScrollTo::Bottom => Scroll::Bottom,
                ScrollTo::PageUp => Scroll::PageUp,
                ScrollTo::PageDown => Scroll::PageDown,
                // The terminal adds this to its offset without looking for overflow.
                ScrollTo::Lines(n) => Scroll::Delta(n.clamp(-MOST_LINES, MOST_LINES)),
            };
            workspace.update(cx, |desk, _| {
                let term = desk.terms.get_mut(&id).unwrap();
                term.scroll(by);
                let screen = term.screen();
                Ok(json!({ "offset": screen.offset, "history": screen.history }))
            })
        }
        Call::Select { pane, what } => {
            let id = find(&pane, cx)?;
            workspace.update(cx, |desk, _| select(desk, id, what))
        }
        Call::Links { pane, open } => {
            let id = find(&pane, cx)?;
            let links = links(workspace.read(cx), id);
            if let Some(n) = open {
                let url = n.checked_sub(1).and_then(|n| links.get(n)).ok_or_else(|| {
                    Failure::missing(format!("Pane {id} shows {} links", links.len()))
                })?;
                cx.open_url(url);
                return Ok(json!([url]));
            }
            Ok(json!(links))
        }
        Call::RenameTab {
            tab: name,
            name: to,
        } => {
            let index = tab(workspace.read(cx), &name)?;
            workspace.update(cx, |desk, _| {
                desk.layout.tabs[index].name = clean_label(&to).trim().to_owned();
            });
            Ok(Value::Null)
        }
        Call::MoveTab {
            tab: name,
            position,
        } => {
            let index = tab(workspace.read(cx), &name)?;
            let count = workspace.read(cx).layout.tabs.len();
            if !(1..=count).contains(&position) {
                return Err(Failure::new(
                    Code::Usage,
                    format!("Choose a position from 1 to {count}"),
                ));
            }
            workspace.update(cx, |desk, _| desk.layout.move_tab(index, position - 1));
            Ok(Value::Null)
        }
        Call::Action { name, pane } => {
            let action = crate::bindings::action(&name).ok_or_else(|| {
                Failure::new(
                    Code::Usage,
                    format!("Unknown action {name:?}. Run: multi-term actions"),
                )
            })?;
            let id = pane.map(|pane| find(&pane, cx)).transpose()?;
            window::action(workspace, action, id, cx)
        }
        Call::OpenAgent {
            provider,
            parent,
            directory,
        } => {
            let start = Start::Interactive(named(&provider)?);
            let parent = parent.map(|pane| find(&pane, cx)).transpose()?;
            let reply = agent(workspace, start, directory, cx)?;
            // The overview connects an agent to the one that opened it.
            workspace.update(cx, |desk, _| {
                let new = reply["pane"].as_u64().and_then(|id| Id::try_from(id).ok());
                if let (Some(new), Some(parent)) = (new, parent)
                    && (desk.terms[&parent].cli.is_some() || desk.member(parent).is_some())
                {
                    desk.agent_parents.insert(new, parent);
                }
            });
            Ok(reply)
        }
        Call::StartTeam {
            manager,
            worker,
            workers,
            managed,
            edits,
            directory,
        } => {
            let manager = named(&manager)?;
            let setup = Setup {
                manager,
                worker: worker.as_deref().map_or(Ok(manager), named)?,
                count: workers.unwrap_or(Setup::default().count),
                automated: managed || edits,
                edits,
            };
            setup
                .validate()
                .map_err(|e| Failure::new(Code::Usage, e.to_string()))?;
            agent(workspace, Start::Team(setup), directory, cx)
        }
        Call::Message { pane, text } => {
            let id = find(&pane, cx)?;
            workspace.update(cx, |desk, cx| {
                managed(desk, id)?;
                desk.send_message(id, &text, cx)?;
                Ok(Value::Null)
            })
        }
        Call::StopAgent { pane } => {
            let id = find(&pane, cx)?;
            workspace.update(cx, |desk, cx| {
                managed(desk, id)?;
                desk.stop_team(id, cx);
                Ok(Value::Null)
            })
        }
        Call::Hello
        | Call::Show
        | Call::Kill { .. }
        | Call::New(_)
        | Call::Send { .. }
        | Call::Capture { .. }
        | Call::Wait { .. }
        | Call::Find { .. }
        | Call::SaveLayout { .. }
        | Call::OpenLayout { .. }
        | Call::Ui { .. } => unreachable!("answered before this"),
    }
}

/// A pane by its ID (`7`), its place as shown in the window (`2.1`), its title,
/// or `focused`.
pub fn pane(desk: &Workspace, name: &str) -> Done<Id> {
    let name = name.trim();
    // Queued work can ask after the last pane, and its tab, have gone.
    if name == "focused" && !desk.layout.tabs.is_empty() {
        return Ok(desk.layout.focused());
    }
    let missing = || {
        Failure::missing(format!(
            "No pane {name:?}. To list panes, run: multi-term ls"
        ))
    };
    if let Ok(id) = name.parse::<Id>() {
        return desk
            .terms
            .contains_key(&id)
            .then_some(id)
            .ok_or_else(missing);
    }
    if let Some((tab, pane)) = name.split_once('.')
        && let (Ok(tab), Ok(pane)) = (tab.parse::<usize>(), pane.parse::<usize>())
    {
        let tab = tab.checked_sub(1).and_then(|n| desk.layout.tabs.get(n));
        let ids = tab.map(|tab| tab.tree.ids()).unwrap_or_default();
        return pane
            .checked_sub(1)
            .and_then(|n| ids.get(n).copied())
            .ok_or_else(missing);
    }
    let wanted = name.to_lowercase();
    let found: Vec<Id> = desk
        .layout
        .all()
        .into_iter()
        .filter(|id| desk.caption(*id).title.to_lowercase() == wanted)
        .collect();
    match found[..] {
        [id] => Ok(id),
        [] => Err(missing()),
        _ => Err(Failure::missing(format!(
            "{name:?} could be pane {}",
            list(&found, " or ")
        ))),
    }
}

/// A tab by its position (`2`), a pane in it (`pane:7`), its name, or `current`.
/// Returns its index.
pub fn tab(desk: &Workspace, name: &str) -> Done<usize> {
    let name = name.trim();
    let tabs = &desk.layout.tabs;
    if name == "current" {
        return Ok(desk.layout.index);
    }
    if let Some(id) = name.strip_prefix("pane:") {
        let id = pane(desk, id)?;
        return desk
            .layout
            .tab_for(id)
            .ok_or_else(|| Failure::missing(format!("Pane {id} has no tab")));
    }
    let missing = || Failure::missing(format!("No tab {name:?}. To list tabs, run: multi-term ls"));
    if let Ok(position) = name.parse::<usize>() {
        return position
            .checked_sub(1)
            .filter(|index| *index < tabs.len())
            .ok_or_else(missing);
    }
    let wanted = name.to_lowercase();
    let found: Vec<usize> = (0..tabs.len())
        .filter(|&i| desk.tab_caption(tabs[i].active).title.to_lowercase() == wanted)
        .collect();
    match found[..] {
        [index] => Ok(index),
        [] => Err(missing()),
        _ => Err(Failure::missing(format!(
            "{name:?} could be tab {}",
            list(found.iter().map(|i| i + 1), " or ")
        ))),
    }
}

fn list<T: ToString>(items: impl IntoIterator<Item = T>, separator: &str) -> String {
    let items: Vec<_> = items.into_iter().map(|item| item.to_string()).collect();
    items.join(separator)
}

fn distinct(a: Id, b: Id) -> Done<()> {
    if a == b {
        return Err(Failure::new(Code::Usage, "Choose two different panes"));
    }
    Ok(())
}

fn toward(side: Side) -> &'static str {
    match side {
        Side::Left => "left of",
        Side::Right => "right of",
        Side::Above => "above",
        Side::Below => "below",
    }
}

fn named(provider: &str) -> Done<Provider> {
    provider
        .parse()
        .map_err(|e: anyhow::Error| Failure::new(Code::Usage, e.to_string()))
}

fn managed(desk: &Workspace, id: Id) -> Done<()> {
    if desk.managed_member(id).is_none() {
        return Err(Failure::new(
            Code::Failed,
            format!("Pane {id} is not a managed agent. Type into it with: multi-term send"),
        ));
    }
    Ok(())
}

fn placed(desk: &Workspace, id: Id) -> Value {
    json!({
        "pane": id,
        "tab": desk.layout.tab_for(id).map(|index| index + 1),
    })
}

fn describe(desk: &Workspace, id: Id) -> Value {
    let term = &desk.terms[&id];
    let caption = desk.caption(id);
    let kind = if let Some(member) = desk.member(id) {
        if member.number == 0 {
            "manager"
        } else {
            "worker"
        }
    } else if term.cli.is_some() {
        "agent"
    } else if term.is_transcript() {
        "transcript"
    } else if term.custom_command {
        "command"
    } else {
        "shell"
    };
    json!({
        "id": id,
        "address": caption.number.trim_start_matches('0'),
        "title": caption.title,
        "kind": kind,
        "agent": desk
            .managed_member(id)
            .map(|member| member.provider)
            .or(term.cli)
            .map(|provider| provider.command()),
        "process": term.process,
        "directory": term.cwd,
        "columns": term.size.columns,
        "rows": term.size.rows,
        "state": match term.activity.mark() {
            Mark::Quiet => "quiet",
            Mark::Running => "running",
            Mark::Ready => "ready",
            Mark::Failed => "failed",
        },
        "focused": desk.layout.focused() == id,
        "floating": desk.detached.contains_key(&id),
        "exited": term.exited.map(exit_code),
    })
}

fn session(workspace: &Entity<Workspace>, cx: &App) -> Value {
    let desk = workspace.read(cx);
    let tabs: Vec<_> = desk
        .layout
        .tabs
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let panes: Vec<_> = tab
                .tree
                .ids()
                .into_iter()
                .map(|id| describe(desk, id))
                .collect();
            json!({
                "position": i + 1,
                "title": desk.tab_caption(tab.active).title,
                "name": tab.name,
                "current": i == desk.layout.index,
                "active_pane": tab.active,
                "panes": panes,
            })
        })
        .collect();
    json!({
        "name": desk.name,
        "pid": std::process::id(),
        "ephemeral": desk.ephemeral,
        "window": desk.main.is_some(),
        "focused_pane": desk.layout.focused(),
        "view": window::summary(workspace, cx),
        "tabs": tabs,
    })
}

fn status(workspace: &Entity<Workspace>, id: Id, cx: &mut App) -> Done {
    workspace.update(cx, |desk, _| {
        // Timers that follow these stop while there is no window.
        desk.terms.get_mut(&id).unwrap().refresh_process();
        let mut info = describe(desk, id);
        info["tab"] = json!(desk.layout.tab_for(id).map(|index| index + 1));
        info["busy"] = json!(desk.busy(id) || desk.terms[&id].starting_cli());
        info["opened_by"] = json!(desk.agent_parents.get(&id));
        if let (Some(team), Some(member)) = (desk.team(id), desk.member(id)) {
            info["team"] = json!({
                "manager": team.manager(),
                "members": team.members.iter().map(|m| m.pane).collect::<Vec<_>>(),
                "provider": member.provider.command(),
                "managed": team.setup.automated,
            });
            if team.setup.automated {
                info["team"]["phase"] = json!(member.phase.label());
                info["team"]["detail"] = json!(member.detail);
                info["team"]["working"] = json!(team.running.is_some());
                info["team"]["edits"] = json!(team.setup.edits);
            }
        }
        let term = desk.terms.get_mut(&id).unwrap();
        let commands = term.command_status();
        info["last_command"] = if commands.finished > 0 {
            json!({ "number": commands.finished, "status": commands.exit_code })
        } else {
            Value::Null
        };
        info["copy_mode"] = json!(term.copy_status().is_some());
        info["paste_error"] = json!(term.paste_error);
        let screen = term.current_screen();
        info["full_screen"] = json!(screen.alternate);
        info["cursor"] = json!({ "column": screen.cursor.0 + 1, "row": screen.cursor.1 + 1 });
        info["scroll"] = json!({ "offset": screen.offset, "history": screen.history });
        Ok(info)
    })
}

impl Workspace {
    fn busy_panes(&self, panes: &[Id]) -> Vec<(Id, String)> {
        panes
            .iter()
            // An agent's command may not have been typed yet.
            .filter(|&&id| self.busy(id) || self.terms[&id].starting_cli())
            .map(|&id| (id, self.caption(id).title))
            .collect()
    }
}

fn busy(panes: &[(Id, String)]) -> Failure {
    let names = list(
        panes.iter().map(|(id, title)| format!("{id} ({title})")),
        ", ",
    );
    Failure::new(
        Code::Busy,
        format!("Still running in pane {names}. Add --force to end it"),
    )
}

fn close(workspace: &Entity<Workspace>, panes: &[Id], force: bool, cx: &mut App) -> Done {
    let blocked = workspace.read(cx).busy_panes(panes);
    if !force && !blocked.is_empty() {
        return Err(busy(&blocked));
    }
    workspace.update(cx, |desk, cx| {
        for &id in panes {
            desk.close(id, cx);
        }
    });
    Ok(Value::Null)
}

fn beside(
    workspace: &Entity<Workspace>,
    from: Id,
    side: Side,
    wrap: bool,
    cx: &mut App,
) -> Option<Id> {
    let body = window::viewport(workspace, cx).body;
    let layout = &workspace.read(cx).layout;
    let mut places = vec![];
    let tab = layout.tab_for(from)?;
    layout.tabs[tab].tree.layout(body, &mut places, &mut vec![]);
    let (dx, dy) = match side {
        Side::Left => (-1., 0.),
        Side::Right => (1., 0.),
        Side::Above => (0., -1.),
        Side::Below => (0., 1.),
    };
    neighbor(&places, from, dx, dy).or_else(|| {
        // The far end of the same row or column.
        let mut last = None;
        let mut at = from;
        while wrap && let Some(next) = neighbor(&places, at, -dx, -dy) {
            last = Some(next);
            at = next;
        }
        last
    })
}

fn open(workspace: &Entity<Workspace>, new: NewPane, cx: &mut App) -> Done<Id> {
    let viewport = window::viewport(workspace, cx);
    let id = workspace.update(cx, |desk, cx| {
        let split = match &new.place {
            Place::Tab => None,
            Place::Split {
                beside,
                side,
                ratio,
            } => {
                let target = pane(desk, beside.as_deref().unwrap_or("focused"))?;
                let ratio = ratio.unwrap_or(0.5);
                if !(ratio > 0. && ratio < 1.) {
                    return Err(Failure::new(Code::Usage, "Use a ratio between 0 and 1"));
                }
                Some((target, Edge::from(*side), ratio))
            }
        };
        if let Some((name, _)) = new.env.iter().find(|(name, value)| {
            name.is_empty() || name.contains(['=', '\0']) || value.contains('\0')
        }) {
            return Err(Failure::new(
                Code::Usage,
                format!("{name:?} is not an environment variable"),
            ));
        }
        let cwd = match &new.directory {
            Some(dir) => folder(dir)?,
            None => desk.new_directory(),
        };
        let env: Vec<_> = new.env.clone().into_iter().collect();
        let id = desk.open_pane(split, cwd, &new.command, &env, viewport)?;
        if !new.command.is_empty() {
            desk.remote.launched.insert(id, new.keep_open);
        }
        if let Some(name) = &new.name
            && let Some(index) = desk.layout.tab_for(id)
        {
            desk.layout.tabs[index].name = clean_label(name).trim().to_owned();
        }
        cx.notify();
        Ok(id)
    })?;
    if new.focus {
        window::focus(workspace, id, cx);
        // As after splitting by hand, the new pane must be in sight.
        if matches!(new.place, Place::Split { .. }) {
            window::unzoom(workspace, cx);
        }
    }
    Ok(id)
}

fn folder(dir: &Path) -> Done<PathBuf> {
    if !dir.is_absolute() || !dir.is_dir() {
        return Err(Failure::new(
            Code::Usage,
            format!("Cannot enter {}", dir.display()),
        ));
    }
    Ok(dir.to_owned())
}

fn agent(
    workspace: &Entity<Workspace>,
    start: Start,
    directory: Option<PathBuf>,
    cx: &mut App,
) -> Done {
    let viewport = window::viewport(workspace, cx);
    let id = workspace.update(cx, |desk, _| {
        let dir = match directory {
            Some(dir) => folder(&dir)?,
            None => desk.new_directory(),
        };
        Ok::<_, Failure>(desk.start_agent(start, dir, viewport)?)
    })?;
    window::focus(workspace, id, cx);
    let desk = workspace.read(cx);
    let mut reply = placed(desk, id);
    if let Some(team) = desk.team(id) {
        let workers = team.members.iter().skip(1).map(|m| m.pane);
        reply["workers"] = json!(workers.collect::<Vec<_>>());
    }
    Ok(reply)
}

/// The mode to encode keys for, or why the pane cannot take any.
fn writable(desk: &Workspace, id: Id) -> Done<TermMode> {
    let reason = match desk.terms.get(&id) {
        None => format!("Pane {id} has closed"),
        Some(_) if desk.managed_member(id).is_some() => {
            format!("Pane {id} is a managed agent. Use: multi-term agent send")
        }
        Some(term) if term.starting_cli() => format!(
            "Pane {id} is still starting its agent. Run first: multi-term wait {id} --for idle"
        ),
        Some(term) if term.copy_status().is_some() => {
            format!("Pane {id} is in copy mode. Leave it with: multi-term do copy-mode -p {id}")
        }
        Some(term) if term.paste_error.is_some() => {
            format!("A paste failed in pane {id}. Clear it with: multi-term do reset-input -p {id}")
        }
        Some(term) if !term.accepts_paste() => format!("The program in pane {id} has ended"),
        Some(term) => return Ok(term.mode()),
    };
    Err(Failure::new(Code::Failed, reason))
}

async fn send(
    workspace: &Entity<Workspace>,
    name: &str,
    text: String,
    enter: bool,
    cx: &mut AsyncApp,
) -> Done {
    let input = |bytes: Vec<u8>, id: Option<Id>, cx: &mut AsyncApp| {
        workspace.update(cx, |desk, cx| {
            let id = id.map_or_else(|| pane(desk, name), Ok)?;
            writable(desk, id)?;
            desk.terms.get_mut(&id).unwrap().input(bytes);
            cx.notify();
            Ok::<_, Failure>(id)
        })
    };
    let pause = !text.is_empty();
    let id = input(text.into_bytes(), None, cx)?;
    if enter {
        if pause {
            cx.background_executor().timer(RETURN_DELAY).await;
        }
        input(b"\r".to_vec(), Some(id), cx)?;
    }
    Ok(Value::Null)
}

fn capture(source: &SearchSource, history: bool, lines: Option<usize>, wrapped: bool) -> String {
    let mut text = source.plain(history || lines.is_some(), wrapped);
    if let Some(count) = lines {
        let start = text
            .rmatch_indices('\n')
            .nth(count.saturating_sub(1))
            .map_or(0, |(at, _)| at + 1);
        text.drain(..if count == 0 { text.len() } else { start });
    }
    text
}

fn select(desk: &mut Workspace, id: Id, what: Option<Select>) -> Done {
    use crate::prompts::Output;
    let term = desk.terms.get_mut(&id).unwrap();
    match what {
        Some(Select::All) => term.select_all(),
        Some(Select::None) => term.clear_selection(),
        Some(Select::Output) => match term.select_output() {
            Output::Selected => {}
            Output::Empty => {
                return Err(Failure::new(Code::Failed, "The last command has no output"));
            }
            Output::Missing => {
                return Err(Failure::new(
                    Code::Failed,
                    "The shell did not mark any output",
                ));
            }
        },
        None => {}
    }
    Ok(json!({ "pane": id, "text": term.selection() }))
}

/// Addresses on the visible part of a pane, from the top.
fn links(desk: &Workspace, id: Id) -> Vec<String> {
    let term = &desk.terms[&id];
    let mut found: Vec<crate::text_index::Link> = vec![];
    for row in 0..term.size.rows {
        let mut col = 0;
        while col < term.size.columns {
            let Some(link) = term.link(col, row) else {
                col += 1;
                continue;
            };
            let ends_here = link.end.line.0 == row as i32;
            col = if ends_here {
                link.end.column.0.max(col) + 1
            } else {
                term.size.columns
            };
            if !found.contains(&link) {
                found.push(link);
            }
        }
    }
    found.into_iter().map(|link| link.url).collect()
}

async fn find(
    workspace: &Entity<Workspace>,
    name: Option<&str>,
    pattern: &str,
    regex: bool,
    limit: usize,
    abandoned: impl Fn() -> bool + Send + 'static,
    cx: &mut AsyncApp,
) -> Done {
    let syntax = if regex {
        Syntax::Regex
    } else {
        Syntax::Literal
    };
    let query = Query::new(pattern, syntax).map_err(|e| Failure::new(Code::Usage, e))?;
    let sources = workspace.read_with(cx, |desk, _| {
        let panes = match name {
            Some(name) => vec![pane(desk, name)?],
            None => desk.layout.all(),
        };
        let sources = panes
            .into_iter()
            .map(|id| (id, desk.terms[&id].search_source()));
        Ok::<Vec<_>, Failure>(sources.collect())
    })?;
    cx.background_executor()
        .spawn(async move {
            let mut total = 0;
            let mut matches = vec![];
            for (id, source) in sources {
                if abandoned() {
                    break;
                }
                // The limit is for the whole reply. Later panes are only counted.
                let room = limit.saturating_sub(matches.len());
                let hits = source
                    .capture()
                    .search_until(&query, room, &abandoned)
                    .unwrap_or_default();
                total += hits.total;
                matches.extend(hits.list.iter().map(|hit| {
                    json!({
                        "pane": id,
                        // Negative in the scrollback.
                        "line": hit.start.line.0 + 1,
                        "column": hit.start.column.0 + 1,
                        "text": hit.snippet.trim_end(),
                    })
                }));
            }
            Ok(json!({ "total": total, "matches": matches }))
        })
        .await
}

fn wait(workspace: &Entity<Workspace>, name: &str, until: Until, caller: Responder, cx: &mut App) {
    if until == Until::Exit {
        workspace.update(cx, |desk, _| {
            let id = match pane(desk, name) {
                Ok(id) => id,
                Err(failure) => {
                    // The pane may have closed between two commands of one script.
                    let closed = name.parse::<Id>().ok();
                    let closed = closed.and_then(|id| Some((id, desk.remote.status(id)?)));
                    return caller
                        .send(closed.map(|(id, status)| ending(id, status)).ok_or(failure));
                }
            };
            // A pane can stay open long after its program, however it is named.
            let ended = desk.remote.status(id).or_else(|| {
                let status = desk.terms[&id].exited;
                status.map(|status| Some(exit_code(status)))
            });
            match ended {
                Some(status) => caller.send(Ok(ending(id, status))),
                None => desk.remote.wait_for(id, caller),
            }
        });
        return;
    }
    let pattern = match &until {
        Until::Text(pattern) => match regex::RegexBuilder::new(pattern).multi_line(true).build() {
            Ok(pattern) => Some(pattern),
            Err(e) => return caller.send(Err(Failure::new(Code::Usage, e.to_string()))),
        },
        _ => None,
    };
    let id = match pane(workspace.read(cx), name) {
        Ok(id) => id,
        Err(failure) => return caller.send(Err(failure)),
    };
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        let mut seen = None;
        let mut since = Instant::now();
        while !caller.abandoned() {
            let state = workspace.read_with(cx, |desk, _| {
                let term = desk.terms.get(&id)?;
                let source = term.search_source();
                let managed = desk.managed_member(id).is_some();
                let quiet = if managed || term.exited.is_some() || !desk.busy(id) {
                    Some(PROMPT_QUIET)
                } else {
                    (term.cli.is_some() || term.interactive()).then_some(PROGRAM_QUIET)
                };
                let working = managed && desk.busy(id) || term.starting_cli();
                Some((source.revision(), quiet.filter(|_| !working), source))
            });
            let Some((revision, quiet, source)) = state else {
                return caller.send(Err(Failure::missing(format!("Pane {id} has closed"))));
            };
            let changed = seen.replace(revision) != Some(revision);
            if changed {
                since = Instant::now();
            }
            if let Some(pattern) = &pattern {
                if changed {
                    let pattern = pattern.clone();
                    let found = cx
                        .background_executor()
                        .spawn(async move {
                            let text = source.text();
                            pattern.find(&text).map(|found| found.as_str().to_owned())
                        })
                        .await;
                    if let Some(text) = found {
                        return caller.send(Ok(json!({ "pane": id, "text": text })));
                    }
                }
            } else if quiet.is_some_and(|quiet| since.elapsed() >= quiet) {
                return caller.send(Ok(json!({ "pane": id })));
            }
            cx.background_executor().timer(POLL).await;
        }
    })
    .detach();
}

/// Opens the window the way a second launch does.
async fn show(workspace: &Entity<Workspace>, cx: &mut AsyncApp) -> Done {
    if cx.update(|cx| window::activate(workspace, cx)) {
        return Ok(Value::Null);
    }
    // Only a session that owns its name can have left the display.
    let reconnect = workspace.read_with(cx, |desk, _| {
        desk.session.as_ref().map(crate::display::Session::show)
    });
    let shown = match reconnect {
        Some(shown) => shown.recv().await.unwrap_or(false),
        None => cx
            .update(|cx| crate::view::open(workspace.clone(), None, cx))
            .await
            .is_ok(),
    };
    if !shown {
        return Err(Failure::new(Code::Failed, "The window could not open"));
    }
    Ok(Value::Null)
}

async fn save_layout(
    workspace: &Entity<Workspace>,
    name: String,
    replace: bool,
    cx: &mut AsyncApp,
) -> Done {
    Blueprint::validate_name(&name).map_err(|e| Failure::new(Code::Usage, e.to_string()))?;
    let mut confirmed = None;
    for _ in 0..3 {
        let write = workspace.read_with(cx, |desk, _| desk.layout_writer(name.clone(), confirmed));
        match smol::unblock(write).await? {
            WriteOutcome::Saved => return Ok(Value::Null),
            WriteOutcome::Confirm(revision) if replace => confirmed = Some(revision),
            WriteOutcome::Confirm(_) => {
                return Err(Failure::new(
                    Code::Failed,
                    format!("Layout {name:?} exists. Add --replace to overwrite it"),
                ));
            }
        }
    }
    Err(Failure::new(
        Code::Failed,
        format!("Layout {name:?} keeps changing on disk"),
    ))
}

async fn open_layout(workspace: &Entity<Workspace>, name: String, cx: &mut AsyncApp) -> Done {
    let known = smol::unblock(Blueprint::names).await?;
    if !known.contains(&name) {
        return Err(Failure::missing(format!("No saved layout {name:?}")));
    }
    let saved = smol::unblock(move || Blueprint::load(&name)).await?;
    let viewport = cx.update(|cx| window::viewport(workspace, cx));
    let start = workspace.update(cx, |desk, _| {
        desk.stage_layout(saved, viewport, Default::default())
    });
    let staged = smol::unblock(start).await?;
    cx.update(|cx| {
        let (first, id) = workspace.update(cx, |desk, cx| {
            let first = desk.layout.tabs.len();
            desk.append_layout(staged);
            cx.notify();
            (first, desk.layout.focused())
        });
        window::focus(workspace, id, cx);
        let tabs = &workspace.read(cx).layout.tabs;
        let panes: Vec<_> = tabs[first.min(tabs.len())..]
            .iter()
            .flat_map(|tab| tab.tree.ids())
            .collect();
        Ok(json!({ "pane": id, "panes": panes }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closing_pane_answers_everyone_still_waiting_for_it() {
        let mut remote = Remote::default();
        remote.finished(1, Some(3));
        let (caller, reply, _) = Responder::pair();
        remote.wait_for(1, caller);
        remote.closed(1);
        assert_eq!(reply.try_recv().unwrap(), Ok(ending(1, Some(3))));
        // The recorded status must not be replaced by the closing.
        assert_eq!(remote.status(1), Some(Some(3)));
    }

    #[test]
    fn callers_who_left_are_forgotten_as_others_arrive() {
        let mut remote = Remote::default();
        let (first, _, gone) = Responder::pair();
        remote.wait_for(1, first);
        gone.store(true, std::sync::atomic::Ordering::Release);
        let (second, ..) = Responder::pair();
        remote.wait_for(1, second);
        assert_eq!(remote.waiting.len(), 1);
    }

    #[test]
    fn a_session_that_is_ending_takes_no_more_requests() {
        let (requests, queue) = async_channel::unbounded::<Request>();
        let mut remote = Remote {
            requests: Some(queue),
            ..Remote::default()
        };
        remote.finish();
        let (caller, ..) = Responder::pair();
        assert!(requests.try_send((Call::Session, caller)).is_err());
    }
}
