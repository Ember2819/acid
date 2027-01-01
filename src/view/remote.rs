//! The window as seen from the control socket. Everything a pointer can reach
//! is in the hit list that each frame draws, so that list is also what gets
//! named, described and clicked here. Gestures are ordinary window events: they
//! pass through the same handlers as a real mouse and keyboard, and cannot do
//! anything a person at the window could not.
use super::*;
use crate::{
    bindings::action_name,
    control::{Button, Code, Failure, Gesture, keys},
    layout::Layout,
    terminal::visible_label,
    viewport::Viewport,
};
use gpui::{
    AnyWindowHandle, AsyncApp, FileDropEvent, KeyDownEvent, KeyUpEvent, Modifiers, MouseDownEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point,
};
use serde_json::{Value, json};
use std::path::PathBuf;

type Done<T = Value> = std::result::Result<T, Failure>;

/// Motion, a save or a short scan can still change what is under a point.
const SETTLE: Duration = Duration::from_millis(1200);
const FRAME: Duration = Duration::from_millis(16);

/// One line of an open list, including those scrolled out of view.
pub(super) struct Row {
    pub reference: String,
    pub label: String,
    pub detail: String,
    pub selected: bool,
}

fn with<R>(
    window: AnyWindowHandle,
    cx: &mut App,
    change: impl FnOnce(&mut View, &mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
) -> Option<R> {
    gpui::WindowHandle::<View>::new(window.window_id())
        .update(cx, |view, w, cx| {
            let workspace = view.workspace.clone();
            let result = workspace.update(cx, |desk, cx| change(view, desk, w, cx));
            cx.notify();
            result
        })
        .ok()
}

/// The main window's geometry, or what a new window would start with.
pub fn viewport(workspace: &Entity<Workspace>, cx: &mut App) -> Viewport {
    let main = workspace.read(cx).main;
    main.and_then(|main| with(main, cx, |_, desk, w, _| draw::viewport(desk, w)))
        .unwrap_or_else(|| draw::default_viewport(workspace.read(cx)))
}

/// Raises a session's main window if it has one.
pub fn activate(workspace: &Entity<Workspace>, cx: &mut App) -> bool {
    let Some(main) = workspace.read(cx).main else {
        return false;
    };
    let raised = with(main, cx, |view, _, w, _| {
        view.keep_open();
        w.activate_window();
    });
    cx.activate(true);
    raised.is_some()
}

/// Select a pane. A dialog with unfinished work stays open over it.
pub fn focus(workspace: &Entity<Workspace>, id: Id, cx: &mut App) {
    let desk = workspace.read(cx);
    if let Some(&floating) = desk.detached.get(&id) {
        workspace.update(cx, |desk, _| desk.focus(id));
        let _ = floating.update(cx, |_, w, _| w.activate_window());
        return;
    }
    let shown = desk
        .main
        .and_then(|main| with(main, cx, |view, desk, _, _| view.select_pane(id, desk)));
    if shown.is_none() {
        workspace.update(cx, |desk, _| desk.focus(id));
    }
}

/// Change the layout around some panes. If it was visible, show all of it.
pub fn arrange(
    workspace: &Entity<Workspace>,
    panes: &[Id],
    cx: &mut App,
    change: impl FnOnce(&mut Layout),
) {
    let current = |desk: &Workspace| {
        let index = desk.layout.index;
        panes
            .iter()
            .any(|id| desk.layout.tab_for(*id) == Some(index))
    };
    let (main, visible) = workspace.update(cx, |desk, cx| {
        let before = current(desk);
        change(&mut desk.layout);
        cx.notify();
        (desk.main, before || current(desk))
    });
    if let Some(main) = main.filter(|_| visible) {
        with(main, cx, |view, _, _, _| {
            view.zoomed = false;
            view.drag = None;
            view.reveal_tab = true;
        });
    }
}

pub fn unzoom(workspace: &Entity<Workspace>, cx: &mut App) {
    if let Some(main) = workspace.read(cx).main {
        with(main, cx, |view, _, _, _| view.zoomed = false);
    }
}

pub fn zoom(workspace: &Entity<Workspace>, id: Id, on: Option<bool>, cx: &mut App) -> Done<bool> {
    let desk = workspace.read(cx);
    let main = desk.main.ok_or_else(Failure::window)?;
    let alone = desk
        .layout
        .tab_for(id)
        .is_none_or(|tab| desk.layout.tabs[tab].tree.ids().len() == 1);
    if alone {
        return Err(Failure::new(
            Code::Failed,
            format!("Pane {id} already fills its tab"),
        ));
    }
    with(main, cx, |view, desk, _, _| {
        let zoomed = view.zoomed && view.mode == Mode::Tabs && desk.layout.focused() == id;
        view.select_pane(id, desk);
        view.zoomed = on.unwrap_or(!zoomed);
        view.zoomed
    })
    .ok_or_else(Failure::window)
}

pub fn detach(workspace: &Entity<Workspace>, cx: &mut App) -> Done<()> {
    let desk = workspace.read(cx);
    if desk.ephemeral {
        return Err(Failure::new(
            Code::Failed,
            "This session ends with its window. To end it, run: acid ctl kill",
        ));
    }
    if let Some(main) = desk.main {
        let _ = main.update(cx, |_, w, _| w.remove_window());
    }
    Ok(())
}

/// Run a command as if chosen from the palette, for one pane or whatever is
/// selected in the main window.
pub fn action(
    workspace: &Entity<Workspace>,
    action: Action,
    pane: Option<Id>,
    cx: &mut App,
) -> Done {
    let desk = workspace.read(cx);
    let floating = pane
        .and_then(|id| desk.detached.get(&id).copied())
        .filter(|_| {
            // Docking is asked of the main window, unless there is none to ask.
            let docks = matches!(action, Action::Dock | Action::PopOut);
            !controls::main_only(action) && (desk.main.is_none() || !docks)
        });
    let window = floating.or(desk.main).ok_or_else(Failure::window)?;
    with(window, cx, |view, desk, w, cx| {
        if view.saving.is_some() || view.restoring.is_some() {
            return Err(Failure::new(Code::Failed, "The window is busy saving"));
        }
        // Commands never reach a window behind this sheet either.
        if view.menu == Some(Menu::Preferences) {
            view.finish_preferences(false, desk, cx);
        }
        let started = Instant::now();
        let done = |view: &View| {
            let toast = view.toast.as_ref().filter(|(_, at)| *at >= started);
            Ok(json!({
                "menu": view.menu.map(Menu::name),
                "message": toast.map(|(text, _)| text),
            }))
        };
        // The find bar copies the match it shows, as its own shortcut does.
        if let Some(Menu::Find(found)) = view.menu
            && action == Action::Copy
            && pane.is_none_or(|id| id == found)
        {
            view.copy_search(found, desk, cx);
            return done(view);
        }
        // Close an open menu properly. The filter of the overview stays, as it
        // does for a shortcut.
        if view.menu.is_some() && !view.filtering() {
            view.hide_menu(desk);
        }
        if let Some(id) = pane.filter(|_| floating.is_none()) {
            view.select_pane(id, desk);
        }
        // Whatever is reported now is about this action, even if it repeats.
        let before = desk.alert.take();
        view.invoke(action, w, desk, cx);
        if let Some(problem) = &desk.alert {
            return Err(Failure::new(Code::Failed, problem.clone()));
        }
        desk.alert = before;
        done(view)
    })
    .unwrap_or_else(|| Err(Failure::window()))
}

/// What the main window shows, in a few words.
pub fn summary(workspace: &Entity<Workspace>, cx: &App) -> Value {
    let view = workspace
        .read(cx)
        .main
        .map(|main| gpui::WindowHandle::<View>::new(main.window_id()))
        .and_then(|main| main.read(cx).ok());
    view.map_or(Value::Null, |view| {
        json!({
            "mode": view.mode.name(),
            "zoomed": view.zoomed,
            "menu": view.menu.map(Menu::name),
        })
    })
}

/// Performs a gesture and describes the window once it has come to rest.
/// Stops before the next input if `abandoned`.
pub async fn gesture(
    workspace: &Entity<Workspace>,
    window: Option<String>,
    gesture: Gesture,
    abandoned: &dyn Fn() -> bool,
    cx: &mut AsyncApp,
) -> Done {
    let window = cx.update(|cx| {
        let desk = workspace.read(cx);
        let Some(name) = window.filter(|name| name != "main") else {
            return desk.main.ok_or_else(Failure::window);
        };
        let id = crate::control::pane(desk, &name)?;
        desk.detached
            .get(&id)
            .copied()
            .ok_or_else(|| Failure::missing(format!("Pane {id} is not in a floating window")))
    })?;
    let hand = Hand { window, abandoned };
    hand.settle(false, cx).await?;
    let modifiers = |names: &[String]| {
        keys::modifiers(names).map_err(|e| Failure::new(Code::Usage, e.to_string()))
    };
    let mut hovering = false;
    match gesture {
        Gesture::Snapshot => {}
        Gesture::Click {
            target,
            button,
            count,
            modifiers: names,
        } => {
            let modifiers = modifiers(&names)?;
            if !(1..=3).contains(&count) {
                return Err(Failure::new(Code::Usage, "Click 1 to 3 times"));
            }
            let at = hand.locate(&target, cx).await?;
            hand.hover(at, modifiers, cx)?;
            let button = match button {
                Button::Left => MouseButton::Left,
                Button::Middle => MouseButton::Middle,
                Button::Right => MouseButton::Right,
            };
            for click in 1..=count {
                if let Err(failure) = hand.press(at, button, click, modifiers, cx) {
                    // An earlier click of these may have closed the window.
                    if click == 1 {
                        return Err(failure);
                    }
                    break;
                }
                hand.release(at, button, click, modifiers, cx);
            }
        }
        Gesture::Hover {
            target,
            modifiers: names,
        } => {
            let modifiers = modifiers(&names)?;
            let at = hand.locate(&target, cx).await?;
            hand.look(cx, |view, _| view.rearm_hover())?;
            hand.hover(at, modifiers, cx)?;
            hovering = true;
        }
        Gesture::Drag {
            from,
            to,
            modifiers: names,
        } => {
            let modifiers = modifiers(&names)?;
            let (from, mut first) = Spot::parse(&from)?;
            let (to, mut last) = Spot::parse(&to)?;
            // Selecting text takes in both cells whichever way the pointer goes.
            if let (Spot::Cell(a, b, left), Spot::Cell(c, d, right)) = (&mut first, &mut last) {
                let lean = if (*b, *a) <= (*d, *c) { 0.3 } else { -0.3 };
                (*left, *right) = (-lean, lean);
            }
            let start = hand.place(from, first, cx).await?;
            let end = hand.place(to, last, cx).await?;
            // Bringing the far end into view can scroll the near one away.
            let kept = hand.look(cx, |view, desk| view.shown(from, first, desk))?;
            if kept != Some(start) {
                return Err(Failure::new(
                    Code::Failed,
                    format!("{from:?} and {to:?} cannot both be in view at once"),
                ));
            }
            hand.hover(start, modifiers, cx)?;
            hand.press(start, MouseButton::Left, 1, modifiers, cx)?;
            for step in 1..=4 {
                let part = step as f32 / 4.;
                let at = (
                    start.0 + (end.0 - start.0) * part,
                    start.1 + (end.1 - start.1) * part,
                );
                hand.input(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position: point(px(at.0), px(at.1)),
                        pressed_button: Some(MouseButton::Left),
                        modifiers,
                    }),
                    cx,
                )?;
                cx.background_executor().timer(FRAME).await;
            }
            hand.release(end, MouseButton::Left, 1, modifiers, cx);
        }
        Gesture::Scroll {
            target,
            lines,
            modifiers: names,
        } => {
            let modifiers = modifiers(&names)?;
            if !lines.is_finite() || lines.abs() > 10_000. {
                return Err(Failure::new(Code::Usage, "Scroll by up to 10000 lines"));
            }
            let at = hand.locate(&target, cx).await?;
            hand.hover(at, modifiers, cx)?;
            // The window takes only so much from one turn of the wheel.
            let most = controls::WHEEL_LINES as f32;
            let mut left = lines;
            loop {
                let step = left.clamp(-most, most);
                hand.wanted()?;
                hand.input(
                    PlatformInput::Scroll(ScrollEvent {
                        position: point(px(at.0), px(at.1)),
                        delta: ScrollDelta::Lines(point(0., -step)),
                        modifiers,
                        touch_phase: TouchPhase::Moved,
                        source: Default::default(),
                    }),
                    cx,
                )?;
                left -= step;
                if left == 0. {
                    break;
                }
            }
        }
        Gesture::Drop { target, files } => {
            let at = hand.locate(&target, cx).await?;
            hand.drop_files(workspace, at, files, cx)?;
        }
        Gesture::Keys(names) => {
            let pressed = names
                .iter()
                .map(|name| keys::parse(name))
                .collect::<Result<Vec<_>>>()
                .map_err(|e| Failure::new(Code::Usage, e.to_string()))?;
            let count = pressed.len();
            for (i, key) in pressed.into_iter().enumerate() {
                hand.key(key, cx)?;
                if let Err(failure) = hand.settle(false, cx).await {
                    // Closing the window with the last key is what was asked for.
                    if i + 1 < count {
                        return Err(failure);
                    }
                }
            }
        }
        Gesture::Type(text) => {
            hand.look(cx, |view, desk| {
                let id = view.selected(desk);
                let refuse = |why: String| Err(Failure::new(Code::Failed, why));
                if view.input_paused(desk) {
                    return refuse("Typing is paused. Resume with: acid ctl ui key escape".into());
                }
                if view.takes_text() {
                    return Ok(());
                }
                // A managed agent takes typing into its own composer.
                if view.menu.is_none() && desk.managed_member(id).is_some() {
                    if desk.terms.get(&id).is_some_and(|t| t.copy_status().is_some()) {
                        return refuse(format!(
                            "Pane {id} is in copy mode. Leave it with: acid ctl do copy-mode -p {id}"
                        ));
                    }
                    if view.single.is_none() && desk.detached.contains_key(&id) {
                        return refuse(format!("Pane {id} is in its own window. Add -w {id}"));
                    }
                    return Ok(());
                }
                refuse(format!(
                    "No text field is open. To type in a terminal, use: acid ctl send -p {id}"
                ))
            })??;
            hand.key(keys::text(&text), cx)?;
        }
    }
    // The gesture may have closed the window it was made in.
    if hand.settle(hovering, cx).await.is_err() {
        return Ok(json!({ "closed": true }));
    }
    hand.look(cx, |view, desk| view.snapshot(desk))
}

