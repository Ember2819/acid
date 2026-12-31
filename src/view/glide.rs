//! Scrolling the tab rail while a dragged tab is held at one of its ends.
//!
//! Everything here is in pixels along the rail. Who is being dragged is always an
//! ID: its index changes on the way, and need not be that of the selected tab.
use crate::layout::Id;
use std::time::{Duration, Instant};

/// Crossing the end on the way to somewhere else must not scroll.
const DWELL: Duration = Duration::from_millis(140);
/// A frame that comes late, as in a hidden window, must not make the rail leap.
const LONGEST_FRAME: Duration = Duration::from_millis(50);
/// Tabs per second just inside an end, and `REACH` pixels or more beyond it.
const SLOWEST: f32 = 3.;
const FASTEST: f32 = 13.;
const REACH: f32 = 48.;

#[derive(Clone, Copy, Debug)]
pub(super) struct Rail {
    pub start: f32,
    pub length: f32,
    /// The distance from one tab to the next.
    pub slot: f32,
    pub count: usize,
    /// The largest offset. Zero if every tab fits.
    pub max: f32,
}

impl Rail {
    /// How firmly a pointer pulls the rail: -1 to 1, or 0 away from the ends. Half
    /// of the last tab stays free, to drop another there without scrolling.
    fn pull(self, at: f32) -> f32 {
        if self.max <= 0. {
            return 0.;
        }
        let zone = (self.slot * 0.5).min(32.).min(self.length * 0.25);
        let back = self.start + zone - at;
        let on = at - (self.start + self.length - zone);
        let depth = back.max(on);
        if depth <= 0. {
            return 0.;
        }
        let pull = (depth / (zone + REACH)).clamp(0.01, 1.);
        if on > back { pull } else { -pull }
    }

