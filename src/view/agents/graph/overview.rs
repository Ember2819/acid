//! Terminals that work together share a frame in the overview. Its manager
//! comes first, so nothing has to be drawn between the tiles.
use super::*;
use std::time::Duration;

/// Between the edge of a frame and its tiles, and the line of text above them.
const PAD: f32 = 12.;
const HEAD: f32 = 30.;
/// How long a tile shows that it got a message.
const ARRIVAL: f32 = 1.4;

/// What the overview places as one block.
struct Block {
    /// The agent that leads the others, or nothing for the remaining terminals.
    lead: Option<Id>,
    /// Places in the list of all tiles.
    tiles: Vec<usize>,
}

impl Block {
    fn size(&self, cols: usize, tile: (f32, f32), gap: f32) -> (f32, f32) {
        let count = self.tiles.len();
        let cols = cols.min(count);
        let across = |n: usize, side: f32| n as f32 * (side + gap) - gap;
        let (w, h) = (across(cols, tile.0), across(count.div_ceil(cols), tile.1));
        match self.lead {
            Some(_) => (w + 2. * PAD, h + HEAD + PAD),
            None => (w, h),
        }
    }
}

/// Blocks in the order of their first tab. Empty if nothing belongs together.
fn blocks(ids: &[Id], lead: impl Fn(Id) -> Option<Id>) -> Vec<Block> {
    let mut blocks: Vec<Block> = vec![];
    let mut place = |lead: Option<Id>, tile| match blocks.iter_mut().find(|b| b.lead == lead) {
        Some(block) => block.tiles.push(tile),
        None => blocks.push(Block {
            lead,
            tiles: vec![tile],
        }),
    };
    let leads: Vec<_> = ids.iter().map(|&id| lead(id)).collect();
    for (i, &lead) in leads.iter().enumerate() {
        // A search can leave one member. A frame around it says nothing.
        let together = leads.iter().filter(|l| **l == lead).count() > 1;
        place(lead.filter(|_| together), i);
    }
    if blocks.iter().all(|b| b.lead.is_none()) {
        return vec![];
    }
    for block in &mut blocks {
        // Workers keep the order of their tabs behind the manager.
        block.tiles.sort_by_key(|&i| Some(ids[i]) != block.lead);
    }
    blocks
}

/// The tiles in the order they were asked for, and a frame for everyone who
/// leads others.
pub(in crate::view) struct Placed {
    pub tiles: Vec<Rect>,
    pub frames: Vec<(Id, Rect)>,
}

struct Fit {
    width: f32,
    cols: usize,
    places: Vec<(f32, f32)>,
    /// What all blocks take together.
    size: (f32, f32),
}

/// Tiles of one size, as large as they can be with every block in one piece.
fn arrange(area: Rect, count: usize, blocks: &[Block]) -> Option<Placed> {
    let gap = (area.w.min(area.h) / (count as f32).sqrt() * 0.06).clamp(10., 22.);
    let space = gap + 6.;
    let height = |w: f32| w * 0.61 + (w * 0.12).min(32.);
    let most = blocks.iter().map(|b| b.tiles.len()).max()?;
    let mut best: Option<Fit> = None;
    for cols in 1..=most {
        let mut w = area.w.min(area.h * 1.64);
        let floor = best.as_ref().map_or(90., |b| b.width + 1.);
        while w >= floor {
            // Fill a row with blocks, then start the next one.
            let (mut x, mut y, mut row) = (0_f32, 0_f32, 0_f32);
            let mut wide = 0_f32;
            let mut places = vec![];
            for block in blocks {
                let (bw, bh) = block.size(cols, (w, height(w)), gap);
                if x > 0. && x + bw > area.w {
                    (x, y, row) = (0., y + row + space, 0.);
                }
                places.push((x, y));
                wide = wide.max(x + bw);
                x += bw + space;
                row = row.max(bh);
            }
            if wide <= area.w && y + row <= area.h {
                best = Some(Fit {
                    width: w,
                    cols,
                    places,
                    size: (wide, y + row),
                });
                break;
            }
            w -= (w * 0.02).max(1.);
        }
    }
    let fit = best?;
    let tile = (fit.width, height(fit.width));
    let left = area.cx() - fit.size.0 * 0.5;
    let top = area.cy() - fit.size.1 * 0.5;
    let mut tiles = vec![Rect::default(); count];
    let mut frames = vec![];
    for (block, (x, y)) in blocks.iter().zip(fit.places) {
        let mut inner = (left + x, top + y);
        if let Some(lead) = block.lead {
            let (w, h) = block.size(fit.cols, tile, gap);
            frames.push((lead, Rect::new(inner.0, inner.1, w, h).rounded()));
            inner = (inner.0 + PAD, inner.1 + HEAD);
        }
        let cols = fit.cols.min(block.tiles.len());
        for (n, &i) in block.tiles.iter().enumerate() {
            let x = inner.0 + (n % cols) as f32 * (tile.0 + gap);
            let y = inner.1 + (n / cols) as f32 * (tile.1 + gap);
            tiles[i] = Rect::new(x, y, tile.0, tile.1).rounded();
        }
    }
    Some(Placed { tiles, frames })
}

impl View {
    /// Nothing without a team, or without the space for its frame.
    pub(in crate::view) fn team_tiles(area: Rect, ids: &[Id], desk: &Workspace) -> Option<Placed> {
        if desk.teams.is_empty() && desk.agent_parents.is_empty() {
            return None;
        }
        arrange(area, ids.len(), &blocks(ids, |id| desk.lead(id)))
    }

