use crate::{
    agents::Provider,
    icons::Icon,
    layout::{Axis, Edge, Id},
};
use gpui::Keystroke;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    New,
    Agents,
    StartAgent(Provider),
    NewTeam,
    Manager,
    Stats,
    Inventory,
    Inbox,
    Machines,
    Review,
    Overview,
    Split(Axis),
    Zoom,
    BreakOut,
    JoinNext,
    Balance,
    Resize(Edge),
    Float,
    PopOut,
    Dock,
    Sidebar,
    Commands,
    Shortcuts,
    TabAt(usize),
    Preferences,
    Welcome,
    Projects,
    Project(usize),
    PinProject,
    AddProject,
    Reopen,
    BackgroundAlerts,
    Cleanup,
    TeamTasks,
    Sessions,
    Session(usize),
    CreateSession,
    SaveLayout,
    Layouts,
    ApplyLayout(usize),
    Switch,
    NextAlert,
    Rename,
    Find,
    History,
    CopyMode,
    PreviousPrompt,
    NextPrompt,
    SelectOutput,
    Copy,
    Paste,
    SelectAll,
    Bigger,
    Smaller,
    ResetFont,
    ResetInput,
    Next,
    Previous,
    MoveLeft,
    MoveRight,
    Close,
    CloseTab,
    Detach,
    Quit,
    Focus(Id),
    Fullscreen,
    Motion,
}

impl Action {
    /// Repeating navigation or a continuous adjustment is useful. Commands
    /// that change the workspace or paste text require a fresh press.
    pub fn repeatable(self) -> bool {
        matches!(
            self,
            Self::Next
                | Self::Previous
                | Self::MoveLeft
                | Self::MoveRight
                | Self::Resize(_)
                | Self::Bigger
                | Self::Smaller
                | Self::PreviousPrompt
                | Self::NextPrompt
        )
    }
}

#[derive(Clone)]
pub struct Command {
    pub action: Action,
    pub title: String,
    pub shortcut: String,
    pub icon: Icon,
}

impl Command {
    pub fn new(
        action: Action,
        title: impl Into<String>,
        shortcut: impl Into<String>,
        icon: Icon,
    ) -> Self {
        Self {
            action,
            title: title.into(),
            shortcut: shortcut.into(),
            icon,
        }
    }
}

