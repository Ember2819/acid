//! Review a host-generated patch. Inclusion is attached to hunk boundaries,
//! never the visible row numbers (a side-by-side edit can occupy two rows).
use super::*;
use backend::worktree::{Commit, FileDiff, Selection};
use parts::{FIELD, INSET, Tone};
use std::collections::BTreeSet;

mod diff;
use diff::Row;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Op {
    Apply,
    Test,
    Commit,
    Publish,
    Comment,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Open(Id),
    Refresh,
    Next,
    Previous,
    Cancel,
    Run(Op),
    File(usize),
    ToggleFile(usize),
    Line(usize),
    Toggle(usize),
    Confirm,
    Layout,
}
#[derive(Default)]
pub(super) struct Review {
    id: Id,
    loading: Option<Task<()>>,
    selection: Option<Selection>,
    files: Vec<FileDiff>,
    overlap: BTreeSet<String>,
    rows: Vec<Row>,
    tree: Vec<(usize, bool)>,
    current: usize,
    at: usize,
    first: usize,
    horizontal: usize,
    all_lines: bool,
    prompt: Option<Op>,
    run: Option<Op>,
    message: String,
    test: Option<&'static str>,
    commit: Option<Commit>,
    title: String,
    published: bool,
}
enum Outcome {
    Loaded(Selection, BTreeSet<String>, Option<&'static str>, bool),
    Committed(Commit),
    Message(String),
}
impl Review {
    pub(super) fn typing(&self) -> bool {
        matches!(self.prompt, Some(Op::Commit | Op::Comment))
    }
    fn invalidate(&mut self) {
        self.prompt = None;
        self.message.clear();
        self.commit = None;
        self.published = false;
    }
    fn active(&mut self, index: usize) {
        self.current = index;
        self.first = 0;
        self.at = 0;
        self.horizontal = 0;
        self.rows.clear();
        if let (Some(s), Some(f)) = (&self.selection, self.files.get(index)) {
            self.rows = diff::rows(&s.patch, f, self.all_lines);
        }
    }
    fn finish(&mut self, op: Option<Op>, result: Result<Outcome>) {
        self.run = None;
        self.loading = None;
        self.message = match result {
            Err(e) => format!("{e:#}"),
            Ok(Outcome::Message(text)) => {
                self.published |= op == Some(Op::Publish);
                text
            }
            Ok(Outcome::Committed(c)) => {
                let msg = format!("Committed on {} · your checkout is unchanged", c.branch);
                self.published = false;
                self.commit = Some(c);
                msg
            }
            Ok(Outcome::Loaded(s, overlap, test, failed)) => {
                self.overlap = overlap;
                self.test = test;
                self.files = FileDiff::parse(&s.patch);
                let mut parent = "";
                for (i, file) in self.files.iter().enumerate() {
                    let next = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
                    if !next.is_empty() && next != parent {
                        self.tree.push((i, true));
                    }
                    parent = next;
                    self.tree.push((i, false));
                }
                self.selection = Some(s);
                self.active(0);
                if self.files.is_empty() {
                    "No changes since this worker started".into()
                } else if failed {
                    "Some worker changes could not be checked for overlap".into()
                } else {
                    String::new()
                }
            }
        }
    }
    fn toggle(&mut self, keys: &[usize]) {
        if let Some(s) = &mut self.selection {
            let exclude = keys.iter().all(|k| !s.excluded.contains(k));
            for &key in keys {
                if exclude {
                    s.excluded.insert(key);
                } else {
                    s.excluded.remove(&key);
                }
            }
            self.invalidate();
        }
    }
}

impl View {
    pub(super) fn open_review(&mut self, id: Id, desk: &Workspace) {
        self.show_menu(Menu::Review, desk);
        let id = desk
            .team(id)
            .and_then(|t| {
                t.member(id)
                    .filter(|m| m.checkout.is_some())
                    .or_else(|| t.members.iter().find(|m| m.checkout.is_some()))
            })
            .map_or(0, |m| m.pane);
        self.review = Review {
            id,
            all_lines: self.size.w < 810.,
            ..Default::default()
        };
    }
    pub(super) fn schedule_review(&mut self, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Review) {
            self.review = Review::default();
            return;
        }
        let r = &self.review;
        if r.loading.is_some()
            || (r.run.is_none() && (r.selection.is_some() || !r.message.is_empty()))
        {
            return;
        }
        let desk = self.workspace.read(cx);
        let files = desk.files();
        let id = r.id;
        let Some(tree) = desk.member(id).and_then(|m| m.checkout.clone()) else {
            self.review.message = "Select a worker with a Git worktree.".into();
            return;
        };
        let siblings: Vec<_> = desk
            .team(id)
            .into_iter()
            .flat_map(|t| &t.members)
            .filter(|m| m.pane != id)
            .filter_map(|m| Some((m.pane, m.checkout.clone()?)))
            .collect();
        let local = desk.far().is_none();
        let op = r.run;
        let test = r.test;
        let title = r.title.clone();
        let commit = r.commit.clone();
        let selection = r.selection.clone();
        self.review.loading = Some(cx.spawn(async move |weak, cx| {
            let result = smol::unblock(move || -> Result<Outcome> {
                let Some(selected) = selection else {
                    let patch = files.review(id, &tree, None)?;
                    let mut overlap = BTreeSet::new();
                    let mut failed = false;
                    for (worker, other) in siblings {
                        if let Ok(changes) = files.review(worker, &other, None) {
                            overlap.extend(FileDiff::parse(&changes).into_iter().map(|f| f.path));
                        } else {
                            failed = true
                        }
                    }
                    return Ok(Outcome::Loaded(
                        Selection {
                            patch,
                            excluded: BTreeSet::new(),
                        },
                        overlap,
                        local.then(|| tree.test_command()).flatten(),
                        failed,
                    ));
                };
                let text = match op {
                    Some(Op::Apply) => {
                        files.review(id, &tree, Some(selected))?;
                        "Applied selected changes · unstaged".into()
                    }
                    Some(Op::Test) if local => tree.verify(
                        &selected,
                        test.context("No supported test runner detected")?,
                    )?,
                    Some(Op::Commit) if local => {
                        return tree
                            .commit_selection(&selected, &title)
                            .map(Outcome::Committed);
                    }
                    Some(Op::Publish) if local => {
                        tree.publish(&commit.context("Commit this selection first")?)?
                    }
                    _ => anyhow::bail!("Action unavailable for this checkout"),
                };
                Ok(Outcome::Message(text))
            })
            .await;
            let _ = weak.update(cx, |v, cx| {
                v.review.finish(op, result);
                cx.notify()
            });
        }));
    }
    pub(super) fn review_click(&mut self, hit: Hit, desk: &mut Workspace) {
        let id = self.review.id;
        if self.review.run.is_some() {
            return;
        }
        if self.review.prompt.is_some() && !matches!(hit, Hit::Confirm | Hit::Cancel) {
            return;
        }
        match hit {
            Hit::Open(id) => self.open_review(id, desk),
            Hit::Refresh => self.open_review(id, desk),
            Hit::Cancel => {
                self.review.prompt = None;
                self.edit = Default::default()
            }
            Hit::File(i) => self.review.active(i),
            Hit::Layout => {
                self.review.all_lines = !self.review.all_lines;
                self.review.active(self.review.current)
            }
            Hit::ToggleFile(i) => {
                if let Some(f) = self.review.files.get(i) {
                    let keys = f.keys().collect::<Vec<_>>();
                    self.review.toggle(&keys);
                }
            }
            Hit::Toggle(key) => self.review.toggle(&[key]),
            Hit::Line(i) => self.review.at = i,
            Hit::Run(op) if !self.review.files.is_empty() => {
                if desk.far().is_some() && !matches!(op, Op::Comment | Op::Apply) {
                    return;
                }
                if op == Op::Test && self.review.test.is_none() {
                    self.review.message = "No supported test runner detected".into();
                    return;
                }
                if op == Op::Publish && (self.review.published || self.review.commit.is_none()) {
                    return;
                }
                self.review.prompt = Some(op);
                self.edit = Default::default();
            }
            Hit::Run(_) => {}
            Hit::Confirm => {
                if !self.edit.ready() {
                    return;
                }
                let Some(op) = self.review.prompt else { return };
                let input = self.edit.value().trim();
                if self.review.typing() && input.is_empty() {
                    return;
                }
                if op == Op::Comment {
                    let file = &self.review.files[self.review.current];
                    let row = self.review.rows.get(self.review.at);
                    let location =
                        row.map_or_else(|| file.path.clone(), |row| row.location(&file.path));
                    let message = format!("Review comment on {location}\n{input}");
                    let result = if desk.managed_member(id).is_some() {
                        desk.run_batch(id, &message).map(|_| ())
                    } else {
                        desk.tell(id, &message)
                    };
                    self.review.message = result.map_or_else(
                        |e| e.to_string(),
                        |_| format!("Sent to worker · {location}"),
                    );
                } else {
                    if op == Op::Commit {
                        self.review.title = input.into()
                    }
                    self.review.run = Some(op);
                    self.review.message.clear();
                }
                self.edit = Default::default();
                self.review.prompt = None;
            }
            Hit::Previous | Hit::Next => {
                let ids: Vec<_> = desk
                    .team(id)
                    .into_iter()
                    .flat_map(|t| &t.members)
                    .filter(|m| m.checkout.is_some())
                    .map(|m| m.pane)
                    .collect();
                if let Some(i) = ids.iter().position(|&n| n == id) {
                    self.open_review(
                        ids[(i + if hit == Hit::Next { 1 } else { ids.len() - 1 }) % ids.len()],
                        desk,
                    )
                }
            }
        }
    }
    pub(super) fn scroll_review(&mut self, by: f32) {
        self.wheel += by / 20.;
        self.review.first = self
            .review
            .first
            .saturating_add_signed(self.wheel.trunc() as isize);
        self.wheel = self.wheel.fract();
    }
    pub(super) fn review_key(&mut self, k: &Keystroke, desk: &mut Workspace, cx: &App) {
        let key = k.key.as_str();
        if self.review.prompt.is_some() {
            match key {
                "escape" => self.review_click(Hit::Cancel, desk),
                "enter" => self.review_click(Hit::Confirm, desk),
                _ if self.review.typing() => self.edit.edit(k, cx),
                _ => {}
            }
            return;
        }
        let count = self.review.files.len();
        let i = self.review.current;
        let hit = match key {
            "escape" if self.review.run.is_none() => return self.hide_menu(desk),
            "r" => Hit::Refresh,
            "enter" if k.modifiers.control => Hit::Run(Op::Apply),
            "tab" if k.modifiers.shift => Hit::Previous,
            "tab" => Hit::Next,
            "t" => Hit::Run(Op::Test),
            "c" => Hit::Run(Op::Comment),
            "b" => Hit::Run(Op::Commit),
            "p" => Hit::Run(Op::Publish),
            "d" => Hit::Layout,
            "f" => Hit::ToggleFile(i),
            "space" if let Some(row) = self.review.rows.get(self.review.at) => Hit::Toggle(row.key),
            "[" if count > 0 => Hit::File((i + count - 1) % count),
            "]" if count > 0 => Hit::File((i + 1) % count),
            "up" | "down" | "home" | "end" | "pageup" | "pagedown" => {
                let by = match key {
                    "up" => -1,
                    "down" => 1,
                    "pageup" => -16,
                    "pagedown" => 16,
                    "home" => -isize::MAX,
                    _ => isize::MAX,
                };
                let at = self
                    .review
                    .at
                    .saturating_add_signed(by)
                    .min(self.review.rows.len().saturating_sub(1));
                if at < self.review.first || at >= self.review.first + 14 {
                    self.review.first = at.saturating_sub(6)
                }
                Hit::Line(at)
            }
            "left" => {
                self.review.horizontal = self.review.horizontal.saturating_sub(10);
                return;
            }
            "right" => {
                self.review.horizontal = (self.review.horizontal + 10).min(2_097_152);
                return;
            }
            _ => return,
        };
        self.review_click(hit, desk);
    }

