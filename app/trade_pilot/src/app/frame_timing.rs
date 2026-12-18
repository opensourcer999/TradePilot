//! How long a frame of the app takes, and how long the app went without one, once a minute as a DEBUG line.
//!
//! Every check of the app (orders, stops, schedules, the kill switch) runs in `update`, so a long frame holds all of them up, and
//! a long pause between frames means none of them ran meanwhile (the window minimized, the computer asleep, say).

use super::App;
use std::time::{Duration, Instant};

/// How often the figures are written.
const REPORT_EVERY: Duration = Duration::from_secs(60);

/// The frames since the last report.
#[derive(Debug, Default)]
pub(super) struct FrameTiming {
    /// When the figures were last written (or the first frame was measured).
    since: Option<Instant>,
    /// When the last frame began.
    last_start: Option<Instant>,
    frames: u32,
    /// All frames together, the longest one and the longest pause from the start of one frame to the start of the next.
    total: Duration,
    longest: Duration,
    longest_pause: Duration,
}

impl FrameTiming {
    /// A frame began at `start` and ended at `end`. The line to write once `REPORT_EVERY` has passed since the last one.
    pub(super) fn frame(&mut self, start: Instant, end: Instant) -> Option<String> {
        let since = *self.since.get_or_insert(start);
        if let Some(last) = self.last_start {
            self.longest_pause = self.longest_pause.max(start.saturating_duration_since(last));
        }
        self.last_start = Some(start);
        let took = end.saturating_duration_since(start);
        self.frames = self.frames.saturating_add(1);
        self.total = self.total.saturating_add(took);
        self.longest = self.longest.max(took);
        let window = end.saturating_duration_since(since);
        if window < REPORT_EVERY {
            return None;
        }
        let mean = self.total.checked_div(self.frames).unwrap_or_default();
        let line = format!(
            "Frame timing: {} frames in {} s, mean {:.1} ms, longest {:.1} ms, longest pause between frames {:.1} s",
            self.frames,
            window.as_secs(),
            mean.as_secs_f64() * 1000.0,
            self.longest.as_secs_f64() * 1000.0,
            self.longest_pause.as_secs_f64()
        );
        *self = Self { since: Some(end), last_start: self.last_start, ..Self::default() };
        Some(line)
    }
}

impl App {
    /// Counts the frame that began at `start` and has just ended.
    pub(super) fn time_frame(&mut self, start: Instant) {
        let end = self.engine.clock.instant();
        if let Some(line) = self.frame_timing.frame(start, end) {
            self.debug(&line);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::FrameTiming;
    use std::time::{Duration, Instant};

    #[test]
    fn a_line_comes_once_a_minute_with_the_mean_the_longest_frame_and_the_longest_pause() {
        let mut timing = FrameTiming::default();
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        assert_eq!(timing.frame(at(0), at(10)), None);
        assert_eq!(timing.frame(at(150), at(180)), None, "30 ms");
        // Minimized for 45 s: no frame meanwhile.
        assert_eq!(timing.frame(at(45_150), at(45_170)), None);
        let line = timing.frame(at(60_000), at(60_020)).expect("a minute is over");
        assert_eq!(line, "Frame timing: 4 frames in 60 s, mean 20.0 ms, longest 30.0 ms, longest pause between frames 45.0 s");
        // The next minute starts afresh, the pause to its first frame counted in it.
        assert_eq!(timing.frame(at(60_150), at(60_155)), None);
        let line = timing.frame(at(120_020), at(120_025)).expect("the next minute");
        assert!(line.starts_with("Frame timing: 2 frames in 60 s, mean 5.0 ms, longest 5.0 ms"), "{line}");
    }
}
