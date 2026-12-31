//! A terminal's miniature is rasterized once per snapshot, independently of
//! its size on screen. During an overview transition GPUI scales the same
//! texture for every frame, without creating a glyph atlas for each scale.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use gpui::{Bounds, Context, RenderImage, Window, point, px, size};
use image::Frame;

mod framing;
use framing::Framing;

use crate::{
    layout::{Id, Rect},
    miniature::Rasterizer,
    terminal::Screen,
    theme::Theme,
    workspace::Workspace,
};

/// Keep a large workspace close to the texture cost of 32 ordinary
/// thumbnails. The discrete sizes also keep the glyph cache reusable.
fn preview_side(count: usize) -> u16 {
    match count {
        ..=32 => 512,
        33..=56 => 384,
        57..=80 => 320,
        81..=128 => 256,
        129..=224 => 192,
        _ => 128,
    }
}

#[derive(Clone)]
pub struct Miniature {
    pub image: Arc<RenderImage>,
    framing: Framing,
}

impl Miniature {
    pub fn bounds(&self, area: Rect, detail: f32) -> Rect {
        let source = self.image.size(0);
        self.framing.place(
            area,
            source.width.0.max(1) as f32,
            source.height.0.max(1) as f32,
            detail,
        )
    }
}

struct Request {
    id: Id,
    screen: Arc<Screen>,
    theme: Theme,
    family: String,
    side: u16,
}

pub(crate) struct Reply {
    id: Id,
    screen: Weak<Screen>,
    theme: Theme,
    family: String,
    side: u16,
    thumbnail: Miniature,
}

#[derive(Default)]
struct Slot {
    rendering: bool,
    updated: Option<Instant>,
    frame: Option<Reply>,
}

pub struct Previews {
    sender: async_channel::Sender<Request>,
    slots: HashMap<Id, Slot>,
    shown: HashSet<Id>,
    dirty: HashSet<Id>,
    pending_uploads: VecDeque<Id>,
}

impl Previews {
    pub fn new() -> (Self, async_channel::Receiver<Reply>) {
        let (sender, jobs) = async_channel::bounded::<Request>(128);
        let (results, receiver) = async_channel::bounded(12);
        // One worker per session, not per shell. Never let a fast writer
        // accumulate a queue of outdated frames behind another terminal.
        let _ = std::thread::Builder::new()
            .name("terminal previews".into())
            .spawn(move || {
                let mut rasterizer = None;
                while let Ok(request) = jobs.recv_blocking() {
                    let engine = rasterizer.get_or_insert_with(Rasterizer::new);
                    let Request {
                        id,
                        screen,
                        theme,
                        family,
                        side,
                    } = request;
                    let pixels = engine.render_limited(&screen, theme, &family, side as f32);
                    let image = Arc::new(RenderImage::new(vec![Frame::new(pixels)]));
                    let result = Reply {
                        id,
                        screen: Arc::downgrade(&screen),
                        theme,
                        family,
                        side,
                        thumbnail: Miniature {
                            image,
                            framing: Framing::capture(&screen),
                        },
                    };
                    if results.send_blocking(result).is_err() {
                        break;
                    }
                }
            });
        (
            Self {
                sender,
                slots: HashMap::new(),
                pending_uploads: VecDeque::new(),
                shown: HashSet::new(),
                dirty: HashSet::new(),
            },
            receiver,
        )
    }