    /// The tab whose place is under the pointer, or at the end that it is beyond.
    pub fn index(self, at: f32, offset: f32) -> usize {
        let inside = (at - self.start).clamp(0., (self.length - 0.5).max(0.));
        (((inside + offset) / self.slot) as usize).min(self.count.saturating_sub(1))
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Glide {
    pub tab: Id,
    /// It has scrolled the rail, which may now rest between two tabs until the drop.
    pub active: bool,
    /// The pointer has been away from the ends since the drag began.
    roamed: bool,
    /// The end where the pointer is, and since when.
    held: Option<(bool, Instant)>,
    last: Instant,
    /// Distance not yet scrolled, when moving by whole tabs.
    rest: f32,
}

pub(super) enum Step {
    Idle,
    /// At an end, but not for long enough.
    Wait,
    By(f32),
}

impl Glide {
    pub fn new(tab: Id, now: Instant) -> Self {
        Self {
            tab,
            active: false,
            roamed: false,
            held: None,
            last: now,
            rest: 0.,
        }
    }

    /// Advance to `now`. `at` is where the pointer is, or nothing if it has left the
    /// rail sideways. `from` is where it was pressed. With `whole`, for reduced
    /// motion, the rail moves by one tab at a time, at the same pace.
    pub fn step(
        &mut self,
        rail: Rail,
        from: f32,
        at: Option<f32>,
        whole: bool,
        now: Instant,
    ) -> Step {
        let mut pull = at.map_or(0., |at| rail.pull(at));
        self.roamed |= at.is_some() && pull == 0.;
        // A tab picked up at an end only scrolls once it is moved towards that end.
        if !self.roamed && at.is_some_and(|at| (at - from) * pull.signum() <= 5.) {
            pull = 0.;
        }
        if pull == 0. {
            self.held = None;
            return Step::Idle;
        }
        let forward = pull > 0.;
        let since = match self.held {
            Some((end, since)) if end == forward => since,
            _ => {
                self.held = Some((forward, now));
                self.rest = 0.;
                now
            }
        };
        let elapsed = now.saturating_duration_since(self.last);
        self.last = now;
        if now.saturating_duration_since(since) < DWELL {
            return Step::Wait;
        }
        self.active = true;
        let speed = SLOWEST + (FASTEST - SLOWEST) * pull * pull;
        let mut by = pull.signum() * speed * rail.slot * elapsed.min(LONGEST_FRAME).as_secs_f32();
        if whole {
            let total = self.rest + by;
            by = (total / rail.slot).trunc() * rail.slot;
            self.rest = total - by;
        }
        Step::By(by)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::Layout,
        motion::{Key, Motion},
    };

    const HORIZONTAL: Rail = Rail {
        start: 189.,
        length: 1000.,
        slot: 125.,
        count: 40,
        max: 32. * 125.,
    };
    const VERTICAL: Rail = Rail {
        start: 53.,
        length: 795.,
        slot: 37.,
        count: 40,
        max: 40. * 37. - 795.,
    };

    /// A drag as the view performs it, one frame at a time.
    struct Drag {
        rail: Rail,
        layout: Layout,
        motion: Motion,
        glide: Glide,
        from: f32,
        offset: f32,
        whole: bool,
    }

    impl Drag {
        fn new(rail: Rail, tab: usize, whole: bool) -> Self {
            let mut layout = Layout::default();
            for id in 0..rail.count as Id {
                layout.new_tab(id);
            }
            layout.index = tab;
            let mut motion = Motion::default();
            motion.begin(whole);
            motion.value(Key::Scroll, 0., 170.);
            let glide = Glide::new(tab as Id, motion.now);
            Self {
                rail,
                layout,
                motion,
                glide,
                from: rail.start + (tab as f32 + 0.5) * rail.slot,
                offset: 0.,
                whole,
            }
        }

        fn index(&self) -> usize {
            let id = self.glide.tab;
            self.layout.tabs.iter().position(|t| t.id == id).unwrap()
        }

        /// Returns whether another frame is wanted.
        fn frame(&mut self, at: Option<f32>, ms: u64) -> bool {
            self.motion.now += Duration::from_millis(ms);
            let now = self.motion.now;
            match self.glide.step(self.rail, self.from, at, self.whole, now) {
                Step::Idle => false,
                Step::Wait => true,
                Step::By(by) => {
                    let before = self.offset;
                    self.offset = self.motion.glide(Key::Scroll, by, self.rail.max);
                    let to = self.rail.index(at.unwrap(), self.offset);
                    self.layout.move_tab(self.index(), to);
                    let limit = if self.whole { 1. } else { FASTEST * 0.05 };
                    assert!((self.offset - before).abs() <= limit * self.rail.slot + 0.01);
                    if at.unwrap() > self.rail.start + self.rail.length * 0.5 {
                        self.offset < self.rail.max
                    } else {
                        self.offset > 0.
                    }
                }
            }
        }
    }

    #[test]
    fn a_held_tab_travels_to_either_end_and_then_rests() {
        for rail in [HORIZONTAL, VERTICAL] {
            for whole in [false, true] {
                let mut drag = Drag::new(rail, 2, whole);
                for (at, end) in [
                    (rail.start + rail.length + 60., rail.count - 1),
                    (rail.start - 60., 0),
                ] {
                    drag.frame(Some(rail.start + rail.length / 2.), 8);
                    let mut time = 0;
                    while drag.frame(Some(at), 8) {
                        time += 8;
                        assert!(time < 6000, "never rests");
                    }
                    assert!(time > 1000, "{time} ms is too fast to follow");
                    assert_eq!(drag.index(), end);
                    assert_eq!(drag.layout.focused(), 2);
                    assert_eq!(drag.offset, if end == 0 { 0. } else { rail.max });
                    assert!(!drag.frame(Some(at), 8));
                }
                let mut rest: Vec<_> = drag.layout.tabs.iter().map(|t| t.id).collect();
                assert_eq!(rest.remove(0), 2);
                assert!(rest.is_sorted(), "Other tabs changed places");
            }
        }
    }

    #[test]
    fn the_dragged_tab_moves_even_if_another_is_selected() {
        let mut drag = Drag::new(HORIZONTAL, 2, false);
        drag.layout.focus(30);
        while drag.frame(Some(1300.), 16) {}
        assert_eq!(drag.index(), 39);
        assert_eq!(drag.layout.focused(), 30);
    }

    #[test]
    fn passing_an_end_or_leaving_it_does_not_scroll() {
        let mut drag = Drag::new(HORIZONTAL, 2, false);
        for _ in 0..10 {
            // Twice at the end for 120 ms, with a moment elsewhere in between.
            for _ in 0..15 {
                assert!(drag.frame(Some(1300.), 8));
            }
            assert!(!drag.frame(Some(600.), 8));
            for _ in 0..15 {
                assert!(drag.frame(Some(1300.), 8));
            }
            // Sideways off the rail, on the way to a window of its own.
            assert!(!drag.frame(None, 8));
        }
        assert_eq!((drag.offset, drag.index()), (0., 2));
        assert!(!drag.glide.active);
    }

    #[test]
    fn a_tab_picked_up_at_an_end_can_be_taken_away_from_it() {
        // Pressed in the last visible tab, right at the end of the rail.
        let mut drag = Drag::new(HORIZONTAL, 7, false);
        drag.from = 1185.;
        for at in [1185., 1180., 1170., 1165.] {
            for _ in 0..50 {
                assert!(!drag.frame(Some(at), 8));
            }
        }
        // Moving it back out, or returning later, does scroll.
        assert!(drag.frame(Some(1191.), 8));
        assert!(!drag.frame(Some(1000.), 8));
        assert!(drag.frame(Some(1180.), 8));
    }

    #[test]
    fn late_frames_are_bounded_and_pace_does_not_depend_on_their_rate() {
        let travel = |ms, frames| {
            let mut drag = Drag::new(HORIZONTAL, 2, false);
            drag.frame(Some(1300.), 0);
            for _ in 0..200 / ms {
                drag.frame(Some(1300.), ms);
            }
            let before = drag.offset;
            for _ in 0..frames {
                drag.frame(Some(1300.), ms);
            }
            drag.offset - before
        };
        let (fast, slow) = (travel(4, 250), travel(20, 50));
        assert!((fast - slow).abs() < 2., "{fast} and {slow} in a second");
        assert!((fast - FASTEST * HORIZONTAL.slot).abs() < 2.);

        let mut drag = Drag::new(HORIZONTAL, 2, false);
        drag.frame(Some(1300.), 0);
        drag.frame(Some(1300.), 60_000);
        assert!(drag.offset <= 1. + FASTEST * HORIZONTAL.slot * 0.05);
    }

    #[test]
    fn pull_grows_outwards_and_leaves_room_to_drop() {
        for rail in [
            HORIZONTAL,
            VERTICAL,
            Rail {
                length: 40.,
                slot: 40.,
                ..HORIZONTAL
            },
        ] {
            let end = rail.start + rail.length;
            assert_eq!(rail.pull(rail.start + rail.length / 2.), 0.);
            assert_eq!(rail.pull(end - rail.slot * 0.5 - 0.1), 0.);
            assert_eq!(rail.pull(rail.start + rail.slot * 0.5 + 0.1), 0.);
            let mut last = 0.;
            for i in 0..200 {
                let pull = rail.pull(end - 5. + i as f32);
                assert!(pull > 0. && pull >= last && pull <= 1.);
                let back = rail.pull(rail.start + 5. - i as f32);
                assert!((back + pull).abs() < 0.001);
                last = pull;
            }
            assert_eq!(last, 1.);
            assert_eq!(Rail { max: 0., ..rail }.pull(end + 50.), 0.);
        }
    }
}
