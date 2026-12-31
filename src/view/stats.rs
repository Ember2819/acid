//! The tokens that all agents on the computer of the session used. A chart
//! over time, and lists that say who used them. Selecting a line of a list
//! shows its part of the chart, so color never has to tell agents apart.
use super::{
    parts::{EDGE, FIELD, GUTTER, INSET, NOTE, ROW, TEXT},
    *,
};
use crate::{
    motion::Pose,
    theme::mix,
    usage::{self, Column, Group, Limit, Local, Moment, Period, Progress, Report, Share, short},
};
use gpui::FontWeight as W;
use std::sync::{Arc, atomic::Ordering};

/// New responses show up without a key press.
const REFRESH: Duration = Duration::from_secs(4);
const CHART: f32 = 116.;
const FIGURE: f32 = 22.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Period(Period),
    Group(Group),
    Share(u32),
    Column(usize),
}

/// What is on the screen, until the choice or the report changes.
struct Page {
    columns: Vec<Column>,
    shares: Vec<Share>,
    total: usage::Sum,
    now: i64,
}

#[derive(Default)]
pub(super) struct Stats {
    period: Period,
    group: Group,
    /// The selected line of the list.
    part: Option<u32>,
    first: usize,
    report: Option<Report>,
    error: Option<String>,
    page: Option<Page>,
    progress: Arc<Progress>,
    task: Option<Task<()>>,
}

impl Stats {
    fn page(&mut self) -> Option<&Page> {
        let report = self.report.as_ref()?;
        if self.page.is_none() {
            let now = usage::now();
            let shares = report.shares(report.start(self.period, now, &Local), self.group);
            let part = self
                .part
                .filter(|part| shares.iter().any(|s| s.key == *part));
            self.part = part;
            let mut total = usage::Sum::default();
            for share in &shares {
                total += share.sum;
            }
            let part = part.map(|part| (self.group, part));
            self.page = Some(Page {
                columns: report.columns(self.period, now, &Local, part),
                shares,
                total,
                now,
            });
        }
        self.page.as_ref()
    }

    fn select(&mut self, part: Option<u32>) {
        self.part = part;
        self.page = None;
    }

    fn step(&mut self, down: bool) {
        let Some(page) = self.page() else { return };
        let keys: Vec<_> = page.shares.iter().map(|share| share.key).collect();
        let at = self
            .part
            .and_then(|part| keys.iter().position(|k| *k == part));
        // Above the first line is everything together.
        let next = match (at, down) {
            (None, true) => Some(0),
            (None, false) => keys.len().checked_sub(1),
            (Some(at), true) => (at + 1 < keys.len()).then_some(at + 1),
            (Some(at), false) => at.checked_sub(1),
        };
        self.select(next.and_then(|at| keys.get(at)).copied());
    }

    fn change(&mut self, hit: Hit) {
        match hit {
            Hit::Period(period) => self.period = period,
            Hit::Group(group) if group != self.group => {
                self.group = group;
                self.part = None;
                self.first = 0;
            }
            Hit::Share(key) => self.part = (self.part != Some(key)).then_some(key),
            _ => return,
        }
        self.page = None;
    }
}

fn next<T: Copy + PartialEq>(list: &[T], now: T, back: bool) -> T {
    let at = list.iter().position(|item| *item == now).unwrap_or(0);
    list[(at + if back { list.len() - 1 } else { 1 }) % list.len()]
}

