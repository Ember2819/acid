//! Time-based, interruptible animation. Targets can change on any frame,
//! including while a pane is returning to the overview.
use std::{collections::HashMap, time::Instant};

use crate::layout::{Id, Rect};

#[derive(Hash, Eq, PartialEq, Clone, Copy, Debug)]
pub enum Key {
    Pane(Id),
    Chrome(Id),
    PaneTools(Id),
    Tab(Id, bool),
    Fan(Id),
    SideHighlight,
    SideScroll,
    SideSearch,
    Highlight,
    Strip,
    Sidebar,
    Grid,
    GridFilter,
    /// Around a team in the overview, by its manager.
    Frame(Id),
    Shade,
    Card(Id),
    Hover(Id),
    Menu,
    Options,
    OptionsChoice,
    Segment(usize),
    Choice,
    Diagram,
    Tooltip,
    Scroll,
    Alerts,
    Drop,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub rect: Rect,
    pub alpha: f32,
    pub detail: f32,
}

impl Pose {
    pub fn new(rect: Rect, alpha: f32, detail: f32) -> Self {
        Self {
            rect,
            alpha,
            detail,
        }
    }

    fn values(self) -> Values {
        let r = self.rect;
        [r.x, r.y, r.w, r.h, self.alpha, self.detail]
    }

    fn from_values([x, y, w, h, alpha, detail]: Values) -> Self {
        Self::new(Rect::new(x, y, w, h), alpha, detail)
    }
}

type Values = [f32; 6];

/// How far the spring has decayed, in time constants, when it is cut off.
const SPAN: f32 = 7.2;

struct Track {
    start: Pose,
    end: Pose,
    /// Per time constant, when it started. A new target bends the motion
    /// under way instead of halting it.
    speed: Values,
    since: Instant,
    seconds: f32,
    touched: bool,
}

impl Track {
    fn at(&self, now: Instant) -> (Pose, bool) {
        let (pose, _, running) = self.state(now);
        (pose, running)
    }

    fn state(&self, now: Instant) -> (Pose, Values, bool) {
        let t = now.saturating_duration_since(self.since).as_secs_f32() / self.seconds.max(0.001);
        if self.start == self.end || t >= 1. || self.seconds <= 0. {
            return (self.end, Values::default(), false);
        }
        // A critically damped step with the endpoint normalized to exactly one,
        // plus the initial speed, which also fades to exactly nothing.
        let x = SPAN * t;
        let (decay, tail) = ((-x).exp(), (-SPAN).exp());
        let whole = 1. - (1. + SPAN) * tail;
        let step = (1. - (1. + x) * decay) / whole;
        let coast = x * (decay - tail);
        let (from, to) = (self.start.values(), self.end.values());
        let value = |i: usize| from[i] + (to[i] - from[i]) * step + self.speed[i] * coast;
        let speed = |i: usize| {
            (to[i] - from[i]) * x * decay / whole + self.speed[i] * ((1. - x) * decay - tail)
        };
        (
            Pose::from_values(std::array::from_fn(value)),
            std::array::from_fn(speed),
            true,
        )
    }
}

pub struct Motion {
    tracks: HashMap<Key, Track>,
    pub now: Instant,
    pub running: bool,
    pub duration_scale: f32,
    pub immediate: bool,
    pub initialized: bool,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            tracks: HashMap::new(),
            now: Instant::now(),
            running: false,
            duration_scale: 1.,
            immediate: false,
            initialized: false,
        }
    }
}

impl Motion {
    pub fn begin(&mut self, immediate: bool) {
        self.now = Instant::now();
        self.running = false;
        self.immediate = immediate || !self.initialized;
        self.tracks.retain(|_, t| {
            let keep = t.touched;
            t.touched = false;
            keep
        });
        self.initialized = true;
    }

    pub fn animate(&mut self, key: Key, start: Pose, end: Pose, ms: f32) -> Pose {
        let ms = ms * self.duration_scale;
        let t = self.tracks.entry(key).or_insert(Track {
            start,
            end,
            speed: Values::default(),
            since: self.now,
            seconds: ms / 1000.,
            touched: false,
        });
        t.touched = true;
        if self.immediate || ms <= 0. {
            t.start = end;
            t.end = end;
            t.seconds = 0.;
            return end;
        }
        if t.end != end {
            let (here, speed, _) = t.state(self.now);
            let seconds = ms / 1000.;
            t.start = here;
            // Keep velocity when the duration stays the same or gets shorter.
            // When it grows (e.g. a retiring tile is restored), increasing the
            // distance it coasts can push opacity outside its valid range.
            let ratio = (seconds / t.seconds.max(0.001)).min(1.);
            t.speed = speed.map(|v| v * ratio);
            t.since = self.now;
            t.end = end;
            t.seconds = seconds;
        }
        let (value, running) = t.at(self.now);
        self.running |= running;
        value
    }

    /// Fade a removed search result from its current position. Interrupted
    /// filters reverse the same track without restarting the tile from above.
    pub fn retire(&mut self, key: Key, ms: f32) -> Option<Pose> {
        let track = self.tracks.get(&key)?;
        let here = track.at(self.now).0;
        if here.alpha <= 0.002 {
            return None;
        }
        let end = if track.end.alpha == 0. {
            track.end
        } else {
            Pose::new(here.rect.scaled(0.94), 0., 0.)
        };
        let pose = self.animate(key, here, end, ms);
        (pose.alpha > 0.002).then_some(pose)
    }

    pub fn rect(&mut self, key: Key, start: Rect, end: Rect, ms: f32) -> Rect {
        self.animate(key, Pose::new(start, 1., 1.), Pose::new(end, 1., 1.), ms)
            .rect
    }

