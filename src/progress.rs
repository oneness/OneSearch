//! One-line indexing progress on stderr.
//!
//! ```text
//! Indexing code:  91%|███████████████ | 723/793 [00:02<00:00, 118.2 files/s]
//! ```
//!
//! The label names the phase, so a refresh that rebuilds both a checkout and its
//! session logs reads as two labelled lines — `Indexing code`, `Indexing
//! sessions` — rather than a verb and a noun. Each bar closes before the next
//! opens: one line is redrawn in place, so two open bars would overwrite each
//! other and the later label would swallow the earlier one's final line.
//!
//! Three rules keep it out of the way:
//!
//! - **stderr only**, so `--json` and the result text on stdout stay clean.
//! - **Nothing when stderr is not a terminal**, so pipes, redirected logs and
//!   test runs never see escape sequences.
//! - **Redrawn on a clock, not per item.** A redraw per file on a 20k-file
//!   repository would cost more than the indexing it reports.

use std::io::{IsTerminal, Write};
use std::time::{Duration, Instant};

/// Minimum gap between redraws.
const INTERVAL: Duration = Duration::from_millis(100);
/// Cells in the bar.
const CELLS: usize = 16;

/// A one-line counter for a known number of items.
pub struct Progress {
    label: &'static str,
    total: usize,
    done: usize,
    started: Instant,
    last_draw: Option<Instant>,
    enabled: bool,
    finished: bool,
}

impl Progress {
    /// A bar for `total` items. It draws only when `enabled`, `total` is
    /// non-zero, and stderr is a terminal.
    pub fn new(label: &'static str, total: usize, enabled: bool) -> Self {
        Self {
            label,
            total,
            done: 0,
            started: Instant::now(),
            last_draw: None,
            enabled: enabled && total > 0 && std::io::stderr().is_terminal(),
            finished: false,
        }
    }

    /// Count `by` more items, redrawing if the clock allows.
    pub fn inc(&mut self, by: usize) {
        self.done = (self.done + by).min(self.total);
        if self.enabled && self.due() {
            self.draw();
        }
    }

    /// Hold the bar at its final position, report how long it took, and end the
    /// line. The duration replaces the estimate because there is nothing left to
    /// estimate, and it is printed to hundredths: a bar that bounds the whole
    /// run is worth reading, a two-digit minute clock is not.
    pub fn finish(&mut self) {
        if self.enabled && !self.finished {
            self.done = self.total;
            let line = finished(self.label, self.done, self.total, self.started.elapsed());
            redraw(&line);
            end_line();
            self.finished = true;
        }
    }

    fn due(&mut self) -> bool {
        // The first redraw waits for a measurable interval: drawing at t≈0
        // reports a rate that is an artefact of the clock, not of the work.
        let due = self.started.elapsed() >= INTERVAL
            && self.last_draw.is_none_or(|last| last.elapsed() >= INTERVAL);
        if due {
            self.last_draw = Some(Instant::now());
        }
        due
    }

    fn draw(&self) {
        let line = render(self.label, self.done, self.total, self.started.elapsed());
        redraw(&line);
    }
}

impl Drop for Progress {
    /// An early exit — a failed file, a `?` on the way out — must not leave the
    /// caller's next line sharing a row with a half-drawn bar.
    fn drop(&mut self) {
        if self.enabled && !self.finished {
            end_line();
        }
    }
}

fn redraw(line: &str) {
    let mut err = std::io::stderr().lock();
    let _ = write!(err, "\r{line}\u{1b}[K");
    let _ = err.flush();
}

fn end_line() {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err);
    let _ = err.flush();
}

/// The whole line, with no I/O, so its formatting can be tested.
fn render(label: &str, done: usize, total: usize, elapsed: Duration) -> String {
    let ratio = if total == 0 {
        1.0
    } else {
        done as f64 / total as f64
    };
    let percent = (ratio * 100.0).round() as usize;
    let bar = bar(ratio);
    let (rate, left) = pace(done, total, elapsed);
    let spent = clock(elapsed.as_secs());
    format!("{label}: {percent:3}%|{bar}| {done}/{total} [{spent}<{left}, {rate}]")
}

/// Filled cells for `ratio`, rounded so a nearly-complete bar does not look
/// stalled and a nearly-empty one does not look finished.
fn bar(ratio: f64) -> String {
    let filled = (ratio.clamp(0.0, 1.0) * CELLS as f64).round() as usize;
    let mut out = String::with_capacity(CELLS * 3);
    out.push_str(&"█".repeat(filled.min(CELLS)));
    out.push_str(&" ".repeat(CELLS - filled.min(CELLS)));
    out
}