/// A pointer and keyboard for one window.
struct Hand<'a> {
    window: AnyWindowHandle,
    /// Whether the caller has stopped waiting.
    abandoned: &'a dyn Fn() -> bool,
}

type Place = (f32, f32);

fn closed() -> Failure {
    Failure::new(Code::NoWindow, "The window has closed")
}

impl Hand<'_> {
    /// Nothing more is done for a caller who has left.
    fn wanted(&self) -> Done<()> {
        if (self.abandoned)() {
            return Err(Failure::new(Code::Failed, "The caller has left"));
        }
        Ok(())
    }

    /// Fails once the window is closed or about to be.
    fn look<R>(
        &self,
        cx: &mut AsyncApp,
        read: impl FnOnce(&mut View, &mut Workspace) -> R,
    ) -> Done<R> {
        cx.update(|cx| {
            with(self.window, cx, |view, desk, _, _| {
                (!view.ended(desk)).then(|| read(view, desk))
            })
        })
        .flatten()
        .ok_or_else(closed)
    }

    /// Lay out the current state without waiting for the compositor, which
    /// sends no frames to a window on a hidden workspace.
    fn draw(&self, cx: &mut AsyncApp) -> Done<()> {
        cx.update(|cx| {
            self.window.update(cx, |_, w, cx| {
                w.draw(cx).clear(cx);
                // This frame was not presented. Let the next real one be.
                w.refresh();
            })
        })
        .map_err(|_| closed())
    }

    async fn settle(&self, hovering: bool, cx: &mut AsyncApp) -> Done<()> {
        let end = Instant::now() + SETTLE + Duration::from_millis(if hovering { 5000 } else { 0 });
        loop {
            self.wanted()?;
            self.draw(cx)?;
            if !self.look(cx, |view, _| view.changing(hovering))? || Instant::now() > end {
                return Ok(());
            }
            cx.background_executor().timer(FRAME).await;
        }
    }

    fn input(&self, event: PlatformInput, cx: &mut AsyncApp) -> Done<()> {
        cx.update(|cx| {
            self.window.update(cx, |_, w, cx| {
                w.dispatch_event(event, cx);
            })
        })
        .map_err(|_| closed())?;
        // A click can close its own window. The caller finds out when it looks.
        let _ = self.draw(cx);
        Ok(())
    }

    fn hover(&self, at: Place, modifiers: Modifiers, cx: &mut AsyncApp) -> Done<()> {
        self.wanted()?;
        self.input(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(at.0), px(at.1)),
                pressed_button: None,
                modifiers,
            }),
            cx,
        )
    }

    fn press(
        &self,
        at: Place,
        button: MouseButton,
        click_count: usize,
        modifiers: Modifiers,
        cx: &mut AsyncApp,
    ) -> Done<()> {
        self.wanted()?;
        self.input(
            PlatformInput::MouseDown(MouseDownEvent {
                button,
                position: point(px(at.0), px(at.1)),
                modifiers,
                click_count,
                first_mouse: false,
            }),
            cx,
        )
    }

    fn release(
        &self,
        at: Place,
        button: MouseButton,
        click_count: usize,
        modifiers: Modifiers,
        cx: &mut AsyncApp,
    ) {
        // Always follows its press, which may have closed the window.
        let _ = self.input(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position: point(px(at.0), px(at.1)),
                modifiers,
                click_count,
            }),
            cx,
        );
    }

    fn key(&self, keystroke: Keystroke, cx: &mut AsyncApp) -> Done<()> {
        self.wanted()?;
        self.input(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        )?;
        let _ = self.input(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
        Ok(())
    }

    fn drop_files(
        &self,
        workspace: &Entity<Workspace>,
        at: Place,
        files: Vec<PathBuf>,
        cx: &mut AsyncApp,
    ) -> Done<()> {
        self.wanted()?;
        let position = point(px(at.0), px(at.1));
        let paths = gpui::ExternalPaths(files.into_iter().collect());
        workspace.update(cx, |desk, _| desk.remote.files = Some(paths.clone()));
        let sent = [
            FileDropEvent::Entered { position, paths },
            FileDropEvent::Pending { position },
            FileDropEvent::Submit { position },
        ]
        .into_iter()
        .try_for_each(|event| self.input(PlatformInput::FileDrop(event), cx));
        // Left behind, these would be pasted by the next real drop.
        let ignored = workspace.update(cx, |desk, _| desk.remote.files.take().is_some());
        sent?;
        if ignored {
            return Err(Failure::new(Code::Failed, "Files cannot be dropped there"));
        }
        Ok(())
    }

    /// Where to point for an element, scrolling to it or revealing it first if
    /// it only appears under the pointer.
    async fn locate(&self, text: &str, cx: &mut AsyncApp) -> Done<Place> {
        let (name, spot) = Spot::parse(text)?;
        self.place(name, spot, cx).await
    }

    async fn place(&self, name: &str, spot: Spot, cx: &mut AsyncApp) -> Done<Place> {
        if name.is_empty() {
            let Spot::Pixel(x, y) = spot else {
                return Err(Failure::new(
                    Code::Usage,
                    "Name an element, or a point such as @120,40",
                ));
            };
            return Ok((x, y));
        }
        if let Some(place) = self.look(cx, |view, desk| view.find(name, spot, desk))? {
            return Ok(place);
        }
        if self.look(cx, |view, desk| view.reveal(name, desk))? {
            self.settle(false, cx).await?;
            if let Some(place) = self.look(cx, |view, desk| view.find(name, spot, desk))? {
                return Ok(place);
            }
        }
        for parent in parents(name) {
            let over = self.look(cx, |view, desk| view.find(&parent, Spot::Any, desk))?;
            let Some(over) = over else { continue };
            if name.starts_with("preview:") {
                self.look(cx, |view, _| view.rearm_hover())?;
            }
            self.hover(over, Modifiers::default(), cx)?;
            self.settle(name.starts_with("preview:"), cx).await?;
            if let Some(place) = self.look(cx, |view, desk| view.find(name, spot, desk))? {
                return Ok(place);
            }
        }
        let named = self.look(cx, |view, desk| view.find_label(name, spot, desk))?;
        match named[..] {
            [place] => Ok(place),
            [] => {
                let close = self.look(cx, |view, desk| view.similar(name, desk))?;
                let hint = if close.is_empty() {
                    "To list elements, run: acid ctl ui".into()
                } else {
                    format!("There is {}", close.join(", "))
                };
                Err(Failure::missing(format!(
                    "No element {name:?} on screen. {hint}"
                )))
            }
            _ => Err(Failure::missing(format!(
                "{} elements are labeled {name:?}. Use a reference from: acid ctl ui",
                named.len()
            ))),
        }
    }
}