    pub fn value(&mut self, key: Key, target: f32, ms: f32) -> f32 {
        self.animate(
            key,
            Pose::new(Rect::default(), 0., 0.),
            Pose::new(Rect::default(), target, 0.),
            ms,
        )
        .alpha
    }

    /// Like `value`, but something that just appeared is already in place.
    pub fn follow(&mut self, key: Key, target: f32, ms: f32) -> f32 {
        let pose = Pose::new(Rect::default(), target, 0.);
        self.animate(key, pose, pose, ms).alpha
    }

    /// Keep an animation alive, on its way to where it was last sent.
    pub fn resume(&mut self, key: Key) -> Option<Pose> {
        let track = self.tracks.get_mut(&key)?;
        track.touched = true;
        if self.immediate {
            track.start = track.end;
        }
        let (pose, running) = track.at(self.now);
        self.running |= running;
        Some(pose)
    }

    pub fn has(&self, key: Key) -> bool {
        self.tracks.contains_key(&key)
    }

    /// Move a value from where it is now to between 0 and `max`, and keep it there.
    /// A target that changed on every frame would restart its animation each time.
    pub fn glide(&mut self, key: Key, by: f32, max: f32) -> f32 {
        let now = self.now;
        let here = self.tracks.get(&key).map_or(0., |t| t.at(now).0.alpha);
        let to = (here + by).clamp(0., max);
        let pose = Pose::new(Rect::default(), to, 0.);
        self.tracks.insert(
            key,
            Track {
                start: pose,
                end: pose,
                speed: Values::default(),
                since: now,
                seconds: 0.,
                touched: true,
            },
        );
        to
    }

    pub fn remove(&mut self, key: Key) {
        self.tracks.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn reversal_is_continuous_and_settles() {
        let mut m = Motion::default();
        m.begin(false);
        assert_eq!(m.value(Key::Shade, 0., 250.), 0.);
        m.begin(false);
        assert_eq!(m.value(Key::Shade, 1., 250.), 0.);
        m.now += Duration::from_millis(65);
        let x = m.value(Key::Shade, 1., 250.);
        assert!(x > 0.4 && x < 0.8);
        assert_eq!(m.value(Key::Shade, 0., 250.), x);
        m.now += Duration::from_millis(260);
        assert_eq!(m.value(Key::Shade, 0., 250.), 0.);
    }

    #[test]
    fn a_new_target_keeps_the_speed_and_the_end_is_exact() {
        let mut m = Motion::default();
        m.begin(false);
        m.value(Key::Shade, 0., 250.);
        m.begin(false);
        m.value(Key::Shade, 1., 250.);
        let step = Duration::from_millis(1);
        m.now += Duration::from_millis(40);
        let a = m.value(Key::Shade, 1., 250.);
        m.now += step;
        let b = m.value(Key::Shade, 1., 250.);
        assert_eq!(m.value(Key::Shade, 0., 250.), b);
        m.now += step;
        let c = m.value(Key::Shade, 0., 250.);
        assert!((c - b) > (b - a) * 0.8, "{} then {}", b - a, c - b);
        for _ in 0..247 {
            m.now += step;
            assert!((0. ..=1.).contains(&m.value(Key::Shade, 0., 250.)));
        }
        m.now += step * 3;
        assert_eq!(m.value(Key::Shade, 0., 250.), 0.);
    }

    #[test]
    fn a_reappearing_tab_strip_starts_at_the_selected_page() {
        let mut m = Motion::default();
        m.begin(false);
        m.follow(Key::Scroll, 100., 170.);
        m.begin(false);
        m.begin(false);
        assert_eq!(m.follow(Key::Scroll, 1700., 170.), 1700.);
        assert!(!m.running);
        assert_eq!(m.follow(Key::Scroll, 1300., 170.), 1700.);
        assert!(m.running);
    }

    #[test]
    fn rapid_reversals_keep_opacity_in_range_and_stop_on_reduced_motion() {
        let mut m = Motion::default();
        m.begin(false);
        m.value(Key::Shade, 0., 250.);
        m.begin(false);
        let mut random = 1978u64;
        let mut target = 1.;
        for _ in 0..1000 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            m.now += Duration::from_millis(4 + (random >> 33) % 78);
            if (random >> 8) & 1 != 0 {
                target = 1. - target;
            }
            let duration = if random & 32 != 0 { 295. } else { 140. };
            let value = m.value(Key::Shade, target, duration);
            assert!((0. ..=1.).contains(&value), "opacity {value}");
        }
        m.begin(true);
        assert_eq!(m.value(Key::Shade, 1., 250.), 1.);
        assert!(!m.running);
    }

    #[test]
    fn gliding_continues_from_an_animation_and_into_the_next() {
        let mut m = Motion::default();
        m.begin(false);
        m.value(Key::Scroll, 0., 170.);
        m.begin(false);
        m.value(Key::Scroll, 400., 170.);
        m.now += Duration::from_millis(40);
        let x = m.value(Key::Scroll, 400., 170.);
        assert!(x > 0. && x < 400.);
        assert_eq!(m.glide(Key::Scroll, 7., 1000.), x + 7.);
        assert_eq!(m.value(Key::Scroll, x + 7., 170.), x + 7.);
        assert_eq!(m.glide(Key::Scroll, 5000., 1000.), 1000.);
        assert_eq!(m.glide(Key::Scroll, -5000., 1000.), 0.);
        // Settling on a tab afterwards is animated from there.
        assert_eq!(m.value(Key::Scroll, 90., 170.), 0.);
        m.now += Duration::from_millis(40);
        let x = m.value(Key::Scroll, 90., 170.);
        assert!(x > 0. && x < 90.);
    }
}
