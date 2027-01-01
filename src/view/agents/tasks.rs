//! A short, editable goal sits beside the plan it produced. Only the host
//! holds executable instructions. Approval names the exact generation.
use super::*;
use crate::settings;
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Sheet {
    Tasks(Id),
    Presets,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::view) enum Tool {
    Tasks(Id),
    Presets,
    Load(usize),
    Submit,
    Approve(u64),
    Retry,
    Discard,
    Hire(bool),
    Back,
}

pub(super) fn dependencies(task: &crate::agents::Task) -> String {
    if task.needs.is_empty() {
        return String::new();
    }
    let names = task
        .needs
        .iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!("After {names}  ·  ")
}

/// Reflow long briefs only after the contents or the available width change.
/// The line breaks always use the weight used for painting that paragraph.
#[derive(Default)]
pub(super) struct TaskLines {
    width: f32,
    labels: Vec<(bool, String)>,
    rows: Vec<(bool, String)>,
}
impl TaskLines {
    fn wrap(&mut self, p: &Paint, width: f32, labels: Vec<(bool, String)>) -> &[(bool, String)] {
        if self.width == width && self.labels == labels {
            return &self.rows;
        }
        self.width = width;
        self.labels = labels;
        self.rows.clear();
        for (heading, text) in &self.labels {
            let weight = if *heading { W::MEDIUM } else { W::NORMAL };
            for raw in text.lines() {
                let mut rest = raw.trim();
                while !rest.is_empty() {
                    let (line, tail) = p.wrap_once(rest, width, TEXT, weight).unwrap_or((rest, ""));
                    self.rows.push((*heading, line.to_owned()));
                    rest = tail;
                }
            }
        }
        &self.rows
    }
}

type Presets = BTreeMap<String, Setup>;
fn presets(source: &str) -> Result<Presets> {
    if source.trim().is_empty() {
        return Ok(Presets::new());
    }
    let mut entries: Presets = serde_json::from_str(source)?;
    for setup in entries.values_mut() {
        setup.auto_approve = false;
        setup.validate()?;
    }
    Ok(entries)
}
fn store(name: &str, mut setup: Setup) -> Result<()> {
    anyhow::ensure!(
        !name.is_empty() && name.len() <= 64,
        "Use a name up to 64 bytes"
    );
    setup.auto_approve = false;
    settings::atomic_update(&settings::config_dir().join("teams.json"), |source| {
        let mut entries = presets(source)?;
        anyhow::ensure!(!entries.contains_key(name), "That name is taken");
        entries.insert(name.into(), setup);
        Ok(serde_json::to_string_pretty(&entries)?)
    })
}

