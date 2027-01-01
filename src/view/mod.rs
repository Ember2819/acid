mod agents;
mod arrange;
mod catalog;
mod controls;
mod draw;
mod drop_files;
mod glide;
mod grid_find;
mod history;
mod hub;
mod ime;
mod inventory;
mod layout_preview;
mod links;
mod menu;
mod parts;
mod preferences;
mod projects;
mod radius;
mod reflow;
pub mod remote;
mod restore;
mod review;
mod save;
mod shortcuts;
mod stats;
mod tabs;
mod trace;
mod welcome;
mod windows;

use std::{
    io::Write,
    time::{Duration, Instant},
};

use alacritty_terminal::index::Side;
use anyhow::{Context as _, Result};
use gpui::{
    App, AppContext, Bounds, Context, CursorStyle, DispatchPhase, Entity, FocusHandle, IntoElement,
    Keystroke, MouseButton, MouseMoveEvent, Render, Task, Window, WindowBounds, WindowDecorations,
    WindowKind, WindowOptions, canvas, div, prelude::*, px, size,
};

use crate::keys::PhysicalKey;
use crate::{
    commands::Action,
    layout::{Axis, Divider, Id, Rect},
    motion::{Key, Motion},
    paint::{Metrics, Paint},
    workspace::{Startup, Workspace},
};

pub use windows::open;

const SIDEBAR_AT: f32 = 620.;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Mode {
    #[default]
    Tabs,
    Grid(Id),
    Lift(Id, Rect),
}

/// Why the keyboard is kept from the visible terminal, until Escape or a click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    /// The active terminal ended before the user finished typing or copying.
    Ended,
    /// Another session was chosen, and its window does not have the focus yet.
    Switching,
    /// The requested new tab or split did not open.
    Unavailable,
}

