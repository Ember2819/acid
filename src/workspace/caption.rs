//! A tab has a user-editable name. Each shell in a split also has a distinct
//! title and an address in layout order, independent of its lifetime.
use super::Workspace;
use crate::layout::{Id, Tree};

pub struct Caption {
    pub number: String,
    pub title: String,
    pub detail: String,
    pub group: String,
}

/// A shell often sets its OSC title to user@host:directory. The general
/// terminal label drops paths and long titles, but the tab can scroll the
/// whole identifier. Leave command lines and ordinary paths to that fallback.
fn host_title(title: &str) -> bool {
    let address = title.split_once(':').map_or(title, |(name, _)| name);
    let host = match address.split_once('@') {
        Some((user, host)) if !user.is_empty() && !user.contains(['/', ' ']) => host,
        None if address.contains('.') => address,
        _ => return false,
    };
    !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

impl Workspace {
    /// The tab strip and rename field describe the whole group.
    pub fn tab_caption(&self, active: Id) -> Caption {
        let tab = self
            .layout
            .tab_for(active)
            .expect("a live terminal has a tab");
        self.describe(active, tab, None)
    }

    /// A grid tile, a search result and a floating window refer to one PTY.
    pub fn caption(&self, id: Id) -> Caption {
        let tab = self.layout.tab_for(id).expect("a live terminal has a tab");
        let tree = &self.layout.tabs[tab].tree;
        let pane = match tree {
            Tree::Leaf(_) => None,
            Tree::Split { .. } => tree.pane_index(id),
        };
        self.describe(id, tab, pane)
    }

    pub fn describe(&self, id: Id, tab: usize, pane: Option<usize>) -> Caption {
        let t = &self.terms[&id];
        let member = self.member(id);
        let label = if let Some(node) = member {
            node.title.as_str()
        } else if let Some(provider) = t.cli {
            provider.label()
        } else if pane.is_none() && host_title(&t.title) {
            &t.title
        } else {
            t.label()
        };
        let mut caption = Caption::new(
            tab,
            pane,
            &self.layout.tabs[tab].name,
            &t.process,
            label,
            t.path(),
        );
        if let Some(member) = member {
            caption.detail = if self.batch_status(id).is_some() {
                format!("{}  ·  {}", member.provider.label(), member.phase.label())
            } else if t.cli.is_some() {
                // The icon says which agent it is, so the task can take its place.
                let task = self.task(id);
                let about = task.map_or(member.provider.label(), |task| &task.title);
                let status = task
                    .filter(|_| t.program.resting())
                    .and_then(|task| task.stage.ended())
                    .map_or_else(|| self.agent_status(id), str::to_owned);
                format!("{about}  ·  {status}")
            } else {
                t.process.clone()
            };
        }
        caption
    }
}

impl Caption {
    fn new(
        tab: usize,
        pane: Option<usize>,
        name: &str,
        process: &str,
        label: &str,
        path: String,
    ) -> Self {
        let name = if crate::terminal::visible_label(name) {
            name
        } else {
            ""
        };
        let folder = path
            .rsplit('/')
            .next()
            .filter(|s| crate::terminal::visible_label(s))
            .unwrap_or("/");
        let shell = matches!(
            process,
            "bash" | "zsh" | "sh" | "nu" | "fish" | "dash" | "ksh" | "elvish" | "xonsh"
        );
        let title = if pane.is_none() && !name.is_empty() {
            name
        } else if shell && label == process {
            folder
        } else {
            label
        };
        let group = if pane.is_some() && name != title {
            name
        } else {
            ""
        };
        let mut number = format!("{:02}", tab + 1);
        if let Some(i) = pane {
            number.push('.');
            number.push_str(&(i + 1).to_string());
        }
        Self {
            number,
            title: title.to_owned(),
            detail: if title == folder {
                label.to_owned()
            } else {
                path
            },
            group: group.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_titles_keep_long_hostnames_and_remote_paths() {
        assert!(host_title("sam@build-03.internal.example:~/projects/atlas"));
        assert!(host_title("sam@build-03: ~"));
        assert!(host_title(
            "edge-01.cluster-01234567890123456789.internal.example"
        ));
        for title in [
            "",
            "vim src/main.rs",
            "/home/me/project",
            "git status @repo",
            "@:~/src",
        ] {
            assert!(!host_title(title));
        }
    }

    #[test]
    fn names_follow_the_group_and_each_split_keeps_its_title() {
        let caption =
            |pane, label| Caption::new(1, pane, "Atlas", "bash", label, "~/src/api".into());
        let tab = caption(None, "Tests");
        assert_eq!(
            (&*tab.number, &*tab.title, &*tab.detail),
            ("02", "Atlas", "~/src/api")
        );
        let left = caption(Some(0), "Tests");
        assert_eq!(
            (&*left.number, &*left.title, &*left.group),
            ("02.1", "Tests", "Atlas")
        );
        let right = caption(Some(1), "bash");
        assert_eq!(
            (&*right.number, &*right.title, &*right.detail),
            ("02.2", "api", "bash")
        );
        assert!(caption(Some(2), "Atlas").group.is_empty());
    }

    #[test]
    fn unlabeled_shells_use_their_folder_and_editors_use_their_program() {
        let caption = |process| Caption::new(99, None, "", process, process, "/".into());
        assert_eq!(caption("fish").title, "/");
        assert_eq!(caption("nvim").title, "nvim");
        assert_eq!(caption("nvim").number, "100");
    }
}
