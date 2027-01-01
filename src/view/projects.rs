use super::*;
use crate::{commands::Command, icons::Icon, terminal::short_path};
use parts::Tone;
impl View {
    pub(super) fn project_commands(&self) -> Vec<Command> {
        self.projects
            .iter()
            .enumerate()
            .map(|(i, p)| {
                Command::new(
                    Action::Project(i),
                    format!("Open project · {}   {}", p.name(), short_path(&p.directory)),
                    "",
                    Icon::Sessions,
                )
            })
            .collect()
    }
    pub(super) fn manage_project(
        &mut self,
        action: Action,
        desk: &mut Workspace,
        cx: &mut Context<Workspace>,
    ) -> Result<()> {
        use Action::*;
        anyhow::ensure!(desk.far().is_none(), "Open Projects from a local session");
        if action == PinProject {
            anyhow::ensure!(!desk.ephemeral, "Pin a named session");
            let remove = crate::projects::pinned(&desk.name)?;
            let dir = desk
                .team(self.selected(desk))
                .map(|t| t.directory.clone())
                .unwrap_or_else(|| desk.new_directory());
            let item = crate::projects::Project {
                // An offline or deleted directory must still be unpinnable.
                directory: if remove { dir } else { dir.canonicalize()? },
                session: desk.name.clone(),
            };
            item.save(remove)?;
            self.flash(
                if remove {
                    "Project unpinned"
                } else {
                    "Project saved"
                },
                cx,
            );
            return Ok(());
        }
        if action == Projects {
            self.show_menu(Menu::Projects, desk);
            return Ok(());
        }
        let item = match action {
            Project(i) => self.projects.get(i).context("Project closed")?.clone(),
            AddProject => {
                let new = crate::projects::Project::folder(self.edit.value().trim())?;
                if let Some(p) = self.projects.iter().find(|p| p.directory == new.directory) {
                    p.clone()
                } else {
                    new.save(false)?;
                    new
                }
            }
            _ => return Ok(()),
        };
        anyhow::ensure!(item.directory.is_dir(), "The project folder is unavailable");
        if item.session != desk.name || desk.ephemeral {
            desk.open_on(item.session, None, None, true, Some(item.directory), cx);
            self.hold = Some(Hold::Switching);
        }
        Ok(())
    }
    pub(super) fn draw_projects(&mut self, desk: &Workspace, p: &mut Paint) {
        let area = self.size.inset(6.);
        let r = Rect {
            w: area.w.min(360.),
            ..area
        };
        let line = |y, h| Rect::new(r.x + 14., r.y + y, r.w - 28., h);
        let t = p.theme;
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.surface(r);
        let head = line(4., 42.);
        p.title(head, "Projects", t.text());
        let pinned = self.projects.iter().any(|p| p.session == desk.name);
        if !desk.ephemeral {
            self.button(
                p,
                head,
                if pinned {
                    "Unpin session"
                } else {
                    "Pin this session"
                },
                Target::Action(Action::PinProject),
                Tone::Plain,
            );
        }
        let field = line(48., 34.);
        p.field(field);
        self.ime.field = Some(self.edit.draw(
            p,
            field.inset(6.),
            "Find a project or enter a folder path…",
        ));
        let items = self.items(desk);
        let count = items.len();
        self.choice = self.choice.min(count.saturating_sub(1));
        let rows = (((r.h - 155.) / 52.) as usize).max(1);
        let first = self.menu_scroll.reveal(self.choice, count, rows);
        let foot = line(r.h - 52., 40.);
        if count == 0 {
            p.body(
                line(105., 22.),
                "Pin this session to keep its layout and agents.",
                t.text(),
            );
            p.note(
                line(130., 24.),
                "Use a path like ~/code/atlas to open another folder.",
                t.dim(true),
            );
        }
        for (index, item) in items.iter().enumerate().skip(first).take(rows) {
            let slot = line(95. + (index - first) as f32 * 52., 48.);
            let target = Target::Action(item.action);
            self.hit(target, slot);
            if index == self.choice {
                p.selected(slot)
            } else if self.hover == Some(target) {
                p.hovered(slot)
            }
            let label = Rect::new(slot.x + 9., slot.y + 4., slot.w - 18., 20.);
            if let Action::Project(i) = item.action {
                let project = &self.projects[i];
                let current = project.session == desk.name && !desk.ephemeral;
                let w = p.note_end(
                    label,
                    if current { "Current" } else { &project.session },
                    if current { t.accent } else { t.dim(false) },
                );
                p.title(Rect { w, ..label }, &project.name(), t.text());
                p.identifier(
                    label.offset(0., 20.),
                    &short_path(&project.directory),
                    12.,
                    gpui::FontWeight::NORMAL,
                    t.dim(true),
                );
            } else {
                p.title(label, "Open and save folder", t.text());
                p.note(label.offset(0., 20.), self.edit.value(), t.dim(true));
            }
        }
        p.rule(foot.x, foot.y, foot.w);
        self.button(
            p,
            foot,
            "Activity inbox",
            Target::Action(Action::Inbox),
            Tone::Plain,
        );
        p.note(
            Rect {
                w: foot.w - 110.,
                ..foot
            },
            "Enter to open  ·  Esc to close",
            t.dim(false),
        );
    }
}