impl View {
    /// Reads what is new for as long as the page is open.
    pub(super) fn schedule_stats(&mut self, cx: &mut Context<Self>) {
        if self.menu != Some(Menu::Stats) {
            self.stats.task = None;
            return;
        }
        if self.stats.task.is_some() {
            return;
        }
        self.stats.task = Some(cx.spawn(async move |view, cx| {
            loop {
                let Ok((progress, files)) = view.read_with(cx, |view, cx| {
                    let files = view.workspace.read(cx).files();
                    (view.stats.progress.clone(), files)
                }) else {
                    return;
                };
                let reading = cx
                    .background_executor()
                    .spawn(async move { files.usage(&progress) });
                let show = async {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(90))
                            .await;
                        let _ = view.update(&mut cx.clone(), |view, cx| {
                            if view.stats.report.is_none() {
                                cx.notify();
                            }
                        });
                    }
                };
                let result = smol::future::or(reading, show).await;
                let open = view.update(cx, |view, cx| {
                    match result {
                        Ok(report) => {
                            if view.stats.report.as_ref() != Some(&report) {
                                view.stats.report = Some(report);
                            }
                            view.stats.error = None;
                        }
                        Err(error) => view.stats.error = Some(format!("{error:#}")),
                    }
                    view.stats.page = None;
                    cx.notify();
                    view.menu == Some(Menu::Stats)
                });
                if !matches!(open, Ok(true)) {
                    return;
                }
                cx.background_executor().timer(REFRESH).await;
            }
        }));
    }

    pub(super) fn stats_click(&mut self, hit: Hit) {
        self.stats.change(hit);
    }

    pub(super) fn scroll_stats(&mut self, by: f32) {
        self.wheel += by / ROW;
        let lines = self.wheel.trunc();
        self.wheel -= lines;
        self.stats.first = self.stats.first.saturating_add_signed(lines as isize);
    }

    pub(super) fn stats_key(&mut self, k: &gpui::Keystroke, desk: &mut Workspace) {
        let (period, group) = (self.stats.period, self.stats.group);
        match k.key.as_str() {
            "escape" => self.hide_menu(desk),
            "g" if k.modifiers.control => self.hide_menu(desk),
            "left" | "right" => {
                let period = next(&Period::EVERY, period, k.key == "left");
                self.stats.change(Hit::Period(period));
            }
            "tab" => {
                let group = next(&Group::EVERY, group, k.modifiers.shift);
                self.stats.change(Hit::Group(group));
            }
            "up" | "down" => {
                self.stats.step(k.key == "down");
                self.stats.first = usize::MAX;
            }
            _ => {}
        }
    }

    pub(super) fn draw_stats(&mut self, desk: &Workspace, p: &mut Paint) {
        let t = p.theme;
        let area = self.size.inset(6.);
        let top = self.drop(area).min(area.y + (area.h - 420.).max(0.) * 0.5);
        let rect = area.center(680_f32.min(area.w), (area.bottom() - top).min(588.));
        let rect = Rect { y: top, ..rect }.clamp_inside(area);
        let pose = self.motion.animate(
            Key::Menu,
            Pose::new(rect.offset(0., -6.), 0., 1.),
            Pose::new(rect, 1., 1.),
            155.,
        );
        let r = pose.rect.rounded();
        self.hit(Target::Dismiss, self.size);
        self.hit(Target::Menu, r);
        p.alpha = pose.alpha;
        p.surface(r);
        let pad = Rect::new(r.x + INSET, r.y, r.w - 2. * INSET, r.h);
        let line = |y: f32, h: f32| Rect::new(pad.x, y, pad.w, h);

        let items = Period::EVERY.map(|v| (v.label(), Target::Stats(Hit::Period(v))));
        let current = Period::EVERY.iter().position(|v| *v == self.stats.period);
        let width = p.values_width(&items).min(pad.w * 0.75);
        let slot = Rect::new(pad.right() - width + 6., r.y + 7., width, 26.);
        let head = Rect::new(pad.x, r.y, slot.x - pad.x - 8., FIELD);
        let title = match desk.far().map(|far| far.link.place()) {
            Some(
                backend::remote::link::Place::Ssh(host)
                | backend::remote::link::Place::Tailnet(host),
            ) => format!("Token usage · {host}"),
            _ => "Token usage".to_string(),
        };
        p.title(head, &title, t.text());
        self.values(p, slot, &items, current.unwrap_or(0), Key::Segment(80), r);
        p.rule(r.x + 1., r.y + FIELD, r.w - 2.);

        let group = self.stats.group;
        let first = self.stats.first;
        let part = self.stats.part;
        let limits = self.stats.report.as_ref().map(|report| &report.limits);
        let limits: Vec<Limit> = limits.cloned().unwrap_or_default();
        if self.stats.error.is_some() || self.stats.page().is_none() {
            let text = self.stats.error.clone().unwrap_or_else(|| {
                let total = self.stats.progress.total.load(Ordering::Relaxed);
                let done = self.stats.progress.done.load(Ordering::Relaxed);
                match (done * 100).checked_div(total) {
                    Some(percent) => format!("Reading the logs of your agents, {percent}%"),
                    None => "Reading the logs of your agents…".into(),
                }
            });
            p.body(line(r.y + FIELD + 8., 28.), &text, t.dim(false));
            p.alpha = 1.;
            return;
        }
        let page = self.stats.page.take().unwrap();
        let mut y = r.y + FIELD + 13.;

        // The figures follow the selected line, as the chart does.
        let shown = part.and_then(|part| page.shares.iter().find(|s| s.key == part));
        let sum = shown.map_or(page.total, |share| share.sum);
        let figures = [
            ("Total", sum.total()),
            ("New input", sum.input),
            ("Cached input", sum.cached),
            ("Output", sum.output),
        ];
        let each = pad.w / figures.len() as f32;
        for (i, (label, value)) in figures.into_iter().enumerate() {
            let slot = Rect::new(pad.x + i as f32 * each, y, each - 8., 18.);
            p.note(slot, label, t.dim(false));
            let slot = Rect::new(slot.x, y + 19., slot.w, 28.);
            let color = if i == 0 { t.text() } else { t.secondary(0.86) };
            p.text(slot, &short(value), FIGURE, W::MEDIUM, color);
        }
        y += 60.;
        let limits: Vec<_> = limits.iter().filter(|l| l.resets > page.now).collect();
        let foot = if limits.is_empty() {
            0.
        } else {
            limits.len().div_ceil(2) as f32 * 24. + 17.
        };
        // A low window keeps the list and drops the chart.
        let room = r.bottom() - y - foot;
        if room > CHART + 150. {
            let chart = line(y, CHART);
            self.draw_columns(chart, &page, part.is_some(), p);
            y += CHART + 14.;
        }

        let items = Group::EVERY.map(|v| (v.label(), Target::Stats(Hit::Group(v))));
        let current = Group::EVERY.iter().position(|v| *v == group);
        let width = p.values_width(&items).min(pad.w * 0.7);
        let slot = Rect::new(pad.x - 8., y, width, 26.);
        self.values(p, slot, &items, current.unwrap_or(0), Key::Segment(81), r);
        y += 32.;

        let list = Rect::new(r.x + GUTTER, y, r.w - 2. * GUTTER, r.bottom() - y - foot);
        let rows = ((list.h - GUTTER) / ROW).floor().max(0.) as usize;
        let count = page.shares.len();
        let last = count.saturating_sub(rows);
        let at = part.and_then(|part| page.shares.iter().position(|s| s.key == part));
        let first = match at {
            // Keep what a key selected in view.
            Some(at) if first == usize::MAX => at.saturating_sub(rows.saturating_sub(1)),
            None if first == usize::MAX => 0,
            _ => first.min(last),
        };
        self.stats.first = first;
        if count == 0 {
            let line = Rect::new(pad.x, y, pad.w, ROW);
            p.body(line, "No tokens used", t.dim(false));
        }
        let most = page.shares.first().map_or(1, |s| s.sum.total()).max(1);
        for (i, share) in page.shares.iter().skip(first).take(rows).enumerate() {
            let row = Rect::new(list.x, list.y + i as f32 * ROW, list.w, ROW);
            let here = part == Some(share.key);
            let hit = Target::Stats(Hit::Share(share.key));
            self.hit(hit, row);
            if here {
                p.selected(row);
            } else if self.hover == Some(hit) {
                p.hovered(row);
            }
            let mut text = Rect::new(pad.x, row.y, pad.w, row.h);
            if group != Group::Project {
                let slot = Rect::new(text.x, row.y, 16., row.h);
                if let Some(agent) = share.agent {
                    p.icon(agents::sign(agent), slot, 16., agents::tint(agent, t));
                }
                text.x += 25.;
                text.w -= 25.;
            }
            let share_of = share.sum.total() as f64 / page.total.total().max(1) as f64;
            let end = Rect::new(text.right() - 44., row.y, 44., row.h);
            let percent = match share_of * 100. {
                ..0.95 => "<1%".to_owned(),
                percent => format!("{percent:.0}%"),
            };
            p.note_end(end, &percent, t.dim(here));
            let amount = Rect::new(end.x - 60., row.y, 60., row.h);
            let value = short(share.sum.total());
            let width = p.measure(&value, TEXT, W::NORMAL).ceil() + 1.;
            let slot = Rect::new(amount.right() - width, row.y, width, row.h);
            p.body(slot, &value, t.text());
            let bar = (pad.w * 0.26).min(170.);
            let track = Rect::new(amount.x - 12. - bar, row.cy() - 2., bar, 4.);
            p.tint(track, 2., EDGE);
            let length = (bar * (share.sum.total() as f64 / most as f64) as f32).max(2.);
            p.round(Rect { w: length, ..track }, 2., mark(here, t));
            text.w = track.x - 16. - text.x;
            p.body(text, &share.name, t.text());
        }
        if count > rows {
            let track = Rect::new(list.x, list.y, list.w - 2., rows as f32 * ROW);
            p.scroll_thumb(track, first as f32 * ROW, (last - first) as f32 * ROW);
        }
        if foot > 0. {
            let area = Rect::new(r.x, r.bottom() - foot, r.w, foot);
            draw_limits(area, &limits, page.now, p);
        }
        p.alpha = 1.;
        self.stats.page = Some(page);
    }

    fn draw_columns(&mut self, r: Rect, page: &Page, part: bool, p: &mut Paint) {
        let t = p.theme;
        let plot = Rect::new(r.x, r.y + 16., r.w, r.h - 34.);
        let most = page.columns.iter().map(|c| c.sum.total()).max();
        let most = most.unwrap_or(0).max(1);
        // The highest column gives the scale. No other line is needed.
        p.rule(plot.x, plot.y, plot.w);
        p.note(
            Rect::new(plot.x, r.y - 2., 80., 16.),
            &short(most),
            t.dim(false),
        );
        let step = plot.w / page.columns.len() as f32;
        let gap = (step * 0.24).clamp(1., 6.);
        let period = self.stats.period;
        let every = (46. / step).ceil().max(1.) as usize;
        let mut hint = None;
        for (i, column) in page.columns.iter().enumerate() {
            let slot = Rect::new(plot.x + i as f32 * step, plot.y, step, plot.h);
            let hit = Target::Stats(Hit::Column(i));
            let hot = self.hover == Some(hit);
            self.hit(
                hit,
                Rect {
                    h: r.bottom() - slot.y,
                    ..slot
                },
            );
            if hot {
                p.tint(slot, 0., 0.05);
                hint = Some((slot, column));
            }
            let bar = |tokens: u64| {
                let h = plot.h * (tokens as f64 / most as f64) as f32;
                let h = if tokens > 0 { h.max(1.5) } else { 0. };
                Rect::new(slot.x + gap * 0.5, plot.bottom() - h, step - gap, h)
            };
            let whole = bar(column.sum.total());
            let corner = 2_f32.min(whole.h * 0.5).min(whole.w * 0.3);
            if part {
                p.tint(whole, corner, 0.14);
                p.round(bar(column.part.total()), corner, mark(true, t));
            } else {
                p.round(whole, corner, mark(false, t));
            }
            let back = page.columns.len() - 1 - i;
            // Today is the end of a longer period, but a day begins at midnight.
            let named = if period == Period::Today { i } else { back };
            if named.is_multiple_of(every) {
                let text = Moment::at(column.time.start).label(period);
                let w = p.measure(&text, NOTE, W::NORMAL).ceil() + 1.;
                let x = (slot.cx() - w * 0.5).clamp(plot.x, plot.right() - w);
                let label = Rect::new(x, plot.bottom() + 3., w, 15.);
                p.note(label, &text, t.dim(false));
            }
        }
        p.rule(plot.x, plot.bottom(), plot.w);
        if let Some((slot, column)) = hint {
            let sum = if part { column.part } else { column.sum };
            let when = Moment::at(column.time.start).title(period);
            let text = format!(
                "{when}   {}   {} new, {} cached, {} out",
                short(sum.total()),
                short(sum.input),
                short(sum.cached),
                short(sum.output)
            );
            let w = p.bubble_width(&text).min(r.w);
            let x = (slot.cx() - w * 0.5).clamp(r.x, r.right() - w);
            p.bubble(Rect::new(x, r.y - 16., w, 26.).rounded(), &text);
        }
    }
}

