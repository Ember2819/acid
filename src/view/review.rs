//! Review the actual worker checkout, including edits the worker has not
//! committed. Only the exact patch shown can be applied by the session host.
use super::*;
use parts::{FIELD, INSET, Tone};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Open(Id),
    Refresh,
    Apply,
    Next,
    Previous,
    Cancel,
}
#[derive(Default)]
pub(super) struct Review {
    id: Id,
    loading: Option<Task<()>>,
    patch: Option<String>,
    lines: Vec<String>,
    summary: String,
    first: usize,
    horizontal: usize,
    confirm: bool,
    applying: bool,
    done: bool,
    message: Option<String>,
}

impl Review {
    fn loaded(&mut self, result: Result<String>, applying: bool) {
        self.applying = false;
        self.done = applying;
        self.message = match result {
            Err(e) => Some(format!("{e:#}")),
            Ok(_) if applying => {
                Some("Applied to the original checkout. Changes are unstaged.".into())
            }
            Ok(diff) => {
                let mut files = 0;
                let mut hunk = false;
                let mut added = 0;
                let mut removed = 0;
                self.lines = diff
                    .lines()
                    .map(|line| {
                        if line.starts_with("diff --git ") {
                            hunk = false;
                            files += 1;
                        }
                        if line.starts_with("@@ ") {
                            hunk = true;
                        }
                        if hunk && line.starts_with('+') {
                            added += 1;
                        }
                        if hunk && line.starts_with('-') {
                            removed += 1;
                        }
                        line.replace('\t', "    ").replace(char::is_control, "�")
                    })
                    .collect();
                self.summary = format!(
                    "{files} {}    +{added}   −{removed}",
                    if files == 1 { "file" } else { "files" }
                );
                self.patch = Some(diff);
                self.done = self.lines.is_empty();
                self.done
                    .then(|| "No changes since this worker started".into())
            }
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
            ..Default::default()
        };
    }
    pub(super) fn schedule_review(&mut self, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Review) {
            self.review = Review::default();
            return;
        }
        if self.review.loading.is_some() || self.review.done {
            return;
        }
        let desk = self.workspace.read(cx);
        let files = desk.files();
        let id = self.review.id;
        let Some(tree) = desk.member(id).and_then(|m| m.checkout.clone()) else {
            self.review.message =
                Some("Select a team with Git worktrees to review a worker’s changes.".into());
            self.review.done = true;
            return;
        };
        let applying = self.review.applying;
        let approved = if applying {
            self.review.patch.clone()
        } else {
            None
        };
        self.review.loading = Some(cx.spawn(async move |weak, cx| {
            let result = smol::unblock(move || files.review(id, &tree, approved)).await;
            let _ = weak.update(cx, |v, cx| {
                v.review.loaded(result, applying);
                cx.notify();
            });
        }));
    }
    pub(super) fn review_click(&mut self, hit: Hit, desk: &Workspace) {
        if self.review.applying {
            return;
        }
        let id = self.review.id;
        match hit {
            Hit::Open(id) => self.open_review(id, desk),
            Hit::Refresh => self.open_review(id, desk),
            Hit::Cancel => self.review.confirm = false,
            Hit::Apply if self.review.patch.is_some() && !self.review.done => {
                if self.review.confirm {
                    self.review.applying = true;
                    self.review.confirm = false;
                    self.review.loading = None;
                } else {
                    self.review.confirm = true;
                }
            }
            Hit::Apply => {}
            Hit::Next | Hit::Previous => {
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
                    );
                }
            }
        }
    }
    pub(super) fn scroll_review(&mut self, by: f32) {
        self.wheel += by / 20.;
        let step = self.wheel.trunc();
        self.wheel -= step;
        self.review.first = self.review.first.saturating_add_signed(step as isize);
    }
    pub(super) fn review_key(&mut self, k: &Keystroke, desk: &mut Workspace) {
        let key = k.key.as_str();
        match key {
            "escape" if self.review.confirm => self.review.confirm = false,
            "escape" if !self.review.applying => self.hide_menu(desk),
            "r" => self.review_click(Hit::Refresh, desk),
            "enter" if k.modifiers.control || self.review.confirm => {
                self.review_click(Hit::Apply, desk)
            }
            "tab" => self.review_click(
                if k.modifiers.shift {
                    Hit::Previous
                } else {
                    Hit::Next
                },
                desk,
            ),
            "up" => self.scroll_review(-20.),
            "down" => self.scroll_review(20.),
            "pageup" => self.scroll_review(-400.),
            "pagedown" => self.scroll_review(400.),
            "home" => self.review.first = 0,
            "end" => self.review.first = usize::MAX,
            "left" => self.review.horizontal = self.review.horizontal.saturating_sub(10),
            "right" => {
                self.review.horizontal = (self.review.horizontal + 10).min(
                    self.review
                        .lines
                        .iter()
                        .map(|s| s.chars().count().saturating_sub(1))
                        .max()
                        .unwrap_or(0),
                )
            }
            _ => {}
        }
    }
    pub(super) fn draw_review(&mut self, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let r = self
            .size
            .inset(8.)
            .center(900., 670.)
            .clamp_inside(self.size.inset(8.))
            .rounded();
        if !self.review.applying {
            self.hit(Target::Dismiss, self.size);
        }
        self.hit(Target::Menu, r);
        p.surface(r);
        let line = |y, h| Rect::new(r.x + INSET, y, r.w - 2. * INSET, h);
        let id = self.review.id;
        let member = desk.member(id);
        let name = member.map_or("Worker changes", |m| &m.title);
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
        let end = self.button(
            p,
            head,
            "Next worker",
            Target::Review(Hit::Next),
            Tone::Plain,
        );
        let end = self.button(
            p,
            Rect {
                w: end - head.x - 6.,
                ..head
            },
            "Refresh",
            Target::Review(Hit::Refresh),
            Tone::Plain,
        );
        let head = Rect {
            w: end - head.x - 12.,
            ..head
        };
        let w = p.note_end(head, &self.review.summary, t.dim(false));
        p.title(Rect { w, ..head }, name, t.text());
        let mut y = head.bottom();
        if let Some(c) = member.and_then(|m| m.checkout.as_ref()) {
            p.note(
                line(y, 22.),
                &format!("{}   →   {}", c.branch, c.root.display()),
                t.accent,
            );
            y += 24.;
        }
        if let Some(team) = desk.team(id)
            && team.setup.edits
            && team
                .board
                .tasks
                .iter()
                .any(|a| member.is_some_and(|m| m.number == a.worker) && !a.needs.is_empty())
        {
            p.note(
                line(y, 22.),
                "Combined diff · includes any changes received from prerequisite workers",
                t.dim(false),
            );
            y += 24.;
        }
        let foot = line(r.bottom() - FIELD, FIELD);
        p.rule(r.x + 1., y, r.w - 2.);
        let body = Rect::new(r.x + 1., y + 4., r.w - 2., foot.y - y - 8.);
        let wrap = (body.w / 8.5).max(8.) as usize;
        let mut info = vec![];
        if let Some(text) = report {
            for row in text.lines() {
                let chars: Vec<_> = row.chars().collect();
                for chunk in chars.chunks(wrap) {
                    info.push(chunk.iter().collect::<String>());
                }
            }
            info.push(String::new());
        }
        let count = self.review.lines.len() + info.len();
        let rows = (body.h / 20.) as usize;
        self.review.first = self.review.first.min(count.saturating_sub(rows));
        let first = self.review.first;
        p.clip(body, |p| {
            for i in first..(first + rows).min(count) {
                let slot = line(body.y + (i - first) as f32 * 20., 20.);
                if i < info.len() {
                    p.body(slot, &info[i], t.text());
                    continue;
                }
                let text = &self.review.lines[i - info.len()];
                let color = if text.starts_with('+') {
                    t.ansi[2]
                } else if text.starts_with('-') {
                    t.ansi[1]
                } else if text.starts_with("@@") || text.starts_with("diff ") {
                    t.accent
                } else {
                    t.dim(true)
                };
                if text.starts_with(['+', '-']) {
                    p.tint(slot, 0., 0.036);
                }
                let slice: String = text
                    .chars()
                    .skip(self.review.horizontal)
                    .take(wrap * 2)
                    .collect();
                let shaped = p.mono_line(&slice, 13., color);
                let _ = shaped.paint(
                    gpui::point(px(slot.x), px(slot.y)),
                    px(20.),
                    gpui::TextAlign::Left,
                    None,
                    p.window,
                    p.cx,
                );
            }
        });
        p.scroll_thumb(
            body,
            first as f32 * 20.,
            count.saturating_sub(first + rows) as f32 * 20.,
        );
        p.rule(r.x + 1., foot.y, r.w - 2.);
        if self.review.applying || self.review.patch.is_none() && self.review.message.is_none() {
            p.note(
                foot,
                if self.review.applying {
                    "Applying…"
                } else {
                    "Reading Git changes…"
                },
                t.dim(false),
            );
        } else if let Some(text) = &self.review.message {
            p.note(foot, text, t.text());
        } else if self.review.confirm {
            let end = self.button(
                p,
                foot,
                "Confirm apply",
                Target::Review(Hit::Apply),
                Tone::Main,
            );
            let end = self.button(
                p,
                Rect {
                    w: end - foot.x - 8.,
                    ..foot
                },
                "Cancel",
                Target::Review(Hit::Cancel),
                Tone::Plain,
            );
            p.body(
                Rect {
                    w: end - foot.x - 8.,
                    ..foot
                },
                "Apply these changes to the original checkout?",
                t.ansi[3],
            );
        } else {
            let end = self.button(
                p,
                foot,
                "Apply changes",
                Target::Review(Hit::Apply),
                Tone::Main,
            );
            p.note(
                Rect {
                    w: end - foot.x - 8.,
                    ..foot
                },
                "Tab switches workers   ·   Arrows scroll   ·   Ctrl Enter to apply",
                t.dim(false),
            );
        }
    }
}
