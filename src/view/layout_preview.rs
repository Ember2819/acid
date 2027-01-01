//! Inspect one saved workspace at a time. Reading a diagram never opens a
//! terminal. Browsing its tabs doesn't change the focus saved in the file.
use super::parts::{GUTTER, INSET};
use super::*;
use crate::{
    blueprint::Blueprint,
    icons::Icon,
    terminal::{clean_label, short_path},
    theme::mix,
};
use gpui::FontWeight as W;

const CANVAS: Rect = Rect {
    x: 0.,
    y: 0.,
    w: 1680.,
    h: 1050.,
};

struct Pane {
    area: Rect,
    folder: String,
    path: String,
    active: bool,
}

struct Tab {
    title: String,
    panes: Vec<Pane>,
}

struct Diagram {
    tabs: Vec<Tab>,
    tab: usize,
    summary: String,
}

impl Diagram {
    fn read(saved: Blueprint) -> anyhow::Result<Self> {
        let (layout, paths) = saved.preview()?;
        let total = paths.len();
        let count = layout.tabs.len();
        let summary = format!(
            "{count} {}  ·  {total} {}",
            if count == 1 { "tab" } else { "tabs" },
            if total == 1 { "terminal" } else { "terminals" }
        );
        let tabs = layout
            .tabs
            .iter()
            .map(|tab| {
                // Use full-size terminal geometry before projecting the splits.
                // At thumbnail scale every pane would hit its minimum size.
                let mut leaves = Vec::new();
                tab.tree.layout(CANVAS, &mut leaves, &mut Vec::new());
                let panes = leaves
                    .into_iter()
                    .map(|(id, area)| {
                        let directory = &paths[id as usize];
                        let path = short_path(directory);
                        let folder = if path == "~" || path == "/" {
                            path.clone()
                        } else {
                            directory
                                .file_name()
                                .map(|f| clean_label(&f.to_string_lossy()))
                                .unwrap_or_default()
                        };
                        Pane {
                            area,
                            folder,
                            path,
                            active: id == tab.active,
                        }
                    })
                    .collect();
                Tab {
                    title: clean_label(&tab.name),
                    panes,
                }
            })
            .collect();
        Ok(Self {
            tabs,
            tab: layout.index,
            summary,
        })
    }
}

#[derive(Default)]
pub(super) struct Preview {
    selection: Option<usize>,
    reader: Option<Reader>,
    diagram: Option<Result<Diagram, ()>>,
}

impl Preview {
    /// Whether the diagram of the selected layout is still being read.
    pub(super) fn loading(&self) -> bool {
        self.selection.is_some() && self.diagram.is_none()
    }
}

struct Reader {
    requests: async_channel::Sender<(usize, String)>,
    _task: gpui::Task<()>,
}