impl Hold {
    fn message(self, error: Option<&str>) -> (&str, &'static str) {
        match self {
            Self::Ended => ("Terminal closed", "Esc or click to type here"),
            Self::Switching => (
                error.unwrap_or("Switching sessions"),
                "Esc or click to stay here",
            ),
            Self::Unavailable => (
                error.unwrap_or("Couldn’t open terminal"),
                "Esc or click to resume",
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Welcome,
    Agents,
    Commands,
    Shortcuts,
    Record,
    Preferences,
    Stats,
    Inventory,
    Hub,
    Review,
    Sessions,
    Projects,
    SaveLayout,
    ReplaceLayout(crate::settings::Revision),
    Layouts,
    Switch,
    Rename(Id),
    Find(Id),
    History,
    Confirm(Id),
    ConfirmTab(Id),
    Quit,
    Context(Id),
    Tab(Id),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Welcome(welcome::Hit),
    Agent(agents::Hit),
    Stats(stats::Hit),
    Inventory(inventory::Hit),
    Hub(hub::Hit),
    Review(review::Hit),
    Action(Action),
    PaneAction(Id, Action),
    Tab(Id),
    Pane(Id),
    Header(Id),
    Thumbnail(Id),
    Preview(Id),
    Divider(Id),
    Move,
    Resize,
    Dismiss,
    Backdrop,
    MenuItem(usize),
    LayoutTab(bool),
    LayoutFolder(usize),
    EditShortcut(usize),
    ClearShortcut,
    ResetShortcut,
    Preference(usize, i8),
    Option(usize),
    OptionsBack,
    CloseOptions,
    Menu,
    Confirm,
    Cancel,
    FindNext(bool),
    Regex,
    SearchScope,
    TabClose(Id),
    Alert,
    DismissPaste(Id),
    CancelPaste(Id, crate::paste::Ticket),
    Strip,
    ScrollTabs(bool),
    Scrollbar(Id),
}

impl Target {
    fn tab(self) -> Option<Id> {
        match self {
            Self::Tab(id) | Self::TabClose(id) | Self::Preview(id) => Some(id),
            _ => None,
        }
    }

    fn cursor(self) -> CursorStyle {
        match self {
            Self::Pane(_) => CursorStyle::IBeam,
            Self::Header(_)
            | Self::Move
            | Self::Strip
            | Self::Menu
            | Self::LayoutFolder(_)
            | Self::Backdrop
            | Self::Dismiss
            | Self::CloseOptions => CursorStyle::Arrow,
            Self::Resize => CursorStyle::ResizeUpLeftDownRight,
            _ => CursorStyle::PointingHand,
        }
    }
}

#[derive(Clone, Copy)]
struct Hit {
    target: Target,
    bounds: Rect,
}

#[derive(Clone, Copy)]
struct Surface {
    id: Id,
    body: Rect,
    metrics: Metrics,
}

impl Surface {
    fn cell(self, x: f32, y: f32) -> (usize, usize, Side) {
        let col = ((x - self.body.x) / self.metrics.width).max(0.);
        let row = ((y - self.body.y) / self.metrics.height).max(0.);
        (
            col as usize,
            row as usize,
            if col.fract() < 0.5 {
                Side::Left
            } else {
                Side::Right
            },
        )
    }
}

#[derive(Clone, Copy)]
enum Drag {
    Select(Surface),
    Divider(Divider),
    Arrange {
        source: Id,
        origin: (f32, f32),
        x: f32,
        y: f32,
        moved: bool,
    },
    Tab(tabs::TabDrag),
    Lift(Id, Rect, f32, f32, bool),
    Scrollbar(Surface, f32, usize),
}

/// A button whose press a program was told about, and the last cell it knows of.
#[derive(Clone, Copy)]
struct Report {
    id: Id,
    button: MouseButton,
    cell: (usize, usize),
}

struct View {
    handle: gpui::WindowHandle<Self>,
    saving: Option<save::Pending>,
    restoring: Option<restore::Pending>,
    save_error: Option<String>,
    workspace: Entity<Workspace>,
    focus: FocusHandle,
    single: Option<Id>,
    /// The compositor switched directly from this session's main window.
    from_main: bool,
    dock_close: Option<Task<()>>,
    mode: Mode,
    zoomed: bool,
    pty_focus: Option<Id>,
    repeats: crate::copy_mode::Repeats,
    /// Repeats belong to the pane that received the original keystroke.
    key_recipient: Option<Id>,
    /// A release goes only to the terminal that received the corresponding press.
    pressed: controls::Pressed,
    modifiers: gpui::Modifiers,
    mouse_cell: Option<(Id, usize, usize)>,
    size: Rect,
    starting: Option<windows::Launch>,
    /// May this window send its geometry to live terminals? See windows::settle.
    settled: bool,
    hits: Vec<Hit>,
    surfaces: Vec<Surface>,
    dividers: Vec<Divider>,
    positions: Vec<(Id, Rect)>,
    reflows: Option<reflow::Reflows>,
    motion: Motion,
    trace: Option<trace::Frames>,
    drag: Option<Drag>,
    /// Oldest first. Unlike `drag`, these outlive shortcuts and layout changes.
    reports: Vec<Report>,
    incoming: Option<drop_files::Incoming>,
    hover: Option<Target>,
    hover_ready: bool,
    hover_since: Instant,
    tab_hint: Option<(Rect, String)>,
    hover_timer: Option<gpui::Task<()>>,
    strip: bool,
    tab_slots: Vec<(usize, Rect)>,
    /// The selected tab, its place, and whether the rail showed it when last drawn.
    tab_place: Option<(Id, usize, bool)>,
    glide: Option<glide::Glide>,
    last_lifted_click: Option<Id>,
    /// Suppress previews in the click area even if a new tab moves under it.
    last_press: Option<(Target, (f32, f32))>,
    tab_offset: f32,
    tab_step: f32,
    wheel: f32,
    max_offset: f32,
    reveal_tab: bool,
    menu: Option<Menu>,
    hold: Option<Hold>,
    preferences: Option<preferences::Original>,
    recorder: Option<shortcuts::Recorder>,
    edit: menu::Editor,
    agents: agents::Ui,
    filter_origin: Option<Id>,
    paused_filter: Option<grid_find::PausedFilter>,
    ime: ime::Composition,
    choice: usize,
    history: history::Search,
    stats: stats::Stats,
    inventory: inventory::Inventory,
    hub: hub::Hub,
    welcome: Option<welcome::Setup>,
    projects: Vec<crate::projects::Project>,
    review: review::Review,
    link: Option<(Id, crate::text_index::Link)>,
    link_press: Option<(f32, f32)>,
    menu_anchor: (f32, f32),
    menu_scroll: menu::ListScroll,
    catalog: catalog::Catalog,
    toast: Option<(String, Instant)>,
    last_title: String,
    pinch: f32,
}

impl View {
    fn new(
        workspace: Entity<Workspace>,
        single: Option<Id>,
        starting: Option<windows::Launch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            this.dock_focus(active, cx);
            if !active {
                this.pressed.clear();
                this.repeats.mute();
                this.modifiers = Default::default();
                this.dismiss_hover();
                this.hover = None;
                this.last_press = None;
                this.drag = None;
                this.release_reports(this.workspace.read(cx));
                this.link_press = None;
                this.link = None;
                this.ime.clear();
                // After focus moves elsewhere, returning here is an explicit choice.
                this.hold = this.hold.filter(|h| *h != Hold::Switching);
                if let Some(id) = this.pty_focus.take() {
                    this.workspace.update(cx, |desk, cx| {
                        if let Some(t) = desk.terms.get_mut(&id)
                            && t.focus(false)
                        {
                            cx.notify();
                        }
                    });
                }
            }
            cx.notify();
        })
        .detach();
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |this, cx| this.can_close(cx))
                .unwrap_or(true)
        });
        let mut view = Self {
            handle: gpui::WindowHandle::new(window.window_handle().window_id()),
            saving: None,
            restoring: None,
            save_error: None,
            workspace,
            focus,
            single,
            from_main: false,
            dock_close: None,
            mode: Mode::Tabs,
            zoomed: false,
            pty_focus: None,
            repeats: Default::default(),
            key_recipient: None,
            pressed: Default::default(),
            modifiers: Default::default(),
            mouse_cell: None,
            size: Rect::default(),
            starting,
            settled: false,
            hits: vec![],
            surfaces: vec![],
            dividers: vec![],
            positions: vec![],
            reflows: None,
            motion: Motion::default(),
            trace: trace::Frames::from_env(),
            drag: None,
            reports: Vec::new(),
            incoming: None,
            hover: None,
            hover_ready: false,
            hover_since: Instant::now(),
            tab_hint: None,
            hover_timer: None,
            strip: false,
            tab_slots: Vec::new(),
            tab_place: None,
            glide: None,
            last_lifted_click: None,
            last_press: None,
            tab_offset: 0.,
            tab_step: 0.,
            wheel: 0.,
            max_offset: 0.,
            reveal_tab: true,
            menu: None,
            hold: None,
            preferences: None,
            recorder: None,
            edit: menu::Editor::default(),
            agents: agents::Ui::default(),
            filter_origin: None,
            paused_filter: None,
            ime: ime::Composition::default(),
            choice: 0,
            history: history::Search::default(),
            stats: stats::Stats::default(),
            inventory: Default::default(),
            hub: Default::default(),
            welcome: None,
            projects: vec![],
            review: Default::default(),
            link: None,
            link_press: None,
            menu_anchor: (0., 0.),
            menu_scroll: Default::default(),
            catalog: Default::default(),
            toast: None,
            last_title: String::new(),
            pinch: 0.,
        };
        if single.is_none() && view.workspace.read(cx).welcome {
            view.open_welcome(view.workspace.clone().read(cx));
        }
        view
    }

    // Keep returning the visible pane until draw selects a successor. If it
    // exits between frames, input handlers must drop events for that pane.
    fn selected(&self, desk: &Workspace) -> Id {
        self.single.unwrap_or_else(|| match self.mode {
            Mode::Grid(id) | Mode::Lift(id, _) => id,
            Mode::Tabs => desk.layout.focused(),
        })
    }

    /// Whether the keyboard is held. The active window takes over a hold left by
    /// a terminal that ended, unless it is the window that ends with it.
    fn holding(&mut self, desk: &mut Workspace) -> bool {
        if self.single.is_none_or(|id| desk.terms.contains_key(&id))
            && std::mem::take(&mut desk.interrupted)
        {
            self.hold = Some(Hold::Ended);
            self.drag = None;
            self.link_press = None;
            self.ime.clear();
        }
        self.hold.is_some()
    }

    fn input_paused(&self, desk: &Workspace) -> bool {
        self.hold.is_some() || desk.interrupted
    }

    fn resume_input(&mut self, desk: &mut Workspace, cx: &mut Context<Workspace>) {
        if matches!(self.hold, Some(Hold::Unavailable | Hold::Switching)) {
            desk.alert = None;
        }
        self.hold = None;
        desk.interrupted = false;
        cx.notify();
    }

    fn hit(&mut self, target: Target, bounds: Rect) {
        if bounds.w > 0. && bounds.h > 0. {
            self.hits.push(Hit { target, bounds });
        }
    }

    fn at(&self, x: f32, y: f32) -> Option<Target> {
        self.hits
            .iter()
            .rev()
            .find(|h| h.bounds.contains(x, y))
            .map(|h| h.target)
    }

    fn cursor(&self) -> CursorStyle {
        if matches!(
            self.drag,
            Some(Drag::Arrange { moved: true, .. } | Drag::Tab(tabs::TabDrag { moved: true, .. }))
        ) {
            return CursorStyle::ClosedHand;
        }
        if let Some(Target::Divider(id)) = self.hover
            && let Some(d) = self.dividers.iter().find(|d| d.id == id)
        {
            return match d.axis {
                Axis::Rows => CursorStyle::ResizeUpDown,
                Axis::Columns => CursorStyle::ResizeLeftRight,
            };
        }
        if self.link.is_some() {
            return CursorStyle::PointingHand;
        }
        self.hover.map(Target::cursor).unwrap_or_default()
    }

    // A pointer can enter a header exactly over a control that only appears on
    // hover. Give that control its highlight and tooltip without a second move.
    fn revealed_control(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settled_hover(window, cx);
        let Some(parent @ (Target::Header(_) | Target::Thumbnail(_) | Target::Tab(_))) = self.hover
        else {
            return;
        };
        if self.drag.is_some() || self.menu.is_some() || !window.is_window_hovered() {
            return;
        }
        let point = window.mouse_position();
        let target = self.at(point.x.into(), point.y.into());
        match (parent, target) {
            (Target::Tab(a), Some(Target::TabClose(b)))
            | (Target::Header(a) | Target::Thumbnail(a), Some(Target::PaneAction(b, _)))
                if a == b =>
            {
                self.hover_changed(target, cx);
                window.request_animation_frame();
            }
            _ => {}
        }
    }

    // Tabs and tiles can move without the pointer. Re-evaluate them once
    // motion settles, but never start a fresh preview timer after a click.
    fn settled_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hover) = self.hover else { return };
        let rail = self.mode == Mode::Tabs && hover.tab().is_some();
        if self.motion.running
            || self.drag.is_some()
            || !rail && !matches!(self.mode, Mode::Grid(_))
            || self.menu.is_some() && !self.filtering()
            || !window.is_window_hovered()
        {
            return;
        }
        let point = window.mouse_position();
        let target = self.at(point.x.into(), point.y.into());
        if target != self.hover {
            if rail && !self.hover_ready && self.hover_timer.is_none() {
                self.hover = target;
            } else {
                self.hover_changed(target, cx);
            }
            window.request_animation_frame();
        }
    }

    fn sidebar(&self, desk: &Workspace) -> bool {
        desk.sidebar && self.size.w >= SIDEBAR_AT
    }

    fn dismiss_hover(&mut self) {
        self.strip = false;
        self.hover_ready = false;
        self.hover_timer = None;
    }

    fn hover_changed(&mut self, target: Option<Target>, cx: &mut Context<Self>) {
        if self.hover == target {
            return;
        }
        let was_closing = matches!(self.hover, Some(Target::TabClose(_)));
        let old = self.hover.and_then(Target::tab);
        let tab = target.and_then(Target::tab);
        self.hover = target;
        self.hover_since = Instant::now();
        cx.notify();
        // Give the close control its own tooltip instead of opening a
        // preview strip under a pointer about to dismiss a tab.
        let closing = matches!(target, Some(Target::TabClose(_)));
        if tab.is_some() && tab == old && !closing && !was_closing {
            return;
        }
        self.hover_timer = None;
        self.hover_ready = false;
        if closing || tab.is_none() && target != Some(Target::Strip) {
            self.strip = false;
        }
        if self.drag.is_some()
            || self.menu.is_some()
            || tab.is_some() && self.last_press.is_some()
            || tab.is_none() && !matches!(target, Some(Target::Action(_) | Target::PaneAction(..)))
        {
            return;
        }
        let settings = &self.workspace.read(cx).settings;
        let delay =
            if !closing && tab.is_some() && settings.previews && !self.workspace.read(cx).sidebar {
                settings.preview_delay
            } else {
                400
            };
        self.hover_timer = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.menu.is_some() || this.drag.is_some() {
                    return;
                }
                this.hover_ready = true;
                if !closing && tab.is_some() && this.mode == Mode::Tabs {
                    let desk = this.workspace.read(cx);
                    this.strip =
                        desk.settings.previews && desk.layout.tabs.len() > 1 && !this.sidebar(desk);
                }
                cx.notify();
            });
        }));
    }

    fn flash(&mut self, text: impl Into<String>, cx: &mut Context<Workspace>) {
        self.toast = Some((text.into(), Instant::now()));
        cx.spawn(async |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1450))
                .await;
            cx.update(|cx| cx.refresh_windows());
        })
        .detach();
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let desk = self.workspace.read(cx);
        let root = div()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key_down));
        let window_radius = if self.single.is_some() && cx.compositor_name() == "Wayland" {
            let radius = radius::window(window, cx);
            window.set_client_corner_radii(px(radius).into());
            radius
        } else {
            0.
        };
        if self.starting.is_some() || desk.terms.is_empty() {
            return root
                .bg(gpui::rgb(desk.theme.background))
                .rounded(px(window_radius));
        }
        let view = cx.entity();
        if !cx.has_active_drag() {
            self.incoming = None;
        }
        self.schedule_search(cx);
        self.schedule_stats(cx);
        self.schedule_inventory(cx);
        self.schedule_hub(cx);
        self.schedule_review(cx);
        self.schedule_palette_preview(cx);
        self.refresh_link(window, cx);
        let cursor = self.cursor();
        let size = window.viewport_size();
        let area = Rect::new(0., 0., size.width.into(), size.height.into());
        self.schedule_diagram(area, cx);
        root.cursor(cursor)
            .on_key_up(cx.listener(Self::key_up))
            .on_modifiers_changed(cx.listener(Self::modifiers_changed))
            .on_any_mouse_down(cx.listener(Self::mouse_down))
            .on_drag_move::<gpui::ExternalPaths>(cx.listener(Self::drag_files))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_scroll(cx.listener(Self::scroll))
            .on_pinch(cx.listener(Self::pinch))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        ime::register(&view, bounds, window, cx);
                        Self::watch_files(view.clone(), window);
                        // The release belongs to whoever received the press. A key
                        // press can clear GPUI's hovered hitbox mid-gesture, even
                        // without the pointer moving or leaving the window.
                        let released = view.clone();
                        window.on_mouse_event(
                            move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase == DispatchPhase::Capture {
                                    released.update(cx, |this, cx| {
                                        if !bounds.contains(&event.position) {
                                            this.link_press = None;
                                        }
                                        this.mouse_up(event, window, cx);
                                    });
                                }
                            },
                        );
                        // Leaving for a desktop bar need not send a final motion.
                        let left = view.clone();
                        window.on_mouse_event(move |_: &gpui::MouseExitEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                left.update(cx, |this, cx| {
                                    this.last_press = None;
                                    this.hover_changed(None, cx);
                                });
                            }
                        });
                        let dragged = view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture && !bounds.contains(&event.position)
                            {
                                dragged.update(cx, |this, cx| {
                                    this.link_press = None;
                                    if this.drag.is_some() || !this.reports.is_empty() {
                                        this.mouse_move(event, window, cx);
                                    }
                                });
                            }
                        });
                        view.update(cx, |this, cx| {
                            let workspace = this.workspace.clone();
                            workspace.update(cx, |desk, cx| {
                                if desk.terms.is_empty() {
                                    return;
                                }
                                if this.single.is_some_and(|id| !desk.terms.contains_key(&id)) {
                                    return;
                                }
                                let fonts = desk.fonts.clone();
                                let mut paint = Paint {
                                    window,
                                    cx,
                                    fonts: &fonts,
                                    theme: desk.theme,
                                    window_radius,
                                    alpha: 1.,
                                };
                                this.draw(area, desk, &mut paint);
                            });
                            this.revealed_control(window, cx);
                        });
                    },
                )
                .size_full(),
            )
    }
}
