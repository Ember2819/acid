//! Dock and menu bar actions reopen the existing workspace. Even Quit uses
//! the session's confirmation dialog, so the menu cannot discard running jobs.
use crate::{Workspace, commands::Action, layout::Axis, view};
use gpui::{App, KeyBinding, Menu, MenuItem, WeakEntity, actions};

actions!(
    acid,
    [
        Show, Hide, HideOthers, ShowAll, Settings, Shortcuts, Quit, NewTab, SplitRight, SplitDown,
        Commands, Agents, Overview, Sidebar, Fullscreen
    ]
);

pub(super) fn show(workspace: &WeakEntity<Workspace>, action: Option<Action>, cx: &mut App) {
    let Some(workspace) = workspace.upgrade() else {
        return;
    };
    let open = view::open(workspace.clone(), None, cx);
    cx.spawn(async move |cx| {
        if let Err(error) = open.await {
            eprintln!("Could not reopen Acid: {error:#}");
        } else if let Some(action) = action
            && let Err(error) = cx.update(|cx| view::remote::action(&workspace, action, None, cx))
        {
            eprintln!("{}", error.message);
        }
    })
    .detach();
}

pub(super) fn install(workspace: WeakEntity<Workspace>, cx: &mut App) {
    // The view handles customizable Command shortcuts. Only the native
    // application visibility controls need bindings here.
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
    ]);
    macro_rules! item {
        ($label:literal, $event:ident, $action:expr) => {{
            let desk = workspace.clone();
            cx.on_action(move |_: &$event, cx| show(&desk, $action, cx));
            MenuItem::action($label, $event)
        }};
    }
    let menus = [
        Menu::new("Acid").items([
            item!("Settings…", Settings, Some(Action::Preferences)),
            item!("Keyboard Shortcuts…", Shortcuts, Some(Action::Shortcuts)),
            MenuItem::separator(),
            MenuItem::action("Hide Acid", Hide),
            MenuItem::action("Hide Others", HideOthers),
            MenuItem::action("Show All", ShowAll),
            MenuItem::separator(),
            item!("Quit Acid…", Quit, Some(Action::Quit)),
        ]),
        Menu::new("Shell").items([
            item!("New Tab", NewTab, Some(Action::New)),
            item!(
                "Split Right",
                SplitRight,
                Some(Action::Split(Axis::Columns))
            ),
            item!("Split Down", SplitDown, Some(Action::Split(Axis::Rows))),
            MenuItem::separator(),
            item!("Start Agent…", Agents, Some(Action::Agents)),
            item!("Commands…", Commands, Some(Action::Commands)),
        ]),
        Menu::new("Window").items([
            item!("Show Workspace", Show, None),
            item!("Overview", Overview, Some(Action::Overview)),
            item!("Toggle Sidebar", Sidebar, Some(Action::Sidebar)),
            item!("Toggle Full Screen", Fullscreen, Some(Action::Fullscreen)),
        ]),
    ];
    cx.set_menus(menus);
}
