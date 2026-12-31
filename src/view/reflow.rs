//! Limit scrollback reflow while dragging. The frame and pointer always move
//! together. A width that was expensive to apply can follow a few frames later.
//! On release this state is dropped and every pane gets its exact final size.
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use crate::layout::Id;

const BUDGET: Duration = Duration::from_millis(4);
const CHEAP: Duration = Duration::from_micros(400);
const MAX_PAUSE: Duration = Duration::from_millis(64);

#[derive(Default)]
pub(super) struct Reflows {
    spent: Duration,
    samples: HashMap<Id, (Instant, Duration)>,
    // A pane late in paint order must not always lose to its neighbors.
    first: Option<Id>,
    waiting: Option<(Id, Option<Instant>)>,
}

impl Reflows {
    pub(super) fn begin_frame(&mut self) {
        self.spent = Duration::ZERO;
        self.first = self.waiting.take().map(|(id, _)| id);
    }

    pub(super) fn ready(&mut self, id: Id, now: Instant) -> bool {
        let sample = self.samples.get(&id).copied();
        if let Some((end, cost)) = sample {
            if cost <= CHEAP {
                return true;
            }
            if now.duration_since(end) < (cost * 7).min(MAX_PAUSE) {
                return false;
            }
        }
        if self.first == Some(id) {
            self.first = None;
            return true;
        }
        let estimate = sample.map_or(Duration::ZERO, |(_, cost)| cost);
        if self.first.is_none() && (self.spent.is_zero() || self.spent + estimate < BUDGET) {
            return true;
        }
        let last = sample.map(|(at, _)| at);
        if self.waiting.is_none_or(|(_, other)| last < other) {
            self.waiting = Some((id, last));
        }
        false
    }

    pub(super) fn record(&mut self, id: Id, start: Instant, end: Instant) {
        let cost = end.duration_since(start);
        if cost > CHEAP {
            self.spent += cost;
        }
        self.samples.insert(id, (end, cost));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fast_panes_follow_even_when_a_slow_pane_has_used_the_budget() {
        let mut r = Reflows::default();
        let now = Instant::now();
        r.record(1, now, now + CHEAP);
        let end = now + Duration::from_millis(8);
        r.record(2, now, end);
        assert!(r.ready(1, end));
        assert!(!r.ready(2, end));
        assert!(!r.ready(3, end));
        r.begin_frame();
        assert!(r.ready(3, end));
        assert!(!r.ready(2, end + Duration::from_millis(20)));
        assert!(r.ready(2, end + MAX_PAUSE));
    }

    #[test]
    fn oldest_waiting_pane_gets_the_next_frame() {
        let mut r = Reflows::default();
        let mut now = Instant::now();
        let mut seen = vec![];
        for _ in 0..10 {
            r.begin_frame();
            for id in 1..=5 {
                if r.ready(id, now) {
                    seen.push(id);
                    r.record(id, now, now + BUDGET);
                }
            }
            now += Duration::from_millis(20);
        }
        assert_eq!(seen, [1, 2, 3, 4, 5, 1, 2, 3, 4, 5]);
    }
}