/// What the pointer has to rest on before an element appears.
fn parents(name: &str) -> Vec<String> {
    if let Some(n) = name
        .strip_prefix("tab-close:")
        .or_else(|| name.strip_prefix("preview:"))
    {
        return vec![format!("tab:{n}")];
    }
    if let Some((id, _)) = name
        .strip_prefix("pane:")
        .and_then(|rest| rest.split_once('/'))
    {
        return vec![format!("header:{id}"), format!("tile:{id}")];
    }
    vec![]
}

/// The part of an element to point at.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Any,
    /// Fractions of the width and height.
    Part(f32, f32),
    /// A cell of a terminal, counting columns and rows from 1, and how far from
    /// its middle.
    Cell(usize, usize, f32),
    /// A point in the window, for something that has no name.
    Pixel(f32, f32),
}

impl Spot {
    /// `NAME`, `NAME@right`, `NAME@0.5,0.1`, `NAME@COLUMN:ROW` or `@X,Y`.
    fn parse(text: &str) -> Done<(&str, Self)> {
        let Some((name, spot)) = text.rsplit_once('@') else {
            return Ok((text, Self::Any));
        };
        let pair = |mark| {
            let (x, y): (&str, &str) = spot.split_once(mark)?;
            Some((x.trim().to_owned(), y.trim().to_owned()))
        };
        let part = match spot {
            "left" => Some(Self::Part(0.08, 0.5)),
            "right" => Some(Self::Part(0.92, 0.5)),
            "top" => Some(Self::Part(0.5, 0.08)),
            "bottom" => Some(Self::Part(0.5, 0.92)),
            "center" => Some(Self::Part(0.5, 0.5)),
            _ if name.is_empty() => pair(',')
                .and_then(|(x, y)| Some(Self::Pixel(x.parse().ok()?, y.parse().ok()?)))
                .filter(|p| {
                    matches!(p, Self::Pixel(x, y)
                        if x.is_finite() && y.is_finite() && *x >= 0. && *y >= 0.)
                }),
            _ => pair(':')
                .and_then(|(x, y)| Some(Self::Cell(x.parse().ok()?, y.parse().ok()?, 0.)))
                .or_else(|| {
                    pair(',').and_then(|(x, y)| Some(Self::Part(x.parse().ok()?, y.parse().ok()?)))
                })
                .filter(|p| match p {
                    Self::Part(x, y) => (0. ..=1.).contains(x) && (0. ..=1.).contains(y),
                    Self::Cell(x, y, _) => *x > 0 && *y > 0,
                    _ => true,
                }),
        };
        // A title can contain an @ too.
        Ok(part.map_or((text, Self::Any), |part| (name, part)))
    }
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Tabs => "tabs",
            Self::Grid(_) => "overview",
            Self::Lift(..) => "float",
        }
    }
}

