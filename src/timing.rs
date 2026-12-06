//! Phase timings, printed to stderr only when `ONESEARCH_TIMING=1`.
//!
//! Two shapes, because indexing has two kinds of phase: a [`Timer`] for work
//! that happens once per process, and an [`Accrue`] for work that happens once
//! per file or per query. The accumulator prints a call count and an average,
//! because "read+chunk: 58ms" says nothing about whether that is 793 small calls or
//! three large ones — and that difference decides how it gets faster.
//!
//! Both are no-ops when disabled, so a call site never needs its own guard and
//! the untimed path costs one predictable branch.

use std::time::{Duration, Instant};

/// One phase, timed from construction to drop.
pub struct Timer {
    label: &'static str,
    enabled: bool,
    started: Instant,
}

impl Timer {
    pub fn new(label: &'static str, enabled: bool) -> Self {
        Self {
            label,
            enabled,
            started: Instant::now(),
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if self.enabled {
            eprintln!("[timing] {}: {:.2?}", self.label, self.started.elapsed());
        }
    }
}

/// A phase that runs many times, summed and printed on drop.
pub struct Accrue {
    label: &'static str,
    enabled: bool,
    total: Duration,
    calls: usize,
}

impl Accrue {
    pub fn new(label: &'static str, enabled: bool) -> Self {
        Self {
            label,
            enabled,
            total: Duration::ZERO,
            calls: 0,
        }
    }

    /// Adds one observation.
    pub fn add(&mut self, elapsed: Duration) {
        if self.enabled {
            self.total += elapsed;
            self.calls += 1;
        }
    }

    /// Times one observation, so call sites read as `let x = phase.time(|| ...)`.
    pub fn time<T>(&mut self, body: impl FnOnce() -> T) -> T {
        if !self.enabled {
            return body();
        }
        let started = Instant::now();
        let value = body();
        self.add(started.elapsed());
        value
    }
}

impl Drop for Accrue {
    fn drop(&mut self) {
        if self.enabled && self.calls > 0 {
            let average = self.total / self.calls as u32;
            eprintln!(
                "[timing] {}: {:.2?} over {} calls ({:.2?} avg)",
                self.label, self.total, self.calls, average
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disabled_accumulator_keeps_no_state() {
        let mut phase = Accrue::new("off", false);
        phase.add(Duration::from_millis(5));
        phase.time(|| 1 + 1);
        assert_eq!(phase.calls, 0);
        assert_eq!(phase.total, Duration::ZERO);
    }

    #[test]
    fn time_returns_the_value_and_counts_the_call() {
        let mut phase = Accrue::new("on", true);
        let value = phase.time(|| 42);
        assert_eq!(value, 42);
        assert_eq!(phase.calls, 1);
    }
}
