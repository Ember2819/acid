//! Draw the same live routes at two scales. A transfer is driven by a
//! workspace event. No timers or redraws are left running between messages.
mod overview;

use super::*;
use crate::paint::ink;
use gpui::{PathBuilder, point};

#[derive(Clone, Copy)]
struct Point(f32, f32);

impl Point {
    fn gp(self) -> gpui::Point<gpui::Pixels> {
        point(px(self.0), px(self.1))
    }

    fn dot(self, d: f32) -> Rect {
        Rect::new(self.0 - d * 0.5, self.1 - d * 0.5, d, d)
    }
}

#[derive(Clone, Copy)]
struct Curve([Point; 4]);

impl Curve {
    fn between(a: Point, b: Point) -> Self {
        let dx = (b.0 - a.0) * 0.56;
        Self([a, Point(a.0 + dx, a.1), Point(b.0 - dx, b.1), b])
    }

    fn side(a: Point, b: Point, space: f32) -> Self {
        Self([a, Point(a.0 + space, a.1), Point(b.0 + space, b.1), b])
    }

    fn at(self, t: f32) -> Point {
        let [a, b, c, d] = self.0;
        let u = 1. - t;
        let mix =
            |a, b, c, d| u * u * u * a + 3. * u * u * t * b + 3. * u * t * t * c + t * t * t * d;
        Point(mix(a.0, b.0, c.0, d.0), mix(a.1, b.1, c.1, d.1))
    }

    /// Exact left subdivision keeps the growing line tangent to the final path.
    fn prefix(self, t: f32) -> Self {
        let between = |a: Point, b: Point| Point(a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1));
        let [a, b, c, _] = self.0;
        let ab = between(a, b);
        Self([a, ab, between(ab, between(b, c)), self.at(t)])
    }

    fn line(self, p: &mut Paint, color: u32, width: f32) {
        let [a, b, c, d] = self.0;
        let mut path = PathBuilder::stroke(px(width));
        path.move_to(a.gp());
        path.cubic_bezier_to(d.gp(), b.gp(), c.gp());
        if let Ok(path) = path.build() {
            p.window.paint_path(path, ink(color, p.alpha));
        }
    }
}

struct Routes<'a> {
    team: &'a Team,
    reduced: bool,
    small: bool,
    now: Instant,
}

impl Routes<'_> {
    fn draw(&self, p: &mut Paint, curve: Curve, a: &Member, b: &Member) {
        let t = p.theme;
        let messages = self.team.transfers.iter().filter(|v| {
            (v.from == a.pane && v.to == b.pane) || (v.from == b.pane && v.to == a.pane)
        });
        let peer = a.number != 0;
        let mut used = messages.peekable();
        if peer && used.peek().is_none() {
            return;
        }
        let muted = t.ink(if self.small { 0.34 } else { 0.23 });
        let live = if peer {
            mix(t.accent, t.text(), 0.28)
        } else {
            t.accent
        };
        let color = if used.peek().is_some() {
            mix(muted, live, if b.phase.active() { 0.68 } else { 0.39 })
        } else {
            muted
        };
        curve.line(p, color, if self.small { 1.15 } else { 1.55 });
        if self.reduced {
            return;
        }
        for event in used {
            let age = self.now.saturating_duration_since(event.at).as_secs_f32();
            if age >= 0.84 {
                continue;
            }
            p.window.request_animation_frame();
            let time = age / 0.84;
            let forward = event.from == a.pane;
            let progress = time * time * (3. - 2. * time);
            let at = curve.at(if forward { progress } else { 1. - progress });
            let scale = if self.small { 0.62 } else { 1. };
            // The center stays sharp. A soft, short tail shows direction,
            // including two workers replying almost simultaneously.
            for i in (1..=5).rev() {
                let x = (progress - i as f32 * 0.022).max(0.);
                let trail = curve.at(if forward { x } else { 1. - x });
                let strength = (6 - i) as f32 / 6.;
                p.round(
                    trail.dot((2.6 + strength) * scale),
                    2.,
                    mix(color, live, strength),
                );
            }
            let alpha = p.alpha;
            p.alpha *= 0.18;
            p.round(at.dot(13. * scale), 7., live);
            p.alpha = alpha;
            p.round(at.dot(6. * scale), 3., live);
        }
    }
}

fn card_layout(r: Rect, workers: usize, i: usize) -> Rect {
    let gap = (r.w * 0.20).min(112.);
    let side = if r.w < 350. { 17. } else { 32. };
    let block = r.w - gap - side;
    let height = (r.h / workers.max(1) as f32 - 7.).clamp(20., 58.);
    if i == 0 {
        let width = if workers == 0 {
            (r.w - 4.).min(200.)
        } else {
            block * 0.44
        };
        let x = if workers == 0 {
            r.cx() - width / 2.
        } else {
            r.x + 2.
        };
        Rect::new(x, r.cy() - height * 0.5, width - 2., height)
    } else {
        let y = r.y + r.h * (i as f32 - 0.5) / (workers as f32);
        Rect::new(
            r.x + block * 0.44 + gap,
            y - height * 0.5,
            block * 0.56,
            height,
        )
    }
}