impl Menu {
    fn name(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Welcome => "welcome",
            Self::Stats => "stats",
            Self::Hub => "machines",
            Self::Review => "review",
            Self::Inventory => "skills",
            Self::Commands => "commands",
            Self::Shortcuts => "keyboard-shortcuts",
            Self::Record => "record-shortcut",
            Self::Preferences => "preferences",
            Self::Projects => "projects",
            Self::Sessions => "sessions",
            Self::SaveLayout => "save-layout",
            Self::ReplaceLayout(_) => "replace-layout",
            Self::Layouts => "open-layout",
            Self::Switch => "go-to-terminal",
            Self::Rename(_) => "rename-tab",
            Self::Find(_) => "find",
            Self::History => "find-all",
            Self::Confirm(_) => "end-terminal",
            Self::ConfirmTab(_) => "close-tab",
            Self::Quit => "end-session",
            Self::Context(_) => "pane-menu",
            Self::Tab(_) => "tab-menu",
        }
    }

    fn pane(self) -> Option<Id> {
        match self {
            Self::Rename(id)
            | Self::Find(id)
            | Self::Confirm(id)
            | Self::Context(id)
            | Self::Tab(id) => Some(id),
            _ => None,
        }
    }
}

fn step_name(step: i8) -> String {
    if step > 0 {
        format!("+{step}")
    } else {
        step.to_string()
    }
}

