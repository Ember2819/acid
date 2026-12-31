//! A snapshot of the window geometry. New programs can query their PTY size
//! before the first paint, even when a layout opens on a worker thread.
use crate::{
    layout::{HEADER, Id, Rect, Tree},
    paint::Metrics,
    terminal::Size,
};

#[derive(Clone, Copy)]
pub struct Viewport {
    pub body: Rect,
    pub padding: f32,
    pub metrics: Metrics,
    pub scale: f32,
}

pub fn content(r: Rect, inset: f32, header: f32, footer: f32) -> Rect {
    let vertical = if header == 0. { 18. } else { 10. };
    Rect::new(0., 0., r.w - 2. * inset, r.h - header - footer - vertical)
}

pub fn split_padding(padding: f32) -> f32 {
    (padding * 0.75).clamp(4., 24.)
}

impl Viewport {
    pub fn tab(self) -> Size {
        self.metrics
            .fit(content(self.body, self.padding, 0., 0.), self.scale)
    }

    pub fn panes(self, tree: &Tree) -> impl Iterator<Item = (Id, Size)> + use<> {
        let mut leaves = Vec::new();
        tree.layout(self.body, &mut leaves, &mut vec![]);
        let split = leaves.len() > 1;
        leaves.into_iter().map(move |(id, rect)| {
            let size = if split {
                let inner = content(rect, split_padding(self.padding), HEADER, 0.);
                self.metrics.fit(inner, self.scale)
            } else {
                self.tab()
            };
            (id, size)
        })
    }
}