impl View {
    pub(super) fn draw_team_graph(&mut self, r: Rect, team: &Team, reduced: bool, p: &mut Paint) {
        let t = p.theme;
        let count = team.members.len();
        self.choice = self.choice.min(count.saturating_sub(1));
        let card = |i| card_layout(r, count - 1, i).rounded();
        let parent = card(0);
        let routes = Routes {
            team,
            reduced,
            small: false,
            now: Instant::now(),
        };
        for (i, worker) in team.members.iter().enumerate().skip(1) {
            let child = card(i);
            let branch = Curve::between(
                Point(parent.right() - 1., parent.cy()),
                Point(child.x + 1., child.cy()),
            );
            routes.draw(p, branch, &team.members[0], worker);
            for (j, peer) in team.members.iter().enumerate().skip(i + 1) {
                let target = card(j);
                let width = (r.right() - child.right()) * (0.54 + 0.21 * (j - i) as f32);
                let arc = Curve::side(
                    Point(child.right() - 1., child.cy()),
                    Point(target.right() - 1., target.cy()),
                    width,
                );
                routes.draw(p, arc, worker, peer);
            }
        }
        for (i, node) in team.members.iter().enumerate() {
            let frame = card(i);
            let hit = Target::Agent(Hit::Focus(node.pane));
            self.hit(hit, frame);
            let selected = i == self.choice;
            let hot = self.hover == Some(hit);
            let edge = match (selected, hot) {
                (true, _) => mix(t.ink(0.26), t.accent, 0.86),
                (_, true) => t.ink(0.42),
                _ => t.ink(0.19),
            };
            let bg = if hot || selected {
                t.ink(0.12)
            } else {
                t.background
            };
            p.panel(frame, radius::PANE, bg, Some(edge));
            let compact = frame.h < 43.;
            let h = if compact { frame.h } else { 21. };
            let y = if compact { frame.y } else { frame.cy() - 20. };
            let dot = Point(frame.x + 13., y + h / 2.);
            let color = status(node, t);
            p.round(dot.dot(6.), 3., color);
            let name = Rect::new(frame.x + 24., y, frame.w - 30., h);
            p.text(
                name,
                &node.title,
                if frame.w < 128. { 12. } else { 13. },
                W::SEMIBOLD,
                t.text(),
            );
            if !compact {
                let provider = if node.provider == Provider::Claude {
                    "Claude"
                } else {
                    node.provider.label()
                };
                let detail = if !node.detail.is_empty() && node.phase.active() && frame.w >= 185. {
                    node.detail.clone()
                } else if frame.w >= 150. {
                    format!("{provider}  ·  {}", node.phase.label())
                } else {
                    node.phase.label().to_owned()
                };
                p.text(
                    Rect::new(name.x, frame.cy(), name.w, 20.),
                    &detail,
                    12.,
                    W::NORMAL,
                    t.secondary(0.70),
                );
            }
        }
    }
}

pub(super) fn miniature(p: &mut Paint, r: Rect, team: &Team, reduced: bool) {
    let routes = Routes {
        team,
        reduced,
        small: true,
        now: Instant::now(),
    };
    let count = team.members.len() - 1;
    let anchor = Point(r.x + 4., r.cy());
    let leaf = |n: usize| {
        Point(
            r.right() - 12.,
            r.cy()
                + ((n - 1) as f32 - (count as f32 - 1.) * 0.5)
                    * (r.h / (count.max(1) as f32)).min(12.),
        )
    };
    for (i, node) in team.members.iter().enumerate().skip(1) {
        routes.draw(p, Curve::between(anchor, leaf(i)), &team.members[0], node);
        for (j, peer) in team.members.iter().enumerate().skip(i + 1) {
            routes.draw(p, Curve::side(leaf(i), leaf(j), 11.), node, peer);
        }
    }
    for (i, node) in team.members.iter().enumerate() {
        let at = if i == 0 { anchor } else { leaf(i) };
        p.round(
            at.dot(if i == 0 { 7. } else { 5. }),
            4.,
            status(node, p.theme),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_reach_both_card_edges_without_overshooting() {
        let c = Curve::between(Point(0., 120.), Point(98., 0.));
        assert_eq!(c.at(0.).1, 120.);
        assert_eq!(c.at(1.).0, 98.);
        for i in 0..=100 {
            let v = c.at(i as f32 / 100.);
            assert!((0.0..=98.).contains(&v.0));
            assert!((0.0..=120.).contains(&v.1));
        }
    }

    #[test]
    fn compact_graph_leaves_room_for_peer_messages() {
        for workers in 1..=MAX_WORKERS {
            let area = Rect::new(8., 42., 286., 137.);
            let head = card_layout(area, workers, 0);
            let mut last = area.y;
            for i in 1..=workers {
                let card = card_layout(area, workers, i);
                assert!(card.x > head.right() + 40.);
                assert!(card.y >= last && card.bottom() <= area.bottom());
                assert!(card.right() < area.right() - 15.);
                last = card.bottom();
            }
        }
    }
}