impl View {
    fn select_pane(&mut self, id: Id, desk: &mut Workspace) {
        let unfinished = matches!(
            self.menu,
            Some(
                Menu::Preferences
                    | Menu::Record
                    | Menu::SaveLayout
                    | Menu::ReplaceLayout(_)
                    | Menu::Layouts
                    | Menu::Rename(_)
            )
        );
        if self.menu.is_some() && !unfinished && !self.filtering() {
            self.hide_menu(desk);
        }
        self.drag = None;
        self.change_tab(id, desk);
    }

    /// Whether this window has lost what it shows, or the session all of it.
    fn ended(&self, desk: &Workspace) -> bool {
        desk.terms.is_empty() || self.single.is_some_and(|id| !desk.terms.contains_key(&id))
    }

    /// Dismissing a preview leaves its tab hovered, and hovering that tab again
    /// would change nothing. Forget it, so that the preview can come back.
    fn rearm_hover(&mut self) {
        if !self.strip && self.hover_timer.is_none() {
            self.hover = None;
            self.last_press = None;
        }
    }

    fn changing(&self, hovering: bool) -> bool {
        self.motion.running
            || self.glide.is_some()
            || self.starting.is_some()
            || self.saving.is_some()
            || self.restoring.is_some()
            || self.catalog.pending.is_some()
            || self.menu == Some(Menu::Layouts) && self.catalog.preview.loading()
            || self.history.busy()
            || self.loading_themes()
            || hovering && self.hover_timer.is_some() && !self.hover_ready
    }

    fn takes_text(&self) -> bool {
        match self.menu {
            Some(Menu::Preferences) => self.picking(),
            Some(
                Menu::Commands
                | Menu::Shortcuts
                | Menu::Projects
                | Menu::Sessions
                | Menu::SaveLayout
                | Menu::Layouts
                | Menu::Switch
                | Menu::Rename(_)
                | Menu::Find(_)
                | Menu::History,
            ) => true,
            Some(
                Menu::Welcome
                | Menu::Hub
                | Menu::Review
                | Menu::Inventory
                | Menu::Stats
                | Menu::Agents
                | Menu::Record
                | Menu::ReplaceLayout(_)
                | Menu::Confirm(_)
                | Menu::ConfirmTab(_)
                | Menu::Quit
                | Menu::Context(_)
                | Menu::Tab(_),
            ) => false,
            None => matches!(self.mode, Mode::Grid(_)),
        }
    }

