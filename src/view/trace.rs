//! Opt-in frame timings. No titles, commands or terminal text enter the log.
use super::*;
use std::io::Write;

pub(super) struct Frames {
    started: Instant,
    previous: Option<Instant>,
    pub previews: usize,
    pub misses: usize,
}

impl Frames {
    pub fn from_env() -> Option<Self> {
        std::env::var_os("MULTI_TERM_TRACE_FRAMES")
            .filter(|v| v == "1")
            .map(|_| Self {
                started: Instant::now(),
                previous: None,
                previews: 0,
                misses: 0,
            })
    }

    pub fn finish(&mut self, window: &Window, start: Instant, mode: Mode, moving: bool) {
        let mut log = std::io::stderr().lock();
        let previous = self.previous.replace(start);
        if previous.is_none()
            && let Some(gpu) = window.gpu_specs()
        {
            let _ = writeln!(
                log,
                "multi-term gpu={} driver={} software={}",
                gpu.device_name, gpu.driver_name, gpu.is_software_emulated
            );
        }
        let kind = match mode {
            Mode::Tabs => "tabs",
            Mode::Grid(_) => "grid",
            Mode::Lift(..) => "lift",
        };
        let _ = writeln!(
            log,
            "frame {} {kind} {} {} {} {} {}",
            start.duration_since(self.started).as_micros(),
            if moving { "moving" } else { "still" },
            start.duration_since(previous.unwrap_or(start)).as_micros(),
            start.elapsed().as_micros(),
            self.previews,
            self.misses,
        );
        self.previews = 0;
        self.misses = 0;
    }
}