/// Throughput and time remaining. A rate needs a measurable interval, so a
/// sub-50ms window reports `--` rather than an enormous number.
fn pace(done: usize, total: usize, elapsed: Duration) -> (String, String) {
    let seconds = elapsed.as_secs_f64();
    let rate = if seconds >= 0.05 {
        done as f64 / seconds
    } else {
        0.0
    };
    let left = total.saturating_sub(done);
    let eta = if rate > 0.0 {
        (left as f64 / rate).min(99.0 * 60.0 * 60.0) as u64
    } else {
        0
    };
    (rate_text(rate), clock(eta))
}

fn rate_text(rate: f64) -> String {
    if rate >= 100.0 {
        format!("{rate:.0} files/s")
    } else if rate > 0.0 {
        format!("{rate:.1} files/s")
    } else {
        "-- files/s".to_string()
    }
}

/// The line `finish` leaves behind: same bar, and the elapsed time in place of
/// the estimate.
fn finished(label: &str, done: usize, total: usize, elapsed: Duration) -> String {
    let ratio = if total == 0 {
        1.0
    } else {
        done as f64 / total as f64
    };
    let percent = (ratio * 100.0).round() as usize;
    let bar = bar(ratio);
    let seconds = elapsed.as_secs_f64();
    // Unlike the live bar, the final line always reports a measured rate: it is
    // the only record of how fast the phase ran, and a `--` here reads as a
    // broken meter rather than a guarded one. The live `pace` guard against
    // sub-50ms windows does not apply — a phase that finished in 10ms still
    // moved `done` files in a measurable 10ms.
    let rate = rate_text(if seconds > 0.0 {
        done as f64 / seconds
    } else {
        0.0
    });
    format!("{label}: {percent:3}%|{bar}| {done}/{total} in {seconds:.2} s ({rate})")
}

fn clock(seconds: u64) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_counts_and_percentage() {
        let line = render("Indexing code", 50, 100, Duration::from_secs(2));
        assert!(line.starts_with("Indexing code:  50%|"), "{line}");
        assert!(line.contains("| 50/100 [00:02<00:02,"), "{line}");
    }

    #[test]
    fn an_empty_total_reports_complete() {
        let line = render("Indexing code", 0, 0, Duration::from_secs(1));
        assert!(line.starts_with("Indexing code: 100%|"), "{line}");
        assert!(line.contains("| 0/0 "), "{line}");
    }

    /// The finished line reports how long it took, instead of an estimate that
    /// no longer means anything.
    #[test]
    fn the_finished_line_reports_the_duration() {
        let line = finished("Indexing code", 100, 100, Duration::from_millis(1420));
        assert!(line.starts_with("Indexing code: 100%|"), "{line}");
        assert!(line.contains("| 100/100 in 1.42 s ("), "{line}");
        assert!(!line.contains('<'), "no estimate once finished: {line}");
    }

    /// The finished line always reports a measured rate: a phase that finished
    /// in 10ms still moved its files in a measurable 10ms, so `--` here would
    /// read as a broken meter rather than a guarded one.
    #[test]
    fn a_fast_finish_still_reports_a_rate() {
        let line = finished("Indexing sessions", 1, 1, Duration::from_millis(10));
        assert!(line.contains("| 1/1 in 0.01 s ("), "{line}");
        assert!(!line.contains("-- files/s"), "{line}");
    }

    #[test]
    fn the_bar_fills_in_proportion() {
        assert_eq!(bar(0.0).trim_end(), "");
        assert_eq!(bar(1.0).trim_end().chars().count(), CELLS);
        assert_eq!(bar(0.5).trim_end().chars().count(), CELLS / 2);
    }

    #[test]
    fn clock_counts_minutes() {
        assert_eq!(clock(0), "00:00");
        assert_eq!(clock(59), "00:59");
        assert_eq!(clock(61), "01:01");
        assert_eq!(clock(3600), "60:00");
    }

    #[test]
    fn a_zero_interval_reports_no_rate() {
        let (rate, left) = pace(10, 20, Duration::ZERO);
        assert_eq!(rate, "-- files/s");
        assert_eq!(left, "00:00");
    }

    #[test]
    fn a_disabled_bar_draws_nothing() {
        let mut progress = Progress::new("Indexing code", 10, false);
        progress.inc(10);
        progress.finish();
        assert!(!progress.enabled);
        assert_eq!(progress.done, 10);
    }

    #[test]
    fn counting_stops_at_the_total() {
        let mut progress = Progress::new("Indexing code", 3, false);
        progress.inc(5);
        assert_eq!(progress.done, 3);
    }
}