    /// A stable name for an element. Every target needs one, so adding a control
    /// to the window without naming it here does not compile.
    fn reference(&self, target: Target, desk: &Workspace) -> String {
        let tab = |id: Id| {
            let tabs = &desk.layout.tabs;
            tabs.iter().position(|tab| tab.id == id).unwrap_or(0) + 1
        };
        let named = |action: Action| {
            action_name(action).unwrap_or_else(|| match action {
                Action::Focus(id) => format!("focus-{id}"),
                other => format!("{other:?}").to_lowercase(),
            })
        };
        let way = |forward: bool| if forward { "next" } else { "previous" };
        match target {
            Target::Welcome(_)
            | Target::Stats(_)
            | Target::Inventory(_)
            | Target::Hub(_)
            | Target::Review(_) => format!("{target:?}").to_lowercase(),
            Target::Agent(hit) => self.agent_reference(hit),
            Target::Action(action) => format!("action:{}", named(action)),
            Target::PaneAction(id, action) => format!("pane:{id}/{}", named(action)),
            Target::Tab(id) => format!("tab:{}", tab(id)),
            Target::TabClose(id) => format!("tab-close:{}", tab(id)),
            Target::Preview(id) => format!("preview:{}", tab(id)),
            Target::Pane(id) => format!("pane:{id}"),
            Target::Header(id) => format!("header:{id}"),
            Target::Thumbnail(id) => format!("tile:{id}"),
            Target::Divider(id) => {
                let at = self.dividers.iter().position(|d| d.id == id);
                format!("divider:{}", at.unwrap_or(0) + 1)
            }
            Target::Scrollbar(id) => format!("scrollbar:{id}"),
            Target::DismissPaste(id) => format!("paste-error:{id}"),
            Target::CancelPaste(id, _) => format!("cancel-paste:{id}"),
            Target::Move => "title-bar".into(),
            Target::Resize => "resize-handle".into(),
            Target::Dismiss => "dismiss".into(),
            Target::Backdrop => "backdrop".into(),
            Target::MenuItem(i) => format!("item:{}", i + 1),
            Target::LayoutTab(forward) => format!("layout-tab:{}", way(forward)),
            Target::LayoutFolder(i) => format!("layout-folder:{}", i + 1),
            Target::EditShortcut(i) => format!("shortcut:{}", i + 1),
            Target::ClearShortcut => "shortcut-none".into(),
            Target::ResetShortcut => "shortcut-default".into(),
            Target::Preference(i, step) => {
                format!("pref:{}/{}", preferences::key(i), step_name(step))
            }
            Target::Option(i) => format!("option:{}", i + 1),
            Target::OptionsBack => "options-back".into(),
            Target::CloseOptions => "options-dismiss".into(),
            Target::Menu => "menu".into(),
            Target::Confirm => "confirm".into(),
            Target::Cancel => "cancel".into(),
            Target::FindNext(back) => format!("find:{}", way(!back)),
            Target::Regex => "find:regex".into(),
            Target::SearchScope => "find:scope".into(),
            Target::Alert => "alert".into(),
            Target::Strip => "tab-strip".into(),
            Target::ScrollTabs(forward) => format!("scroll-tabs:{}", way(forward)),
        }
    }

    /// What a person would call the element.
    fn label(&self, target: Target, rows: &[Row], desk: &Workspace) -> String {
        let reference = self.reference(target, desk);
        let row = rows.iter().find(|row| row.reference == reference);
        if let Some(row) = row {
            return row.label.clone();
        }
        let title = |id: Id| {
            if desk.terms.contains_key(&id) {
                desk.caption(id).title
            } else {
                String::new()
            }
        };
        let command = |action: Action| {
            crate::commands::shortcut_commands()
                .into_iter()
                .find(|command| command.action == action)
                .map_or_else(|| "More".into(), |command| command.title)
        };
        match target {
            Target::Welcome(_)
            | Target::Stats(_)
            | Target::Inventory(_)
            | Target::Hub(_)
            | Target::Review(_) => format!("{target:?}"),
            Target::Agent(hit) => self.agent_label(hit, desk),
            Target::Action(action) | Target::PaneAction(_, action) => command(action),
            Target::Tab(id) | Target::TabClose(id) | Target::Preview(id) => {
                let tab = desk.layout.tabs.iter().find(|tab| tab.id == id);
                let title = tab.map(|tab| desk.tab_caption(tab.active).title);
                let title = title.unwrap_or_default();
                if matches!(target, Target::TabClose(_)) {
                    format!("Close {title}")
                } else {
                    title
                }
            }
            Target::Pane(id) | Target::Header(id) | Target::Thumbnail(id) => title(id),
            Target::Scrollbar(_) => "Scrollbar".into(),
            Target::Divider(_) => "Divider".into(),
            Target::DismissPaste(id) => desk
                .terms
                .get(&id)
                .and_then(|term| term.paste_error)
                .unwrap_or("Paste failed")
                .into(),
            Target::CancelPaste(..) => "Cancel paste".into(),
            Target::Move => "Window title bar".into(),
            Target::Resize => "Resize the floating terminal".into(),
            Target::Dismiss => "Close by clicking outside".into(),
            Target::Backdrop => "Back to the overview".into(),
            Target::MenuItem(_) | Target::Option(_) => String::new(),
            Target::LayoutTab(true) => "Next tab of the layout".into(),
            Target::LayoutTab(false) => "Previous tab of the layout".into(),
            Target::LayoutFolder(_) => "Folder in the layout".into(),
            Target::EditShortcut(i) => rows
                .get(i)
                .map_or_else(String::new, |row| format!("Shortcut for {}", row.label)),
            Target::ClearShortcut => "No shortcut".into(),
            Target::ResetShortcut => "Default shortcut".into(),
            Target::Preference(i, step) => self.preference_label(i, step, desk),
            Target::OptionsBack => "Back to preferences".into(),
            Target::CloseOptions => "Close the list".into(),
            Target::Menu => "Panel".into(),
            Target::Confirm => match self.menu {
                Some(Menu::Confirm(_)) => "End terminal",
                Some(Menu::ConfirmTab(_)) => "Close tab",
                Some(Menu::Quit) => "End session",
                Some(Menu::ReplaceLayout(_)) => "Replace",
                Some(Menu::Preferences | Menu::SaveLayout | Menu::Record) => "Save",
                _ => "Done",
            }
            .into(),
            Target::Cancel => "Cancel".into(),
            Target::FindNext(true) => "Previous match".into(),
            Target::FindNext(false) => "Next match".into(),
            Target::Regex => "Regular expression".into(),
            Target::SearchScope => "Search all terminals or only this one".into(),
            Target::Alert => desk.message().unwrap_or("Alert").into(),
            Target::Strip => "Tab bar".into(),
            Target::ScrollTabs(true) => "Later tabs".into(),
            Target::ScrollTabs(false) => "Earlier tabs".into(),
        }
    }

