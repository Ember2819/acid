//! Routes in the actual terminal overview. They own no hit areas and never
//! change which pane has focus, the tab order, or a shell's PTY dimensions.
use super::*;
use std::collections::HashSet;

impl View {
    pub(in crate::view) fn visible_connections(desk: &Workspace, ids: &[Id]) -> Vec<(Id, Id)> {
        if desk.teams.is_empty() && desk.agent_parents.is_empty() {
            return vec![];
        }
        let visible: HashSet<_> = ids.iter().copied().collect();
        let teams = desk.teams.iter().flat_map(|team| {
            team.members
                .iter()
                .skip(1)
                .map(|m| (team.manager(), m.pane))
        });
        let launches = desk.agent_parents.iter().filter_map(|(&child, &parent)| {
            let running = |id| desk.terms.get(&id).is_some_and(|t| t.cli.is_some());
            (running(child) && (running(parent) || desk.member(parent).is_some()))
                .then_some((parent, child))
        });
        teams
            .chain(launches)
            .filter(|(a, b)| visible.contains(a) && visible.contains(b))
            .collect()
    }

    /// A single team gets facing columns. With three or four workers, put the
    /// manager between the two pairs. Retain tab order for keyboard traversal.
    pub(in crate::view) fn team_tiles(
        area: Rect,
        ids: &[Id],
        links: &[(Id, Id)],
    ) -> Option<Vec<Rect>> {
        let &(manager, _) = links.first()?;
        debug_assert!(ids.contains(&manager));
        if links.iter().any(|&(a, _)| a != manager)
            || links.len() > 4
            || ids.len() > links.len() + 2
        {
            return None;
        }
        let cols = if links.len() > 2 { 3 } else { 2 };
        let center = cols - 2;
        let mut columns = [vec![], vec![], vec![]];
        let mut workers = 0;
        for (i, &id) in ids.iter().enumerate() {
            let col = if links.iter().any(|&(_, child)| child == id) {
                workers += 1;
                if workers <= 2 { cols - 1 } else { 0 }
            } else {
                center
            };
            columns[col].push(i);
        }
        let rows = columns.iter().map(Vec::len).max()? as f32;
        let gap = (area.w * if cols == 2 { 0.115 } else { 0.074 }).clamp(36., 160.);
        let step = (area.h * 0.034).clamp(10., 26.);
        let w = ((area.w + gap) / cols as f32 - gap).min(area.h * 1.9);
        let h = ((area.h + step) / rows - step).min(w * 0.61 + 32.);
        if w < 144. || h < 88. || w > h * 2.9 {
            return None;
        }
        let left = area.cx() - ((w + gap) * cols as f32 - gap) * 0.5;
        let mut cells = vec![Rect::default(); ids.len()];
        for (col, panes) in columns.iter().enumerate() {
            let top = area.cy() - ((h + step) * panes.len() as f32 - step) * 0.5;
            for (row, &i) in panes.iter().enumerate() {
                cells[i] = Rect::new(
                    left + col as f32 * (w + gap),
                    top + row as f32 * (h + step),
                    w,
                    h,
                )
                .rounded();
            }
        }
        Some(cells)
    }