    pub fn listen(receiver: async_channel::Receiver<Reply>, cx: &mut Context<Workspace>) {
        cx.spawn(async move |weak, cx| {
            while let Ok(result) = receiver.recv().await {
                if weak
                    .update(cx, |desk, cx| {
                        let mut visible = false;
                        for reply in std::iter::once(result)
                            .chain(std::iter::from_fn(|| receiver.try_recv().ok()).take(32))
                        {
                            let id = reply.id;
                            let previews = &mut desk.previews;
                            let shown = previews.shown.contains(&id);
                            let Some(slot) = previews.slots.get_mut(&id) else {
                                continue;
                            };
                            slot.rendering = false;
                            slot.updated = Some(Instant::now());
                            // Only schedule the first upload. Background jobs
                            // updating an existing tile never wake a hidden view.
                            if slot.frame.is_none() && !shown && desk.main.is_some() {
                                visible |= previews.pending_uploads.is_empty();
                                previews.pending_uploads.push_back(id);
                            }
                            slot.frame = Some(reply);
                            visible |= shown;
                        }
                        if visible && desk.main.is_some() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// GPUI 0.3 uploads a texture to the window atlas on its first paint.
    /// Preload at most three behind the opaque base of a normal frame. This
    /// avoids uploading the entire workspace on the first animated frame.
    pub fn prepare(&mut self, window: &mut Window, overview: bool) {
        if overview {
            self.pending_uploads.clear();
            return;
        }
        let sample = Bounds::new(point(px(0.), px(0.)), size(px(1.), px(1.)));
        for _ in 0..3 {
            let Some(id) = self.pending_uploads.pop_front() else {
                return;
            };
            if let Some(frame) = self.slots.get(&id).and_then(|s| s.frame.as_ref()) {
                let _ = window.paint_image(
                    sample,
                    sample,
                    px(0.).into(),
                    frame.thumbnail.image.clone(),
                    0,
                    false,
                );
            }
        }
        if !self.pending_uploads.is_empty() {
            window.request_animation_frame();
        }
    }

    pub fn begin(&mut self) {
        self.shown.clear();
    }

    pub fn remove(&mut self, id: Id) {
        self.slots.remove(&id);
        self.pending_uploads.retain(|i| *i != id);
        self.shown.remove(&id);
        self.dirty.remove(&id);
    }

    pub fn visible(&self, id: Id) -> bool {
        self.shown.contains(&id)
    }

    /// Prepare previews after bursts of output. Hidden busy terminals are
    /// warmed at most once every two seconds, and never while detached.
    pub fn should_warm(&self, id: Id) -> bool {
        self.slots.get(&id).is_none_or(|slot| {
            !slot.rendering
                && slot
                    .updated
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        })
    }

    fn request(
        &mut self,
        id: Id,
        screen: &Arc<Screen>,
        theme: Theme,
        family: &str,
        count: usize,
    ) -> Option<Miniature> {
        let side = preview_side(count);
        let slot = self.slots.entry(id).or_default();
        let matching = slot
            .frame
            .as_ref()
            .filter(|f| f.theme == theme && f.family == family);
        // Keep the last frame usable while more detail is being prepared.
        // A previously larger preview can wait until its next output change.
        let current =
            matching.is_some_and(|f| f.side >= side && f.screen.ptr_eq(&Arc::downgrade(screen)));
        if !current && !slot.rendering {
            slot.rendering = self
                .sender
                .try_send(Request {
                    id,
                    screen: screen.clone(),
                    theme,
                    family: family.to_owned(),
                    side,
                })
                .is_ok();
        }
        matching.map(|f| f.thumbnail.clone())
    }
}

impl Workspace {
    pub fn miniature(&mut self, id: Id, screen: &Arc<Screen>) -> Option<Miniature> {
        self.previews.shown.insert(id);
        self.previews.request(
            id,
            screen,
            self.theme,
            self.fonts.mono.family.as_ref(),
            self.terms.len(),
        )
    }

    pub fn warm_preview(&mut self, id: Id) {
        if let Some(t) = self.terms.get_mut(&id) {
            let screen = t.screen();
            self.previews.request(
                id,
                &screen,
                self.theme,
                self.fonts.mono.family.as_ref(),
                self.terms.len(),
            );
        }
    }

    pub fn invalidate_preview(&mut self, id: Id, cx: &mut Context<Self>) {
        let start = self.previews.dirty.is_empty();
        self.previews.dirty.insert(id);
        if !start {
            return;
        }
        cx.spawn(async move |weak, cx| {
            // Coalesce terminal bursts. The full-size PTY is always immediate.
            cx.background_executor()
                .timer(Duration::from_millis(38))
                .await;
            let _ = weak.update(cx, |desk, cx| {
                let dirty = std::mem::take(&mut desk.previews.dirty);
                for id in dirty {
                    if desk.previews.visible(id) {
                        desk.warm_preview(id);
                        if desk.previews.sender.is_closed() {
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }
}