    fn is_selected(&self, target: Target, rows: &[Row], desk: &Workspace) -> bool {
        match target {
            Target::Tab(id) => desk.layout.current().id == id && self.mode == Mode::Tabs,
            Target::Pane(id) | Target::Thumbnail(id) => self.selected(desk) == id,
            Target::Agent(hit) => self.agent_selected(hit),
            Target::Regex => self.history.uses_regex(),
            // Its rows leave out matches, so they are not in step with the items.
            Target::MenuItem(i) if self.menu == Some(Menu::History) => i == self.choice,
            Target::MenuItem(i) | Target::Option(i) => rows.get(i).is_some_and(|row| row.selected),
            _ => false,
        }
    }

    /// A point inside `bounds` where a click reaches `target` and not something
    /// drawn over it.
    fn point_on(&self, target: Target, bounds: Rect) -> Option<Place> {
        let area = bounds.intersect(self.size);
        // Touching the far edge of the window is not being in it.
        if area.w <= 0. || area.h <= 0. {
            return None;
        }
        let parts = [0.5, 0.3, 0.7, 0.12, 0.88, 0.02, 0.98];
        parts
            .iter()
            .flat_map(|&y| parts.iter().map(move |&x| (x, y)))
            .map(|(x, y)| (area.x + area.w * x, area.y + area.h * y))
            .find(|&(x, y)| self.at(x, y) == Some(target))
    }

    /// The topmost reachable part of each element.
    fn reachable(&self) -> Vec<(Target, Rect, Place)> {
        let mut found: Vec<(Target, Rect, Place)> = vec![];
        for hit in self.hits.iter().rev() {
            if !found.iter().any(|(target, ..)| *target == hit.target)
                && let Some(at) = self.point_on(hit.target, hit.bounds)
            {
                found.push((hit.target, hit.bounds, at));
            }
        }
        found.reverse();
        found
    }

    fn spot(&self, target: Target, bounds: Rect, center: Place, spot: Spot) -> Option<Place> {
        match spot {
            Spot::Any => Some(center),
            Spot::Part(x, y) => Some((
                bounds.x + (bounds.w - 1.) * x + 0.5,
                bounds.y + (bounds.h - 1.) * y + 0.5,
            )),
            Spot::Cell(column, row, lean) => {
                let Target::Pane(id) = target else {
                    return None;
                };
                let surface = self.surfaces.iter().find(|surface| surface.id == id)?;
                let at = (
                    surface.body.x + (column as f32 - 0.5 + lean) * surface.metrics.width,
                    surface.body.y + (row as f32 - 0.5) * surface.metrics.height,
                );
                surface.body.contains(at.0, at.1).then_some(at)
            }
            Spot::Pixel(x, y) => Some((x, y)),
        }
    }

    fn find(&mut self, name: &str, spot: Spot, desk: &Workspace) -> Option<Place> {
        self.reachable()
            .into_iter()
            .find(|(target, ..)| self.reference(*target, desk).eq_ignore_ascii_case(name))
            .and_then(|(target, bounds, center)| self.spot(target, bounds, center, spot))
    }

    /// Where a name or point is now, without scrolling or hovering for it.
    fn shown(&mut self, name: &str, spot: Spot, desk: &Workspace) -> Option<Place> {
        if let (true, Spot::Pixel(x, y)) = (name.is_empty(), spot) {
            return Some((x, y));
        }
        self.find(name, spot, desk).or_else(|| {
            let named = self.find_label(name, spot, desk);
            named.first().copied().filter(|_| named.len() == 1)
        })
    }

    fn find_label(&mut self, name: &str, spot: Spot, desk: &Workspace) -> Vec<Place> {
        let rows = self.rows(desk);
        let wanted = name.to_lowercase();
        self.reachable()
            .into_iter()
            // The rail, a header and a pane can all carry one terminal's title.
            .filter(|(target, ..)| !matches!(target, Target::Pane(_) | Target::Header(_)))
            .filter(|(target, ..)| self.label(*target, &rows, desk).to_lowercase() == wanted)
            .filter_map(|(target, bounds, center)| self.spot(target, bounds, center, spot))
            .collect()
    }

    /// Elements that belong to the same thing as one that does not exist.
    fn similar(&self, name: &str, desk: &Workspace) -> Vec<String> {
        let Some((owner, _)) = name.rsplit_once('/') else {
            return vec![];
        };
        self.reachable()
            .into_iter()
            .map(|(target, ..)| self.reference(target, desk))
            .filter(|other| other.rsplit_once('/').is_some_and(|(of, _)| of == owner))
            .collect()
    }

    /// Scroll a list or the tab bar so that a named element comes into view.
    fn reveal(&mut self, name: &str, desk: &Workspace) -> bool {
        let Some((kind, rest)) = name.split_once(':') else {
            return false;
        };
        let index = rest.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        match (kind, index) {
            ("tab" | "tab-close" | "preview", Some(i)) => {
                let last = desk.layout.tabs.len().saturating_sub(1);
                if i > last || self.max_offset <= 0. {
                    return false;
                }
                self.tab_offset = self.max_offset * i as f32 / last.max(1) as f32;
                self.reveal_tab = false;
                true
            }
            ("item", Some(i)) if self.menu == Some(Menu::History) => {
                let listed = self.result_listed(i, desk);
                if listed {
                    self.choice = i;
                }
                listed
            }
            ("item" | "shortcut", Some(i)) if self.menu.is_some() => {
                let count = self.rows(desk).len();
                if i < count {
                    self.choice = i;
                }
                i < count
            }
            ("option", Some(i)) => {
                self.hover_option(i);
                true
            }
            ("pref", _) => self.reveal_preference(rest.split('/').next().unwrap_or(rest)),
            ("agent", _) => self.reveal_agent(rest),
            _ => false,
        }
    }

