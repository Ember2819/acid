//! A team as a list: the manager on top and its workers further in. The
//! builder for a new team and the map of a running one share it.
mod overview;

use super::map::standing;
use super::*;

/// The width of a sign in a row.
pub(super) const SIGN: f32 = 16.;
const LEAD: f32 = INSET - GUTTER;
/// How much further in the workers are.
const BRANCH: f32 = 25.;

pub(super) struct Tree {
    /// The manager, its workers and whatever hangs below them.
    pub rows: Vec<Rect>,
}

impl Tree {
    pub fn new(r: Rect, count: usize) -> Self {
        let row = (r.h / count.max(1) as f32).clamp(1., ROW);
        let rows = (0..count).map(|i| Rect::new(r.x, r.y + i as f32 * row, r.w, row));
        Self {
            rows: rows.collect(),
        }
    }

    /// Where the sign of a row is.
    pub fn sign(&self, i: usize) -> Rect {
        let r = self.rows[i];
        let x = r.x + LEAD + if i > 0 { BRANCH } else { 0. };
        Rect::new(x, r.y, SIGN, r.h)
    }
}

/// Themes choose the colors. The sign alone already tells agents apart.
pub(in crate::view) fn tint(provider: Provider, t: Theme) -> u32 {
    let color = match provider {
        Provider::Codex => t.ansi[6],
        Provider::Claude => {
            if crate::theme::dark(t.background) {
                0xee8966
            } else {
                0xb14e30
            }
        }
        Provider::OpenCode => t.ink(0.92),
        Provider::Copilot => t.foreground,
        Provider::Pi => t.ansi[2],
        Provider::Antigravity => t.ansi[4],
        Provider::Grok => t.text(),
        Provider::Droid => t.ansi[3],
    };
    mix(color, t.text(), 0.12)
}

pub(in crate::view) fn sign(provider: Provider) -> Icon {
    match provider {
        Provider::Codex => Icon::Codex,
        Provider::Claude => Icon::Claude,
        Provider::OpenCode => Icon::OpenCode,
        Provider::Copilot => Icon::Copilot,
        Provider::Pi => Icon::Pi,
        Provider::Antigravity => Icon::Antigravity,
        Provider::Grok => Icon::Grok,
        Provider::Droid => Icon::Droid,
    }
}

pub(super) fn draw_sign(p: &mut Paint, r: Rect, provider: Provider) {
    p.icon(sign(provider), r, SIGN, tint(provider, p.theme));
}

impl View {
    /// What everyone does. A row lights up when a message arrives there.
    pub(super) fn draw_team(&mut self, tree: &Tree, team: &Team, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let states: Vec<_> = team.members.iter().map(|m| standing(desk, m)).collect();
        for (i, node) in team.members.iter().enumerate() {
            let hit = Target::Agent(Hit::Focus(node.pane));
            self.hit(hit, tree.rows[i]);
            if self.hover == Some(hit) && i != self.choice {
                p.hovered(tree.rows[i]);
            }
            self.draw_arrival(node.pane, tree.rows[i], radius::ITEM, desk, p);
        }
        let names = team.members.iter().map(|m| {
            let weight = W::MEDIUM;
            p.measure(&m.title, TEXT, weight).ceil() + 1.
        });
        let names = names.fold(0., f32::max).min(tree.rows[0].w * 0.3);
        for (i, node) in team.members.iter().enumerate() {
            let here = i == self.choice;
            let sign = tree.sign(i);
            draw_sign(p, sign, node.provider);
            let (doing, status, about) = &states[i];
            let row = tree.rows[i];
            let x = sign.right() + 9.;
            let title = Rect::new(x, row.y, names, row.h);
            if here {
                p.title(title, &node.title, t.text());
            } else {
                p.body(title, &node.title, t.text());
            }
            // One column for all tasks, whichever row they are in.
            let x = tree.rows[0].x + LEAD + BRANCH + SIGN + 9. + names + 18.;
            let rest = Rect::new(x, row.y, row.right() - LEAD - x, row.h);
            let left = p.note_end(rest, status, status_color(*doing, t, here));
            if left > 70. {
                p.body(Rect { w: left, ..rest }, about, t.dim(here));
            }
        }
    }
}
