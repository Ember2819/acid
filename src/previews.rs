//! A terminal's miniature is rasterized once per snapshot, independently of
//! its size on screen. During an overview transition GPUI scales the same
//! texture for every frame, without creating a glyph atlas for each scale.
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use gpui::{Bounds, Context, RenderImage, Task, Window, point, px, size};
use image::Frame;

mod framing;
use framing::Framing;

use crate::{
    layout::{Id, Rect},
    miniature::{Rasterizer, content_size},
    terminal::{Screen, Size},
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

/// Texture pixels per logical pixel. Follow the display while few terminals
/// share the memory: 12 at 2x take about as much as 48 at 1x.
fn density(count: usize, scale: f32) -> f32 {
    let most = match count {
        ..=12 => 2.,
        13..=24 => 1.5,
        _ => 1.,
    };
    scale.clamp(1., most)
}

#[derive(Clone)]
pub struct Miniature {
    pub image: Arc<RenderImage>,
    framing: Framing,
    columns: usize,
    density: f32,
}

impl Miniature {
    fn content_pixels(&self) -> (f32, f32) {
        let source = self.image.size(0);
        ((source.width.0 - 2) as f32, (source.height.0 - 2) as f32)
    }

    /// Map the padded texture so the visible content still lands exactly
    /// inside the snapped image rectangle, including during an animation.
    pub fn texture_bounds(&self, image: Rect) -> Rect {
        let (width, height) = self.content_pixels();
        let x = image.w / width;
        let y = image.h / height;
        Rect::new(image.x - x, image.y - y, image.w + 2. * x, image.h + 2. * y)
    }

    /// `cell` is the width of a character in the real terminal.
    pub fn bounds(&self, area: Rect, cell: f32, detail: f32) -> Rect {
        let (width, height) = self.content_pixels();
        self.framing.place(
            area,
            width / self.density,
            height / self.density,
            self.columns as f32 * cell,
            detail,
        )
    }

    /// Whether a card shows only the part around the prompt.
    pub fn cropped(&self, area: Rect, cell: f32) -> bool {
        let image = self.bounds(area, cell, 0.);
        image.w > area.w + 1. || image.h > area.h + 1.
    }
}

struct Request {
    id: Id,
    screen: Arc<Screen>,
    theme: Theme,
    family: String,
    side: u16,
    density: f32,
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
    // The theme picker can temporarily paint a different palette than the
    // terminal reports. Keep output-driven refreshes on that same palette.
    shown: HashMap<Id, Theme>,
    dirty: HashSet<Id>,
    /// Deadline for showing completed tiles while the worker renders their neighbors.
    pending_frame: Option<Task<()>>,
    pending_uploads: VecDeque<Id>,
    /// Resolution of the main window's previews, limited by the number of panes.
    density: f32,
}

impl Previews {
    pub fn new() -> std::io::Result<(Self, async_channel::Receiver<Reply>)> {
        let (sender, jobs) = async_channel::bounded::<Request>(128);
        let (results, receiver) = async_channel::bounded(12);
        // One worker per session, not per shell. Never let a fast writer
        // accumulate a queue of outdated frames behind another terminal.
        std::thread::Builder::new()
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
                        density,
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
                            columns: screen.size.columns,
                            density,
                        },
                    };
                    if results.send_blocking(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok((
            Self {
                sender,
                slots: HashMap::new(),
                pending_uploads: VecDeque::new(),
                shown: HashMap::new(),
                dirty: HashSet::new(),
                pending_frame: None,
                density: 1.,
            },
            receiver,
        ))
    }

    pub fn listen(receiver: async_channel::Receiver<Reply>, cx: &mut Context<Workspace>) {
        cx.spawn(async move |weak, cx| {
            while let Ok(result) = receiver.recv().await {
                if weak
                    .update(cx, |desk, cx| {
                        let mut immediate = false;
                        let mut changed = false;
                        for reply in std::iter::once(result)
                            .chain(std::iter::from_fn(|| receiver.try_recv().ok()).take(32))
                        {
                            let id = reply.id;
                            let previews = &mut desk.previews;
                            let shown = previews.shown.contains_key(&id);
                            let Some(slot) = previews.slots.get_mut(&id) else {
                                continue;
                            };
                            slot.rendering = false;
                            slot.updated = Some(Instant::now());
                            // Preload on the first upload and when switching displays.
                            // Routine updates to existing tiles never wake a hidden view.
                            let new_size = slot
                                .frame
                                .as_ref()
                                .is_none_or(|f| f.thumbnail.density != reply.thumbnail.density);
                            if new_size && !shown && desk.main.is_some() {
                                immediate |= previews.pending_uploads.is_empty();
                                previews.pending_uploads.push_back(id);
                            }
                            let outdated = reply.thumbnail.density != previews.density;
                            slot.frame = Some(reply);
                            immediate |= shown && new_size;
                            changed |= shown;
                            // A display change can arrive while this job is in flight.
                            if outdated && !shown && desk.main.is_some() {
                                desk.warm_preview(id);
                            }
                        }
                        if desk.main.is_some() && (immediate || changed) {
                            desk.previews.present(immediate, cx);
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

    /// The worker returns tiles individually. Redrawing the whole window for
    /// each reply can delay an interactive terminal behind several old frames.
    /// Show the group on its last reply, on the next unrelated draw, or after
    /// 16 ms, whichever comes first. First images and scale changes don't wait.
    fn present(&mut self, immediate: bool, cx: &mut Context<Workspace>) {
        let busy = |id| self.slots.get(id).is_some_and(|s| s.rendering);
        if immediate || !self.shown.keys().any(busy) {
            self.pending_frame = None;
            cx.notify();
        } else if self.pending_frame.is_none() {
            self.pending_frame = Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let _ = weak.update(cx, |_, cx| cx.notify());
            }));
        }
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
        self.pending_frame = None;
        self.shown.clear();
    }

    pub fn remove(&mut self, id: Id) {
        self.slots.remove(&id);
        self.pending_uploads.retain(|i| *i != id);
        self.shown.remove(&id);
        self.dirty.remove(&id);
    }

    pub fn visible(&self, id: Id) -> bool {
        self.shown.contains_key(&id)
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

    fn side(&self, count: usize) -> u16 {
        (preview_side(count) as f32 * self.density).round() as u16
    }

    /// Prompt framing can crop at native texture size, but never zooms
    /// beyond it unless the entire screen still fits in the card.
    pub fn fits(&self, size: Size, area: Rect, count: usize) -> bool {
        let (w, h) = content_size(size, f32::from(self.side(count)));
        w as f32 <= area.w * self.density && h as f32 <= area.h * self.density
    }

    fn request(
        &mut self,
        id: Id,
        screen: &Arc<Screen>,
        theme: Theme,
        family: &str,
        count: usize,
    ) -> Option<Miniature> {
        let density = self.density;
        let side = self.side(count);
        let slot = self.slots.entry(id).or_default();
        let matching = slot
            .frame
            .as_ref()
            .filter(|f| f.theme == theme && f.family == family);
        // Keep the last frame usable while more detail is being prepared.
        // A previously larger preview can wait until its next output change.
        let current = matching.is_some_and(|f| {
            f.side >= side
                && f.thumbnail.density == density
                && f.screen.ptr_eq(&Arc::downgrade(screen))
        });
        // Output already scheduled for the next refresh should not start a
        // second raster job just because an unrelated frame asked for a tile.
        let scheduled = matching.is_some() && self.dirty.contains(&id);
        if !current && !scheduled && !slot.rendering {
            slot.rendering = self
                .sender
                .try_send(Request {
                    id,
                    screen: screen.clone(),
                    theme,
                    family: family.to_owned(),
                    side,
                    density,
                })
                .is_ok();
        }
        matching.map(|f| f.thumbnail.clone())
    }
}

impl Workspace {
    /// Only the main window draws the overview. A pop-out may use a completely
    /// different scale, and moving it must not invalidate the main window.
    pub fn begin_previews(&mut self, scale: f32) {
        self.previews.begin();
        let density = density(self.terms.len(), scale);
        if density != self.previews.density {
            self.previews.density = density;
            // At most 24 tiles have a density above one. Keep the previous
            // images available until the worker sends replacements.
            let ids: Vec<_> = self
                .previews
                .slots
                .iter()
                .filter(|(_, slot)| !slot.rendering && slot.frame.is_some())
                .map(|(&id, _)| id)
                .collect();
            for id in ids {
                self.warm_preview(id);
            }
        }
    }

    pub fn miniature(&mut self, id: Id, screen: &Arc<Screen>, theme: Theme) -> Option<Miniature> {
        self.previews.shown.insert(id, theme);
        self.previews.request(
            id,
            screen,
            theme,
            self.fonts.mono.family.as_ref(),
            self.terms.len(),
        )
    }

    pub fn warm_preview(&mut self, id: Id) {
        if let Some(t) = self.terms.get_mut(&id) {
            let screen = t.screen();
            let theme = self.previews.shown.get(&id).copied().unwrap_or(self.theme);
            self.previews.request(
                id,
                &screen,
                theme,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_cards_only_skip_textures_when_both_edges_fit() {
        let (mut previews, _replies) = Previews::new().unwrap();
        let size = Size {
            columns: 220,
            rows: 64,
            ..Size::default()
        };
        for scale in [1., 1.25, 2.] {
            previews.density = scale;
            let fits = |w, h| previews.fits(size, Rect::new(0., 0., w, h), 2);
            assert!(fits(512., 332.));
            assert!(!fits(509., 400.));
            assert!(!fits(600., 328.));
        }
    }

    #[test]
    fn preview_resolution_follows_the_display_with_a_fixed_texture_budget() {
        assert_eq!(density(2, 1.25), 1.25);
        assert_eq!(density(12, 3.), 2.);
        assert_eq!(density(13, 2.), 1.5);
        assert_eq!(density(25, 2.), 1.);
        for count in 1..=128 {
            let side = f32::from(preview_side(count)) * density(count, 3.);
            assert!(count as f32 * side * side <= 54. * 512. * 512.);
        }
    }
}