    /// Every line of the open list.
    fn rows(&mut self, desk: &Workspace) -> Vec<Row> {
        match self.menu {
            None
            | Some(Menu::Welcome | Menu::Stats | Menu::Hub | Menu::Inventory | Menu::Review) => {
                vec![]
            }
            Some(Menu::Preferences) => self.preference_rows(desk),
            Some(Menu::Agents) => self.agent_rows(),
            Some(Menu::Find(_) | Menu::History) => self.result_rows(desk),
            Some(_) if self.filtering() => vec![],
            Some(_) => {
                let items = self.items(desk);
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| {
                        let label = match item.action {
                            Action::Focus(id) if !visible_label(&item.title) => {
                                let caption = desk.caption(id);
                                format!("{} {}", caption.number, caption.title)
                            }
                            _ => item.title.clone(),
                        };
                        Row {
                            reference: format!("item:{}", i + 1),
                            label,
                            detail: item.shortcut.clone(),
                            selected: i == self.choice,
                        }
                    })
                    .collect()
            }
        }
    }

    fn snapshot(&mut self, desk: &Workspace) -> Value {
        let rows = self.rows(desk);
        let elements: Vec<_> = self
            .reachable()
            .into_iter()
            .map(|(target, bounds, _)| {
                let mut element = json!({
                    "ref": self.reference(target, desk),
                    "label": self.label(target, &rows, desk),
                    "x": bounds.x.round() as i32,
                    "y": bounds.y.round() as i32,
                    "width": bounds.w.round() as i32,
                    "height": bounds.h.round() as i32,
                });
                if self.is_selected(target, &rows, desk) {
                    element["selected"] = json!(true);
                }
                if self.hover == Some(target) {
                    element["hovered"] = json!(true);
                }
                element
            })
            .collect();
        let menu = self.menu.map(|menu| {
            let text = match menu {
                Menu::Preferences => self.option_text(),
                _ if self.takes_text() => Some(self.edit.value().to_owned()),
                _ => None,
            };
            json!({
                "name": menu.name(),
                "pane": menu.pane(),
                "text": text,
                "note": self.note(desk),
                "rows": rows
                    .iter()
                    .map(|row| json!({
                        "ref": row.reference,
                        "label": row.label,
                        "detail": row.detail,
                        "selected": row.selected,
                    }))
                    .collect::<Vec<_>>(),
            })
        });
        let toast = self
            .toast
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(1450));
        // A window without focus has yet to show the hold, and drops input all
        // the same.
        let hold = self.hold.or(desk.interrupted.then_some(Hold::Ended));
        json!({
            "window": self.single.map_or(json!("main"), |id| json!(id)),
            "width": self.size.w.round() as i32,
            "height": self.size.h.round() as i32,
            "mode": self.mode.name(),
            "zoomed": self.zoomed,
            "selected_pane": self.selected(desk),
            "vertical_tabs": self.sidebar(desk),
            "menu": menu,
            "toast": toast.map(|(text, _)| text),
            "alert": desk.message(),
            // Typing goes nowhere until Escape or a click.
            "paused": hold.map(|hold| hold.message(desk.message()).0),
            "elements": elements,
        })
    }

    /// The text of a dialog that is not in its rows.
    fn note(&self, desk: &Workspace) -> Option<String> {
        self.save_error.clone().or_else(|| {
            Some(match self.menu? {
                Menu::Confirm(id) if desk.terms.contains_key(&id) => {
                    format!("End {}? Running jobs will stop.", desk.caption(id).title)
                }
                Menu::ConfirmTab(id) => {
                    let tab = desk.layout.tabs.iter().find(|tab| tab.id == id)?;
                    let title = desk.tab_caption(tab.active).title;
                    match tab.tree.ids().len() {
                        1 => format!("Close {title}? Running jobs will stop."),
                        n => format!("Close {title}? All {n} of its terminals will stop."),
                    }
                }
                Menu::Quit => format!("End this session and its {} terminals?", desk.terms.len()),
                Menu::ReplaceLayout(_) => {
                    format!("Replace the saved layout {:?}?", self.edit.value())
                }
                Menu::Record => self.recorder.as_ref()?.summary(),
                Menu::Find(_) | Menu::History => self.history.summary(),
                _ => return None,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_target_can_name_a_part_a_cell_or_a_point() {
        let parse = |text| Spot::parse(text).unwrap();
        assert_eq!(parse("tab:2"), ("tab:2", Spot::Any));
        assert_eq!(parse("pane:5@right"), ("pane:5", Spot::Part(0.92, 0.5)));
        assert_eq!(parse("pane:5@0.25,1"), ("pane:5", Spot::Part(0.25, 1.)));
        assert_eq!(parse("pane:5@12:3"), ("pane:5", Spot::Cell(12, 3, 0.)));
        assert_eq!(parse("@120,40"), ("", Spot::Pixel(120., 40.)));
        // Titles such as this one appear in tabs all the time.
        assert_eq!(parse("me@host"), ("me@host", Spot::Any));
        assert_eq!(parse("pane:5@2,2"), ("pane:5@2,2", Spot::Any));
        assert_eq!(parse("pane:5@0:3"), ("pane:5@0:3", Spot::Any));
        assert_eq!(parse("@inf,0"), ("@inf,0", Spot::Any));
        assert_eq!(parse("@0,inf"), ("@0,inf", Spot::Any));
    }

    #[test]
    fn hidden_controls_know_what_reveals_them() {
        assert_eq!(parents("tab-close:3"), ["tab:3"]);
        assert_eq!(parents("pane:7/pop-out"), ["header:7", "tile:7"]);
        assert!(parents("pane:7").is_empty());
        assert!(parents("confirm").is_empty());
    }
}