impl Reader {
    fn new(cx: &mut Context<View>) -> Self {
        // A long drag over the list mustn't fan out into one blocking
        // filesystem worker per row. Only the latest request is interesting.
        let (requests, rx) = async_channel::bounded::<(usize, String)>(1);
        let task = cx.spawn(async move |weak, cx| {
            while let Ok((index, name)) = rx.recv().await {
                let Ok(files) = weak.read_with(cx, |view, cx| view.workspace.read(cx).files())
                else {
                    break;
                };
                let read = move || files.layout(&name).and_then(Diagram::read);
                let diagram = smol::unblock(move || read().map_err(|_| ())).await;
                if weak
                    .update(cx, |view, cx| {
                        let preview = &mut view.catalog.preview;
                        if preview.selection == Some(index) && rx.is_empty() {
                            preview.diagram = Some(diagram);
                            view.motion.remove(Key::Diagram);
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            requests,
            _task: task,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Position {
    Hidden,
    Beside,
    Below,
}

impl Position {
    pub fn for_area(area: Rect) -> Self {
        if area.w >= 536. && area.h >= 286. {
            Self::Beside
        } else if area.w >= 292. && area.h >= 374. {
            Self::Below
        } else {
            Self::Hidden
        }
    }

    pub fn extra_height(self) -> f32 {
        if self == Self::Below { 200. } else { 0. }
    }

    pub fn rows(self, count: usize) -> usize {
        if self == Self::Beside {
            count.max(7)
        } else {
            count
        }
    }

    pub fn width(self) -> f32 {
        if self == Self::Beside { 612. } else { 456. }
    }
}

impl View {
    pub(super) fn schedule_diagram(&mut self, area: Rect, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Layouts)
            || self.restoring.is_some()
            || Position::for_area(area.inset(9.)) == Position::Hidden
        {
            return;
        }
        let items = self.items(self.workspace.read(cx));
        let selected = items
            .get(self.choice.min(items.len().saturating_sub(1)))
            .and_then(|item| {
                if let Action::ApplyLayout(index) = item.action {
                    Some(index)
                } else {
                    None
                }
            });
        let preview = &mut self.catalog.preview;
        if preview.selection == selected {
            return;
        }
        preview.selection = selected;
        preview.diagram = None;
        if let Some(index) = selected {
            let reader = preview.reader.get_or_insert_with(|| Reader::new(cx));
            let _ = reader
                .requests
                .force_send((index, self.catalog.names[index].clone()));
        }
    }

    pub(super) fn browse_diagram(&mut self, forward: bool) {
        if let Some(Ok(diagram)) = &mut self.catalog.preview.diagram {
            let count = diagram.tabs.len();
            if count > 1 {
                diagram.tab = (diagram.tab + if forward { 1 } else { count - 1 }) % count;
                self.motion.remove(Key::Diagram);
            }
        }
    }

    /// Return the part of the menu left for the list. Use the animated
    /// bounds so neither side can paint over the other during filtering.
    pub(super) fn draw_diagram(
        &mut self,
        p: &mut Paint,
        position: Position,
        r: Rect,
        head: f32,
    ) -> Rect {
        let (list, bounds, rule) = match position {
            Position::Hidden => return r,
            Position::Beside => {
                let list = Rect {
                    w: (r.w * 0.45).round(),
                    ..r
                };
                let bounds = Rect::new(list.right(), r.y + head, r.w - list.w, r.h - head - 7.);
                (
                    list,
                    bounds,
                    Rect::new(bounds.x, r.y + head - GUTTER, 1., r.h - head + GUTTER - 1.),
                )
            }
            Position::Below => {
                let list = Rect {
                    h: (r.h - position.extra_height()).clamp((head + 39.).min(r.h), r.h),
                    ..r
                };
                let bounds = Rect::new(
                    r.x,
                    list.bottom() + 5.,
                    r.w,
                    r.bottom() - list.bottom() - 12.,
                );
                (
                    list,
                    bounds,
                    Rect::new(r.x + 1., list.bottom(), r.w - 2., 1.),
                )
            }
        };
        if bounds.h >= 106. {
            p.tint(rule, 0., parts::EDGE);
            self.paint_diagram(p, bounds);
        }
        list
    }

    fn paint_diagram(&mut self, p: &mut Paint, bounds: Rect) {
        let t = p.theme;
        let area = Rect::new(bounds.x + INSET, bounds.y, bounds.w - 2. * INSET, bounds.h);
        let Some(result) = &self.catalog.preview.diagram else {
            return;
        };
        let Ok(diagram) = result else {
            p.centered(
                area,
                "Can’t preview this layout",
                13.,
                W::NORMAL,
                t.dim(false),
            );
            return;
        };
        let tab = &diagram.tabs[diagram.tab];
        let count = diagram.tabs.len();
        let header = Rect::new(area.x, area.y, area.w, 28.);
        let mut title = header;
        if count > 1 {
            let label = format!("{} / {count}", diagram.tab + 1);
            let w = p.measure(&label, 12., W::NORMAL).ceil().max(45.);
            let page = Rect::new(header.right() - w - 20., header.y, w, header.h);
            p.centered(page, &label, 12., W::NORMAL, t.dim(false));
            for (forward, x, icon) in [
                (false, page.x - 23., Icon::Left),
                (true, page.right() + 1., Icon::Right),
            ] {
                let b = Rect::new(x, header.cy() - 11., 22., 22.);
                self.icon_face(p, b, icon, Target::LayoutTab(forward));
                self.hits.push(Hit {
                    target: Target::LayoutTab(forward),
                    bounds: b,
                });
            }
            title.w = page.x - header.x - 28.;
        }
        p.note(title, &diagram.summary, t.dim(false));
        let h = (area.h - 66.).min(area.w * 0.63);
        let image = Rect::new(area.x, area.cy() - h * 0.5 - 1., area.w, h);
        let mut path = "";
        p.clip(area, |p| {
            p.alpha *= self.motion.value(Key::Diagram, 1., 110.);
            for (i, pane) in tab.panes.iter().enumerate() {
                let a = pane.area;
                let tile = Rect::new(
                    image.x + a.x * image.w / CANVAS.w,
                    image.y + a.y * image.h / CANVAS.h,
                    a.w * image.w / CANVAS.w,
                    a.h * image.h / CANVAS.h,
                )
                .inset(1.)
                .rounded();
                if tile.w < 1. || tile.h < 1. {
                    continue;
                }
                let target = Target::LayoutFolder(i);
                let hot = self.hover == Some(target);
                let (bg, border, fg) = if pane.active {
                    (mix(t.background, t.foreground, 0.1), t.ink(0.34), t.text())
                } else {
                    (
                        t.background,
                        t.ink(if hot { 0.34 } else { 0.16 }),
                        if hot { t.text() } else { t.dim(false) },
                    )
                };
                p.panel(
                    tile,
                    radius::ITEM.min(tile.w.min(tile.h) * 0.24),
                    bg,
                    Some(border),
                );
                if tile.w > 34. && tile.h > 23. {
                    p.centered(tile.inset(5.), &pane.folder, 12., W::NORMAL, fg);
                }
                self.hits.push(Hit {
                    target,
                    bounds: tile,
                });
                if hot || (path.is_empty() && pane.active) {
                    path = &pane.path;
                }
            }
            let mut footer = Rect::new(area.x, area.bottom() - 28., area.w, 28.);
            if !tab.title.is_empty() {
                let name = Rect {
                    w: footer.w * 0.48,
                    ..footer
                };
                let offset = p.note(name, &tab.title, t.text()) + 9.;
                footer.x += offset;
                footer.w -= offset;
            }
            let path = p.fit_suffix(path, footer.w, 12., W::NORMAL);
            p.note(footer, &path, t.dim(false));
        });
    }
}