pub fn commands(
    popped: bool,
    sidebar: bool,
    zoomed: bool,
    ephemeral: bool,
    reduced: bool,
) -> Vec<Command> {
    use Action::*;
    let mut items = vec![];
    let mut add =
        |a, name: &str, shortcut: &str, icon| items.push(Command::new(a, name, shortcut, icon));
    if !popped {
        add(New, "New tab", "Ctrl Shift T", Icon::Plus);
        add(Preferences, "Preferences", "Ctrl ,", Icon::Settings);
        add(Overview, "Show all terminals", "Ctrl Shift O", Icon::Grid);
        add(
            Split(Axis::Columns),
            "Split right",
            "Ctrl Shift D",
            Icon::Columns,
        );
        add(Split(Axis::Rows), "Split down", "Ctrl Shift E", Icon::Rows);
        add(
            Zoom,
            if zoomed { "Restore panes" } else { "Zoom pane" },
            "Ctrl Shift Enter",
            Icon::Zoom,
        );
        add(
            Float,
            "Float over overview",
            "Ctrl Shift Space",
            Icon::Float,
        );
        add(
            PopOut,
            "Open in floating window",
            "Ctrl Alt Enter",
            Icon::External,
        );
        add(
            BreakOut,
            "Move pane to new tab",
            "Ctrl Shift Y",
            Icon::External,
        );
        add(
            JoinNext,
            "Join pane to next tab",
            "Ctrl Shift J",
            Icon::Dock,
        );
        add(Balance, "Balance splits", "Ctrl Shift I", Icon::Columns);
        for (edge, desc, key) in [
            (Edge::Left, "Resize pane left", "Ctrl Alt H"),
            (Edge::Right, "Resize pane right", "Ctrl Alt L"),
            (Edge::Top, "Resize pane up", "Ctrl Alt K"),
            (Edge::Bottom, "Resize pane down", "Ctrl Alt J"),
        ] {
            add(Resize(edge), desc, key, Icon::Restore);
        }
        add(
            Sessions,
            "Switch or create session",
            "Ctrl Shift G",
            Icon::Sessions,
        );
        add(Projects, "Switch projects", "Ctrl Alt P", Icon::Sessions);
        add(PinProject, "Pin or unpin this project", "", Icon::Save);
        add(
            Reopen,
            "Reopen closed terminal",
            "Ctrl Alt U",
            Icon::Restore,
        );
        add(TeamTasks, "Team tasks and project notes", "", Icon::Agents);
        add(
            BackgroundAlerts,
            "Toggle background notifications and tray indicator",
            "",
            Icon::Inbox,
        );
        add(
            Cleanup,
            "Toggle cleanup of merged worktrees on worker close",
            "",
            Icon::Settings,
        );
        add(SaveLayout, "Save current layout…", "", Icon::Save);
        add(Layouts, "Open saved layout…", "", Icon::Layout);
        add(Switch, "Go to terminal", "Ctrl Shift K", Icon::Search);
        add(NextAlert, "Next alert", "", Icon::Right);
        add(Agents, "Agents and teams", "Ctrl Shift L", Icon::Agents);
        add(NewTeam, "New agent team", "", Icon::Agents);
        add(Manager, "Go to manager", "", Icon::Agents);
        add(Inbox, "Activity inbox", "Ctrl Shift N", Icon::Inbox);
        add(Machines, "Connect to a machine", "", Icon::Sessions);
        add(Review, "Review worker changes", "Ctrl Shift Z", Icon::Edit);
        add(
            Inventory,
            "Skills and MCP servers",
            "Ctrl Alt S",
            Icon::Book,
        );
        add(Welcome, "Welcome to Acid", "", Icon::Acid);
        add(Stats, "Token usage", "Ctrl Shift U", Icon::Stats);
        for provider in Provider::ALL {
            add(
                StartAgent(provider),
                &format!("Open {}", provider.label()),
                "",
                Icon::Plus,
            );
        }
        add(
            History,
            "Find in all terminals",
            "Ctrl Shift H",
            Icon::Search,
        );
        add(
            Sidebar,
            if sidebar {
                "Use horizontal tabs"
            } else {
                "Use vertical tabs"
            },
            "Ctrl Shift S",
            Icon::Sidebar,
        );
        add(Next, "Next tab", "Ctrl Tab", Icon::Down);
        add(Previous, "Previous tab", "Ctrl Shift Tab", Icon::Up);
        add(MoveLeft, "Move tab left", "Ctrl Shift PageUp", Icon::Back);
        add(
            MoveRight,
            "Move tab right",
            "Ctrl Shift PageDown",
            Icon::Return,
        );
    } else {
        add(Dock, "Return to main window", "Ctrl Alt Enter", Icon::Dock);
    }
    add(Rename, "Rename tab", "Ctrl Shift R", Icon::Edit);
    add(Find, "Find in terminal", "Ctrl Shift F", Icon::Search);
    add(
        CopyMode,
        "Toggle keyboard copy mode",
        "Ctrl Shift M",
        Icon::Copy,
    );
    add(PreviousPrompt, "Previous prompt", "Ctrl Shift Up", Icon::Up);
    add(NextPrompt, "Next prompt", "Ctrl Shift Down", Icon::Down);
    add(
        SelectOutput,
        "Select last command output",
        "Ctrl Shift X",
        Icon::Copy,
    );
    add(Copy, "Copy selection", "Ctrl Shift C", Icon::Copy);
    add(Paste, "Paste", "Ctrl Shift V", Icon::Paste);
    add(SelectAll, "Select all", "Ctrl Shift A", Icon::Copy);
    add(Bigger, "Increase text size", "Ctrl +", Icon::Type);
    add(Smaller, "Decrease text size", "Ctrl −", Icon::Type);
    add(ResetFont, "Reset text size", "Ctrl 0", Icon::Type);
    add(ResetInput, "Reset terminal input", "", Icon::Keyboard);
    add(Fullscreen, "Toggle fullscreen", "F11", Icon::Zoom);
    add(Shortcuts, "Keyboard shortcuts", "", Icon::Keyboard);
    add(
        Motion,
        if reduced {
            "Enable animations"
        } else {
            "Reduce motion"
        },
        "",
        Icon::Motion,
    );
    add(Close, "End terminal", "Ctrl Shift W", Icon::Power);
    if !popped {
        add(CloseTab, "Close tab", "", Icon::Close);
    }
    if !ephemeral && !popped {
        add(Detach, "Detach session", "Ctrl Shift B", Icon::Dock);
    }
    add(Quit, "End session…", "Ctrl Shift Q", Icon::Power);
    items
}