    pub(in crate::view) fn draw_connections(
        &mut self,
        desk: &Workspace,
        links: &[(Id, Id)],
        tiles: impl Iterator<Item = (Id, Pose)>,
        p: &mut Paint,
    ) {
        let poses: HashMap<_, _> = tiles.collect();
        let focus = match self.hover {
            Some(Target::Thumbnail(id) | Target::PaneAction(id, _)) => id,
            _ => self.selected(desk),
        };
        let alpha = p.alpha;
        let t = p.theme;
        let gutter =
            (self.size.w.min(self.size.h) / (poses.len() as f32).sqrt() * 0.048).clamp(3., 18.);
        for &(a, b) in links {
            let (Some(start), Some(end)) = (poses.get(&a), poses.get(&b)) else {
                continue;
            };
            let active = focus == a || focus == b;
            let emphasis = self
                .motion
                .follow(Key::RouteFocus(a, b), active as u8 as f32, 165.);
            let progress = self.motion.value(Key::Route(a, b), 1., 600.);
            let route = route(start.rect, end.rect, gutter);
            p.alpha = alpha
                * start.alpha.min(end.alpha)
                * (1. - start.detail.max(end.detail)).clamp(0., 1.);
            let color = mix(t.ink(0.36), t.accent, 0.24 + emphasis * 0.53);
            for (i, curve) in route.iter().enumerate() {
                let amount = progress * route.len() as f32 - i as f32;
                if amount > 0.001 {
                    curve
                        .prefix(amount.min(1.))
                        .line(p, color, 1.4 + emphasis * 0.35);
                }
            }
            let at = |fraction: f32| {
                let pos = fraction * route.len() as f32;
                let index = (pos as usize).min(route.len() - 1);
                route[index].at(pos - index as f32)
            };
            let dot = 4. + emphasis;
            p.round(at(0.).dot(dot), 3., color);
            p.round(at(progress).dot(dot), 3., color);
            // A live handoff has direction. Interactive CLI tabs show their
            // relationship without inventing message traffic or idle redraws.
            if !desk.reduced_motion
                && let Some(team) = desk.team(a)
            {
                for event in &team.transfers {
                    if (event.from, event.to) != (a, b) && (event.from, event.to) != (b, a) {
                        continue;
                    }
                    let age = self
                        .motion
                        .now
                        .saturating_duration_since(event.at)
                        .as_secs_f32()
                        / 0.84;
                    if age < 1. {
                        let f = age * age * (3. - 2. * age);
                        let pos = at(if event.from == a { f } else { 1. - f });
                        p.round(pos.dot(6.), 3., mix(t.accent, t.text(), 0.4));
                        p.window.request_animation_frame();
                    }
                }
            }
        }
        p.alpha = alpha;
    }
}

// In larger, mixed workspaces travel along the gutters. Adjacent columns
// share a single cubic, with horizontal tangents where it meets the terminal.
fn route(a: Rect, b: Rect, gutter: f32) -> Vec<Curve> {
    let y = |r: Rect| r.cy() + (r.h * 0.16).min(16.);
    let dx = b.cx() - a.cx();
    let padding = (gutter * 0.22).min(3.);
    if dx.abs() < a.w.min(b.w) * 0.5 {
        return vec![Curve::side(
            Point(a.right() + padding, y(a)),
            Point(b.right() + padding, y(b)),
            gutter * 0.78,
        )];
    }
    let sign = dx.signum();
    let port = |r: Rect, side: f32| Point(r.cx() + side * (r.w * 0.5 + padding), y(r));
    let start = port(a, sign);
    let end = port(b, -sign);
    if (end.0 - start.0).abs() <= a.w.min(b.w) * 0.82 {
        return vec![Curve::between(start, end)];
    }
    let lane = if b.cy() < a.cy() {
        a.y - gutter * 0.5
    } else {
        a.bottom() + gutter * 0.5
    };
    let bend = sign * gutter * 0.63;
    let x = Point(start.0 + bend, lane);
    let z = Point(end.0 - bend, lane);
    vec![
        Curve::between(start, x),
        Curve::between(x, z),
        Curve::between(z, end),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn team_columns_stay_in_bounds_and_preserve_the_id_order() {
        for workers in 1..=4 {
            let links = (1..=workers).map(|id| (0, id)).collect::<Vec<_>>();
            let area = Rect::new(40., 60., 1000., 600.);
            let mut ids = (0..=workers).rev().collect::<Vec<_>>();
            for extra in [false, true] {
                if extra {
                    ids.push(99);
                }
                let cells = View::team_tiles(area, &ids, &links).unwrap();
                for (i, &cell) in cells.iter().enumerate() {
                    assert_eq!(cell.intersect(area), cell);
                    for &other in &cells[..i] {
                        let overlap = other.intersect(cell);
                        assert!(overlap.w == 0. || overlap.h == 0.);
                    }
                }
                for child in &cells[..workers as usize] {
                    assert!((cells[workers as usize].cx() - child.cx()).abs() > child.w);
                }
            }
        }
        assert!(View::team_tiles(Rect::default(), &[1, 2], &[(1, 2)]).is_none());
    }

    #[test]
    fn long_routes_bypass_other_terminals_in_either_direction() {
        let cells = crate::layout::grid(Rect::new(0., 0., 1200., 700.), 12);
        for &a in &cells {
            for &b in &cells {
                if a == b {
                    continue;
                }
                for arc in route(a, b, 10.) {
                    for i in 0..=40 {
                        let t = i as f32 / 40.;
                        let Point(x, y) = arc.at(t);
                        let end = arc.prefix(t).at(1.);
                        assert!((x - end.0).abs() + (y - end.1).abs() < 0.001);
                        assert!(cells.iter().all(|r| !r.contains(x, y)));
                    }
                }
            }
        }
    }
}