/// The ink of what is measured. The accent marks the selected part.
fn mark(selected: bool, t: crate::theme::Theme) -> u32 {
    if selected { t.accent } else { t.ink(0.5) }
}

/// Two next to each other. Only one that is nearly used up has a color.
fn draw_limits(r: Rect, limits: &[&Limit], now: i64, p: &mut Paint) {
    let t = p.theme;
    p.rule(r.x + 1., r.y, r.w - 2.);
    let half = (r.w - 2. * INSET - 24.) * 0.5;
    for (i, limit) in limits.iter().enumerate() {
        let x = r.x + INSET + (i % 2) as f32 * (half + 24.);
        let row = Rect::new(x, r.y + 8. + (i / 2) as f32 * 24., half, 24.);
        let slot = Rect::new(row.x, row.y, 14., row.h);
        p.icon(
            agents::sign(limit.agent),
            slot,
            14.,
            agents::tint(limit.agent, t),
        );
        let text = Rect::new(row.x + 22., row.y, row.w - 22., row.h);
        let left = usage::remaining(limit.resets - now);
        let status = format!("{:.0}%, resets in {left}", limit.percent);
        let color = match limit.percent {
            90.0.. => mix(t.text(), t.ansi[1], 0.7),
            75.0.. => mix(t.text(), t.ansi[3], 0.8),
            _ => t.dim(false),
        };
        let left = p.note_end(text, &status, color);
        let used = p.note(Rect { w: left, ..text }, &limit.name, t.dim(true));
        let track = Rect::new(text.x + used + 12., row.cy() - 2., left - used - 12., 4.);
        if track.w > 24. {
            p.tint(track, 2., EDGE);
            let w = (track.w * limit.percent.clamp(0., 100.) / 100.).max(2.);
            let fill = if limit.percent >= 75. {
                color
            } else {
                t.ink(0.5)
            };
            p.round(Rect { w, ..track }, 2., fill);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{agents::Provider, usage::Row};

    #[test]
    fn stepping_goes_through_all_lines_and_back_to_everything() {
        let rows = [(0, 5), (1, 9), (2, 1)].map(|(model, input)| Row {
            hour: (usage::now() / 3600) as u32,
            agent: Provider::Codex,
            model,
            project: 0,
            sum: usage::Sum {
                input,
                ..Default::default()
            },
        });
        let mut stats = Stats {
            group: Group::Model,
            report: Some(Report {
                models: ["a", "b", "c"].map(String::from).to_vec(),
                rows: rows.to_vec(),
                ..Report::default()
            }),
            ..Stats::default()
        };
        let mut seen = vec![];
        for _ in 0..4 {
            stats.step(true);
            seen.push(stats.part);
        }
        assert_eq!(seen, [Some(1), Some(0), Some(2), None]);
        stats.step(false);
        assert_eq!(stats.part, Some(2));
        let columns = &stats.page().unwrap().columns;
        let last = columns.last().unwrap();
        assert_eq!((last.sum.input, last.part.input), (15, 1));
        // Another list has other lines.
        stats.change(Hit::Group(Group::Agent));
        assert_eq!(stats.part, None);
        stats.change(Hit::Share(0));
        stats.change(Hit::Period(Period::Today));
        assert_eq!(stats.part, Some(0));
        stats.change(Hit::Share(0));
        assert_eq!(stats.part, None);
    }
}