/// Include commands that only appear in other windows and every numbered tab.
pub fn shortcut_commands() -> Vec<Command> {
    let mut items = commands(false, false, false, false, false);
    items.push(Command::new(
        Action::Commands,
        "Open command palette",
        "",
        Icon::More,
    ));
    items.push(Command::new(
        Action::Dock,
        "Return to main window",
        "",
        Icon::Dock,
    ));
    for n in 1..=9 {
        items.push(Command::new(
            Action::TabAt(n),
            format!("Go to tab {n}"),
            "",
            Icon::Keyboard,
        ));
    }
    items
}

pub fn shortcut(k: &Keystroke) -> Option<Action> {
    use Action::*;
    let m = k.modifiers;
    if m.platform {
        #[cfg(target_os = "macos")]
        return crate::bindings::mac_shortcut(k);
        #[cfg(target_os = "linux")]
        return None;
    }
    let key = k.key.as_str();
    if !m.modified() {
        return match key {
            "f1" => Some(Commands),
            "f11" => Some(Fullscreen),
            _ => None,
        };
    }
    if !m.control {
        return None;
    }
    if m.alt {
        if m.shift {
            return None;
        }
        return Some(match key {
            "enter" => PopOut,
            "s" => Inventory,
            "p" => Projects,
            "u" => Reopen,
            "h" => Resize(Edge::Left),
            "l" => Resize(Edge::Right),
            "k" => Resize(Edge::Top),
            "j" => Resize(Edge::Bottom),
            _ => return None,
        });
    }
    if key == "," || key == "comma" {
        return Some(Preferences);
    }
    if key == "tab" {
        return Some(if m.shift { Previous } else { Next });
    }
    if key == "?" {
        return Some(Commands);
    }
    if m.shift {
        Some(match key {
            "t" => New,
            "l" => Agents,
            "u" => Stats,
            "n" => Inbox,
            "z" => Review,
            "y" => BreakOut,
            "j" => JoinNext,
            "i" => Balance,
            "o" => Overview,
            "d" => Split(Axis::Columns),
            "e" => Split(Axis::Rows),
            "enter" => Zoom,
            "space" => Float,
            "s" => Sidebar,
            "k" => Switch,
            "g" => Sessions,
            "p" => Commands,
            "r" => Rename,
            "f" => Find,
            "h" => History,
            "m" => CopyMode,
            "up" => PreviousPrompt,
            "down" => NextPrompt,
            "x" => SelectOutput,
            "w" => Close,
            "b" => Detach,
            "q" => Quit,
            "c" => Copy,
            "v" => Paste,
            "a" => SelectAll,
            "pageup" => MoveLeft,
            "pagedown" => MoveRight,
            _ => return None,
        })
    } else {
        Some(match key {
            "+" | "=" => Bigger,
            "-" => Smaller,
            "0" => ResetFont,
            "pageup" => Previous,
            "pagedown" => Next,
            _ => return None,
        })
    }
}

pub fn filter(mut items: Vec<Command>, query: &str) -> Vec<Command> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return items;
    }
    items.retain(|c| {
        let text = format!("{} {}", c.title, c.shortcut).to_lowercase();
        let mut chars = text.chars();
        query.chars().all(|ch| chars.any(|t| t == ch))
    });
    items.sort_by_key(|item| {
        let title = item.title.to_lowercase();
        (!title.starts_with(&query), !title.contains(&query))
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcuts_leave_core_terminal_keys_alone() {
        for key in [
            "ctrl-c", "ctrl-d", "ctrl-b", "ctrl-w", "ctrl-a", "ctrl-r", "ctrl-f", "ctrl-z",
        ] {
            assert_eq!(shortcut(&Keystroke::parse(key).unwrap()), None);
        }
        assert_eq!(
            shortcut(&Keystroke::parse("ctrl-shift-o").unwrap()),
            Some(Action::Overview)
        );
    }
    #[test]
    fn fuzzy_commands() {
        let all = commands(false, false, false, false, false);
        assert_eq!(
            filter(all.clone(), "splr")[0].action,
            Action::Split(Axis::Columns)
        );
        assert_eq!(filter(all, "vertical")[0].action, Action::Sidebar);
    }
}