    pub(in crate::view) fn draw_frame(
        &mut self,
        lead: Id,
        frame: Rect,
        desk: &Workspace,
        p: &mut Paint,
    ) {
        let t = p.theme;
        let r = self.motion.rect(Key::Frame(lead), frame, frame, 295.);
        let r = r.rounded();
        p.panel(
            r,
            radius::SURFACE,
            mix(t.base(), t.foreground, 0.035),
            Some(t.ink(parts::EDGE)),
        );
        let head = Rect::new(r.x + PAD + 2., r.y + 1., r.w - 2. * PAD - 4., HEAD - 2.);
        let Some(team) = desk.team(lead) else {
            p.note(head, "Linked agents", t.dim(false));
            return;
        };
        let hit = Target::Agent(Hit::Map(lead));
        let hot = self.hover == Some(hit);
        let manager = &team.members[0];
        let (_, _, about) = standing(desk, manager);
        // Before the first task, that only repeats which CLI it is.
        let about = if desk.tasks_from(lead).is_empty() {
            ""
        } else {
            &about
        };
        let left = p.note_end(head, about, t.dim(false));
        let name = format!("Team of {}", team.members.len());
        let color = if hot { t.text() } else { t.dim(true) };
        let w = p.note(Rect { w: left, ..head }, &name, color);
        self.hit(hit, Rect::new(r.x, r.y, w + PAD + 14., HEAD));
    }

    /// Real messages only. Nothing repaints between them.
    pub(in crate::view) fn draw_arrival(
        &self,
        id: Id,
        r: Rect,
        corner: f32,
        desk: &Workspace,
        p: &mut Paint,
    ) {
        if desk.reduced_motion {
            return;
        }
        let now = self.motion.now;
        let age = desk
            .arrivals(id)
            .map(|at| now.saturating_duration_since(at))
            .min();
        let Some(age) = age.filter(|age| *age < Duration::from_secs_f32(ARRIVAL)) else {
            return;
        };
        let left = 1. - age.as_secs_f32() / ARRIVAL;
        let alpha = p.alpha;
        p.alpha *= left * left * 0.45;
        p.round(r, corner, p.theme.accent);
        p.alpha = alpha;
        p.window.request_animation_frame();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: Rect, b: Rect) -> bool {
        let shared = a.intersect(b);
        shared.w > 0.5 && shared.h > 0.5
    }

    #[test]
    fn a_frame_holds_its_team_and_nobody_else() {
        // Who leads whom, in the order of the tabs. 0 is on its own.
        for (window, leads) in [
            ((1340., 800.), &[0, 2, 2, 2, 2][..]),
            ((1340., 800.), &[1, 1, 0]),
            ((1340., 800.), &[0, 2, 2, 2, 0, 6, 6, 0, 0]),
            ((700., 900.), &[1, 1, 1, 1, 1]),
            ((900., 420.), &[1, 1, 3, 3, 3]),
            ((2500., 1300.), &[1, 1, 1, 1, 1, 6, 6, 6, 0, 0, 0, 0]),
        ] {
            let area = Rect::new(30., 60., window.0, window.1);
            let ids: Vec<Id> = (1..=leads.len() as Id).collect();
            let lead = |id: Id| Some(leads[id as usize - 1]).filter(|&lead| lead > 0);
            let blocks = blocks(&ids, lead);
            let Placed { tiles, frames } = arrange(area, ids.len(), &blocks).unwrap();
            assert_eq!(tiles.len(), ids.len());
            for (i, &tile) in tiles.iter().enumerate() {
                let inside = area.inset(-1.);
                assert_eq!(tile.intersect(inside), tile, "{leads:?} {tile:?}");
                assert!(tile.w >= 90. && !tiles[..i].iter().any(|&t| overlap(t, tile)));
                for &(owner, frame) in &frames {
                    let member = lead(ids[i]) == Some(owner);
                    assert_eq!(overlap(frame, tile), member, "{leads:?} {i}");
                    assert!(!member || frame.inset(PAD - 2.).intersect(tile) == tile);
                }
            }
            for (i, a) in frames.iter().enumerate() {
                assert!(!frames[..i].iter().any(|b| overlap(a.1, b.1)));
                // The manager is where reading starts.
                let first = tiles[ids.iter().position(|&id| id == a.0).unwrap()];
                assert!(first.x - a.1.x < PAD + 2. && first.y - a.1.y < HEAD + 2.);
            }
        }
    }

    #[test]
    fn terminals_without_a_team_keep_the_plain_grid() {
        assert!(blocks(&[1, 2, 3], |_| None).is_empty());
        // Only one member matches a search.
        assert!(blocks(&[1, 2, 3], |id| (id == 2).then_some(9)).is_empty());
        assert!(arrange(Rect::new(0., 0., 900., 700.), 3, &[]).is_none());
        // No space for frames at all.
        let team = blocks(&[1, 2, 3, 4, 5], |_| Some(1));
        assert!(arrange(Rect::new(0., 0., 120., 90.), 5, &team).is_none());
    }

    #[test]
    fn a_manager_comes_first_even_if_its_tab_does_not() {
        let team = blocks(&[4, 7, 5, 9], |id| (id != 9).then_some(5));
        assert_eq!(team.len(), 2);
        assert_eq!(team[0].tiles, [2, 0, 1]);
        assert_eq!((team[1].lead, &team[1].tiles[..]), (None, &[3][..]));
    }
}