    pub(super) fn draw_review(&mut self, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let area = self.size.inset(8.);
        let r = area.center(1220., 820.).clamp_inside(area).rounded();
        if self.review.run.is_none() {
            self.hit(Target::Dismiss, self.size)
        }
        self.hit(Target::Menu, r);
        p.surface(r);
        let line = |y, h| Rect::new(r.x + INSET, y, r.w - 2. * INSET, h);
        let id = self.review.id;
        let member = desk.member(id);
        let report = member
            .map(|m| m.report.as_str())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                desk.control
                    .mail
                    .log()
                    .iter()
                    .rev()
                    .find(|m| {
                        m.from == Some(id) && desk.team(id).is_some_and(|t| t.manager() == m.to)
                    })
                    .map(|m| m.text.as_str())
            });
        let head = line(r.y, FIELD);
        let mut end = head.right();
        for (label, hit) in [
            ("Next worker", Hit::Next),
            ("Refresh", Hit::Refresh),
            (
                if self.review.all_lines {
                    "Split"
                } else {
                    "Unified"
                },
                Hit::Layout,
            ),
        ] {
            if end - head.x > 260. {
                end = self.button(
                    p,
                    Rect {
                        w: end - head.x,
                        ..head
                    },
                    label,
                    Target::Review(hit),
                    Tone::Plain,
                ) - 5.;
            }
        }
        let name = member.map_or("Review", |m| m.title.as_str());
        let total = self
            .review
            .files
            .iter()
            .map(|f| f.keys().count())
            .sum::<usize>();
        let picked = total
            - self
                .review
                .selection
                .as_ref()
                .map_or(0, |s| s.excluded.len());
        p.title(
            Rect {
                w: end - head.x,
                ..head
            },
            &format!("{name}   ·   {picked} / {total} changes"),
            t.text(),
        );
        let mut y = head.bottom();
        if let Some(tree) = member.and_then(|m| m.checkout.as_ref()) {
            let combined = desk.team(id).is_some_and(|team| {
                team.board
                    .tasks
                    .iter()
                    .any(|a| member.is_some_and(|m| m.number == a.worker) && !a.needs.is_empty())
            });
            let info = if combined {
                "Includes dependencies"
            } else {
                "Base"
            };
            p.note(
                line(y, 21.),
                &format!(
                    "{}   ·   {info} {}   →   {}",
                    tree.branch,
                    tree.base.chars().take(8).collect::<String>(),
                    crate::terminal::short_path(&tree.root)
                ),
                t.accent,
            );
            y += 23.;
        }
        if let Some(text) = report {
            p.note(
                line(y, 21.),
                &format!("Worker report   ·   {}", text.lines().next().unwrap_or("")),
                t.dim(true),
            );
            y += 23.;
        }
        p.rule(r.x + 1., y, r.w - 2.);
        let foot = line(r.bottom() - 48., 46.);
        let note = foot.offset(0., -32.);
        let body = Rect::new(r.x + 1., y + 3., r.w - 2., (note.y - y - 5.).max(0.));
        self.draw_diff(body, p);
        p.rule(r.x + 1., note.y, r.w - 2.);
        let summary = Rect { h: 30., ..note };
        let message = if self.review.loading.is_some() {
            if self.review.run.is_some() {
                "Working…"
            } else {
                "Reading Git changes…"
            }
        } else if self.review.message.is_empty() {
            if self
                .review
                .files
                .iter()
                .any(|f| self.review.overlap.contains(&f.path))
            {
                "Overlap · another worker changed a marked file. Check both patches before applying."
            } else {
                "[ ] files    F toggle file    Space toggle hunk    C comment    D switch diff"
            }
        } else {
            &self.review.message
        };
        p.note(summary, message, t.dim(true));
        if let Some(op) = self.review.prompt {
            let label = match op {
                Op::Apply => "Confirm apply",
                Op::Test => "Run tests",
                Op::Comment => "Send",
                Op::Commit => "Create branch",
                Op::Publish => "Push & open PR",
            };
            let end = self.button(p, foot, label, Target::Review(Hit::Confirm), Tone::Main);
            let end = self.button(
                p,
                Rect {
                    w: end - foot.x - 6.,
                    ..foot
                },
                "Cancel",
                Target::Review(Hit::Cancel),
                Tone::Plain,
            );
            let slot = Rect {
                w: (end - foot.x - 8.).max(0.),
                h: 32.,
                y: foot.y + 7.,
                ..foot
            };
            let text = match op {
                Op::Apply => format!("Apply {picked} changes to your original checkout?"),
                Op::Test => format!(
                    "Run {} on the selected patch? Uses your account.",
                    self.review.test.unwrap_or("tests")
                ),
                Op::Comment => self.review.rows.get(self.review.at).map_or_else(
                    || "Comment".into(),
                    |row| {
                        format!(
                            "Comment on {}",
                            row.location(&self.review.files[self.review.current].path)
                        )
                    },
                ),
                Op::Commit => "Commit title · new local branch from base".into(),
                Op::Publish => format!(
                    "Push {} to origin and open a draft PR?",
                    self.review.commit.as_ref().unwrap().branch
                ),
            };
            if self.review.typing() {
                p.field(slot);
                self.ime.field = Some(self.edit.draw(p, slot.inset(5.), &text));
            } else {
                p.body(slot, &text, t.ansi[3]);
            }
        } else if self.review.run.is_none() && total > 0 {
            let mut end = foot.right();
            let next = if self.review.commit.is_some() && !self.review.published {
                ("Draft PR", Op::Publish)
            } else {
                ("Commit…", Op::Commit)
            };
            for (label, op) in [
                ("Apply changes", Op::Apply),
                next,
                ("Run tests", Op::Test),
                ("Comment", Op::Comment),
            ] {
                if desk.far().is_some() && !matches!(op, Op::Apply | Op::Comment) {
                    continue;
                }
                if op == Op::Test && self.review.test.is_none() {
                    continue;
                }
                if end - foot.x < 100. {
                    break;
                }
                let tone = if op == Op::Apply {
                    Tone::Main
                } else {
                    Tone::Plain
                };
                end = self.button(
                    p,
                    Rect {
                        w: end - foot.x,
                        ..foot
                    },
                    label,
                    Target::Review(Hit::Run(op)),
                    tone,
                ) - 4.;
            }
        }
    }
}