impl View {
    pub(super) fn team_tool(&mut self, tool: Tool, desk: &mut Workspace) {
        if !self.edit.ready() && !matches!(tool, Tool::Back | Tool::Tasks(_) | Tool::Presets) {
            return;
        }
        let input = self.edit.value().trim().to_owned();
        let mut reset = true;
        // A retry button and its shortcut share the text field. Slash
        // commands there are controls, never paid clarification messages.
        let tool = match tool {
            Tool::Retry if input.starts_with('/') => Tool::Submit,
            _ => tool,
        };
        let result = (|| -> Result<String> {
            match tool {
                Tool::Back => {
                    self.agents.sheet = None;
                    self.agents.lines = Default::default();
                    if let Page::Map(manager) = self.agents.page {
                        self.agent_page(Page::Map(manager), desk)
                    } else {
                        self.select_spot(Spot::Member(0))
                    }
                }
                Tool::Presets => {
                    self.agents.presets =
                        presets(&settings::read(&settings::config_dir().join("teams.json"))?)?
                            .into_iter()
                            .collect();
                    self.agents.sheet = Some(Sheet::Presets);
                }
                Tool::Tasks(manager) => {
                    if self.menu != Some(Menu::Agents) {
                        self.open_launcher(false, desk)
                    }
                    self.agents.team = Some(manager);
                    self.agents.page = Page::Map(manager);
                    self.agents.sheet = Some(Sheet::Tasks(manager));
                }
                Tool::Load(i) => {
                    let Some((_, setup)) = self.agents.presets.get(i) else {
                        return Ok(String::new());
                    };
                    self.agents.setup = *setup;
                    self.agents.sheet = None;
                    self.select_spot(Spot::Member(0));
                }
                _ => match self.agents.sheet {
                    Some(Sheet::Presets) => {
                        if input.is_empty() {
                            return Ok(String::new());
                        }
                        store(&input, self.agents.setup)?;
                        self.agents.sheet = None;
                        self.select_spot(Spot::Member(0));
                    }
                    Some(Sheet::Tasks(id)) => {
                        let team = desk.team(id).context("The team has ended")?;
                        let command = match tool {
                            Tool::Approve(generation) => {
                                anyhow::ensure!(
                                    input.is_empty(),
                                    "Send or clear the draft before approving"
                                );
                                format!("/approve {generation}")
                            }
                            Tool::Retry => format!("/retry {input}"),
                            Tool::Discard => "/discard".to_string(),
                            Tool::Hire(on) => {
                                reset = false;
                                format!("/hire {}", if on { "on" } else { "off" })
                            }
                            Tool::Submit if input.is_empty() => return Ok(String::new()),
                            Tool::Submit if input.starts_with('/') => {
                                let cmd = input.split_whitespace().next().unwrap_or_default();
                                anyhow::ensure!(
                                    matches!(
                                        cmd,
                                        "/help"
                                            | "/plan"
                                            | "/retry"
                                            | "/approve"
                                            | "/discard"
                                            | "/hire"
                                            | "/memory"
                                            | "/remember"
                                            | "/forget"
                                            | "/limits"
                                            | "/history"
                                            | "/queue"
                                            | "/unqueue"
                                            | "/next"
                                    ),
                                    "Unknown command. Enter a goal or /help"
                                );
                                input.clone()
                            }
                            Tool::Submit
                                if team.board.can_retry && !team.board.awaiting_approval =>
                            {
                                format!("/retry {input}")
                            }
                            Tool::Submit if team.setup.automated => {
                                anyhow::ensure!(
                                    !team.board.can_retry,
                                    "Retry or discard the previous plan first"
                                );
                                format!("/plan {input}")
                            }
                            Tool::Submit => {
                                desk.tell(id, &input)?;
                                return Ok("Sent to the manager".into());
                            }
                            _ => return Ok(String::new()),
                        };
                        let result = desk.run_batch(id, &command)?;
                        return Ok(if result.starts_with("Started batch") {
                            String::new()
                        } else {
                            result
                        });
                    }
                    None => {}
                },
            }
            Ok(String::new())
        })();
        if result.is_ok() && reset {
            self.edit = Default::default();
            self.choice = 0;
        }
        self.agents.notice = result.unwrap_or_else(|e| format!("{e:#}"));
    }

    pub(super) fn sheet_key(
        &mut self,
        sheet: Sheet,
        k: &Keystroke,
        desk: &mut Workspace,
        cx: &App,
    ) {
        match k.key.as_str() {
            "escape" => self.team_tool(Tool::Back, desk),
            "enter" if sheet == Sheet::Presets && self.edit.value().is_empty() => {
                self.team_tool(Tool::Load(self.choice), desk)
            }
            "enter"
                if k.modifiers.control
                    && let Sheet::Tasks(id) = sheet
                    && let Some(t) = desk.team(id) =>
            {
                let action = if !self.edit.value().trim().is_empty() {
                    Tool::Submit
                } else if t.board.awaiting_approval {
                    Tool::Approve(t.generation)
                } else if t.board.can_retry {
                    Tool::Retry
                } else {
                    Tool::Submit
                };
                self.team_tool(action, desk)
            }
            "enter" => self.team_tool(Tool::Submit, desk),
            "up" | "pageup" => {
                self.choice = self
                    .choice
                    .saturating_sub(if k.key == "up" { 1 } else { 10 })
            }
            "down" | "pagedown" => {
                self.choice = self
                    .choice
                    .saturating_add(if k.key == "down" { 1 } else { 10 })
            }
            _ => self.edit.edit(k, cx),
        }
    }
    pub(in crate::view) fn scroll_sheet(&mut self, by: f32) {
        self.wheel += by / 22.;
        self.choice = self
            .choice
            .saturating_add_signed(self.wheel.trunc() as isize);
        self.wheel = self.wheel.fract();
    }

    pub(super) fn draw_sheet(&mut self, sheet: Sheet, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let area = self.size.inset(8.);
        let r = area.center(674., 494.).clamp_inside(area);
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.surface(r);
        let line = |y, h| Rect::new(r.x + INSET, r.y + y, r.w - 2. * INSET, h);
        let head = line(0., 44.);
        let field = line(r.h - 45., 36.);
        let body = line(50., (r.h - 146.).max(20.));
        let foot = line(r.h - 93., 38.);
        let hit = |tool| Target::Agent(Hit::Tool(tool));
        self.button(p, head, "Back  ·  Esc", hit(Tool::Back), Tone::Plain);
        p.rule(r.x + 1., head.bottom(), r.w - 2.);
        p.rule(r.x + 1., foot.y - 2., r.w - 2.);
        let mut labels = Vec::new();
        let mut hint = "Name this team to save it";
        let mut submit = "Save preset";
        let mut meta = String::new();
        let mut end = foot.right();
        match sheet {
            Sheet::Presets => {
                p.title(head, "Team presets", t.text());
                let count = self.agents.presets.len();
                let rows = ((body.h / 48.) as usize).max(1);
                self.choice = self.choice.min(count.saturating_sub(1));
                let first = self.menu_scroll.reveal(self.choice, count, rows);
                for (i, (name, setup)) in self
                    .agents
                    .presets
                    .iter()
                    .enumerate()
                    .skip(first)
                    .take(rows)
                {
                    let row = Rect::new(body.x, body.y + 48. * (i - first) as f32, body.w, 46.);
                    let target = hit(Tool::Load(i));
                    if self.choice == i {
                        p.selected(row)
                    } else if self.hover == Some(target) {
                        p.hovered(row)
                    }
                    let label = Rect::new(row.x + 8., row.y + 3., row.w - 16., 20.);
                    p.title(label, name, t.text());
                    let providers = setup
                        .members()
                        .map(Provider::label)
                        .collect::<Vec<_>>()
                        .join("  ·  ");
                    let mode = if setup.edits {
                        "Edits"
                    } else if setup.automated {
                        "Read only"
                    } else {
                        "Native"
                    };
                    let trees = if setup.worktrees {
                        "  ·  Worktrees"
                    } else {
                        ""
                    };
                    p.note(
                        label.offset(0., 19.),
                        &format!("{providers}   /   {mode}{trees}"),
                        t.dim(true),
                    );
                }
                for i in first..count.min(first + rows) {
                    self.hit(
                        hit(Tool::Load(i)),
                        Rect::new(body.x, body.y + 48. * (i - first) as f32, body.w, 46.),
                    )
                }
                if count == 0 {
                    p.body(
                        line(64., 30.),
                        "Save your current roster and workspace settings below.",
                        t.dim(true),
                    );
                }
                meta = "Folder trust is always reset. Choose a preset to load it.".into();
            }
            Sheet::Tasks(id) => {
                let Some(team) = desk.team(id) else {
                    p.title(head, "Team closed", t.text());
                    return;
                };
                desk.map_shown.set(true);
                let b = &team.board;
                let managed = team.setup.automated;
                let pending = b.awaiting_approval;
                let running = team.running.is_some();
                let title = if pending {
                    "Review plan"
                } else if running {
                    "Task in progress"
                } else {
                    "Team tasks"
                };
                p.title(head, title, t.text());
                if managed {
                    submit = "Plan";
                    hint = "Describe the goal or enter /help";
                    meta = format!(
                        "{} / {} calls  ·  {} min per call",
                        b.turns, b.limits.turns, b.limits.minutes
                    );
                } else {
                    submit = "Send";
                    hint = "Message the manager or use /remember to save a project note";
                }
                if running {
                    end = self.button(p, foot, "Stop", Target::Agent(Hit::Stop(id)), Tone::Plain);
                    hint = "/queue followed by the next goal";
                    submit = "Send";
                } else if pending || b.can_retry {
                    let (label, action) = if pending {
                        ("Approve plan", Tool::Approve(team.generation))
                    } else {
                        ("Retry unfinished", Tool::Retry)
                    };
                    end = self.button(p, foot, label, hit(action), Tone::Main);
                    end = self.button(
                        p,
                        Rect {
                            w: end - foot.x - 4.,
                            ..foot
                        },
                        "Discard plan",
                        hit(Tool::Discard),
                        Tone::Plain,
                    );
                    hint = if pending {
                        "Use /memory to see project notes"
                    } else {
                        "Optional clarification for retry"
                    };
                    submit = if pending { "Send" } else { "Retry" };
                } else if desk.can_add_worker(id) {
                    end = self.button(
                        p,
                        foot,
                        if b.allow_hire {
                            "Revoke hire"
                        } else {
                            "Allow one hire"
                        },
                        hit(Tool::Hire(!b.allow_hire)),
                        Tone::Plain,
                    );
                }
                if !self.agents.notice.is_empty() {
                    labels.push((true, self.agents.notice.clone()))
                }
                if !b.plan.is_empty() {
                    labels.push((true, b.plan.clone()))
                }
                for m in &team.members {
                    if pending && m.number == 0 {
                        continue;
                    }
                    let (_, status, about) = map::standing(desk, m);
                    let task = b.tasks.iter().find(|a| a.worker == m.number);
                    let status = if pending && task.is_some() {
                        "Proposed".to_string()
                    } else {
                        status
                    };
                    let what = task.map_or_else(
                        || m.title.clone(),
                        |a| format!("#{}  {}", m.number, a.title),
                    );
                    labels.push((
                        true,
                        format!("{what}   ·   {}   ·   {status}", m.provider.label()),
                    ));
                    if m.tokens != 0 || m.cost_usd.is_some() {
                        let usd = m
                            .cost_usd
                            .map_or_else(String::new, |v| format!("   ·   ${v:.4}"));
                        labels.push((
                            false,
                            format!("Reported usage   ·   {} tokens{usd}", m.tokens),
                        ));
                    }
                    if let Some(a) = task {
                        labels.push((false, format!("{}{}", dependencies(a), a.brief)))
                    } else if !about.is_empty() && about != m.provider.label() {
                        labels.push((false, about))
                    }
                    if let Some(other) = desk.waiting_on(m.pane).and_then(|id| team.member(id)) {
                        labels.push((false, format!("Waiting for an answer from {}", other.title)));
                    }
                    if !m.report.is_empty() && m.report != b.plan {
                        labels.push((false, m.report.clone()))
                    }
                }
                if !b.notes.is_empty() {
                    labels.push((true, "Project notes".into()));
                    labels.push((false, b.notes.clone()))
                }
                if !b.queue.is_empty() {
                    labels.push((true, "Queued".into()));
                    labels.push((false, b.queue.join("\n")))
                }
                let lines = self.agents.lines.wrap(p, body.w - 8., labels);
                let rows = ((body.h / 22.) as usize).max(1);
                self.choice = self.choice.min(lines.len().saturating_sub(rows));
                for (i, (bold, text)) in lines.iter().skip(self.choice).take(rows).enumerate() {
                    let row = line(50. + i as f32 * 22., 22.);
                    if *bold {
                        p.title(row, text, t.text());
                    } else {
                        p.body(row, text, t.dim(true));
                    }
                }
                if lines.len() > rows {
                    meta = format!(
                        "{}–{} of {}  ·  {meta}",
                        self.choice + 1,
                        self.choice + rows,
                        lines.len()
                    )
                }
            }
        }
        if sheet == Sheet::Presets && !self.agents.notice.is_empty() {
            meta = self.agents.notice.clone()
        }
        p.note(
            Rect {
                w: (end - foot.x - 8.).max(0.),
                ..foot
            },
            &meta,
            t.dim(true),
        );
        let action = if submit == "Retry" {
            Tool::Retry
        } else {
            Tool::Submit
        };
        let end = self.button(p, field, submit, hit(action), Tone::Plain);
        let slot = Rect {
            w: end - field.x - 8.,
            ..field
        };
        p.field(slot);
        self.ime.field = Some(self.edit.draw(p, slot.inset(6.), hint));
    }
}
