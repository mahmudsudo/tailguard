//! Remembers recent pool-liquidity readings per token, in memory, so a check
//! can say "liquidity fell 60% in the last 3 hours". CoinGecko's pool endpoint
//! gives a snapshot, so the history is built by Tailguard itself: it starts
//! empty and resets when the server restarts.

use std::collections::{HashMap, VecDeque};

/// Samples closer together than this are not stored.
const MIN_GAP_SECS: i64 = 300;
/// Samples older than this are dropped.
const MAX_AGE_SECS: i64 = 24 * 3600;
const MAX_SAMPLES: usize = 288;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Change {
    pub pct: f64,
    pub minutes: i64,
}

pub struct History {
    samples: HashMap<String, VecDeque<(i64, f64)>>,
    max_tokens: usize,
}

impl History {
    pub fn new(max_tokens: usize) -> Self {
        Self {
            samples: HashMap::new(),
            max_tokens,
        }
    }

    /// Records `liquidity_usd` for `key` at unix time `now`, and returns the
    /// change against the oldest reading that is 5 minutes to 24 hours old.
    pub fn record(&mut self, key: &str, now: i64, liquidity_usd: f64) -> Option<Change> {
        if !liquidity_usd.is_finite() || liquidity_usd < 0.0 {
            return None;
        }
        if !self.samples.contains_key(key) && self.samples.len() >= self.max_tokens {
            return None;
        }
        let q = self.samples.entry(key.to_string()).or_default();
        while matches!(q.front(), Some((t, _)) if now - t > MAX_AGE_SECS) {
            q.pop_front();
        }
        let change = q
            .iter()
            .find(|(t, _)| now - t >= MIN_GAP_SECS)
            .filter(|(_, v)| *v > 0.0)
            .map(|(t, v)| Change {
                pct: (liquidity_usd - v) / v * 100.0,
                minutes: (now - t) / 60,
            });
        if q.back().map_or(true, |(t, _)| now - t >= MIN_GAP_SECS) {
            q.push_back((now, liquidity_usd));
            if q.len() > MAX_SAMPLES {
                q.pop_front();
            }
        }
        change
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_reading_has_no_change() {
        let mut h = History::new(10);
        assert_eq!(h.record("a", 1_000, 100.0), None);
    }

    #[test]
    fn reports_change_against_the_oldest_reading_in_the_window() {
        let mut h = History::new(10);
        h.record("a", 0, 1_000.0);
        h.record("a", 3_600, 900.0);
        let c = h.record("a", 7_200, 400.0).unwrap();
        assert_eq!(c.minutes, 120);
        assert!((c.pct - -60.0).abs() < 1e-9);
    }

    #[test]
    fn too_recent_readings_are_not_a_baseline() {
        let mut h = History::new(10);
        h.record("a", 0, 1_000.0);
        assert_eq!(h.record("a", 100, 10.0), None);
        // ...and they are not stored either, so the baseline stays the first.
        let c = h.record("a", 400, 500.0).unwrap();
        assert!((c.pct - -50.0).abs() < 1e-9);
    }

    #[test]
    fn old_readings_expire() {
        let mut h = History::new(10);
        h.record("a", 0, 1_000.0);
        assert_eq!(h.record("a", 25 * 3_600, 500.0), None);
    }

    #[test]
    fn tokens_are_independent_and_bounded() {
        let mut h = History::new(2);
        h.record("a", 0, 100.0);
        h.record("b", 0, 100.0);
        assert_eq!(h.record("c", 0, 100.0), None);
        assert_eq!(h.record("c", 1_000, 50.0), None, "full: new tokens are not tracked");
        assert!(h.record("a", 1_000, 50.0).is_some());
    }

    #[test]
    fn nonsense_values_are_ignored() {
        let mut h = History::new(10);
        assert_eq!(h.record("a", 0, f64::NAN), None);
        assert_eq!(h.record("a", 0, -1.0), None);
        h.record("a", 0, 0.0);
        assert_eq!(h.record("a", 1_000, 50.0), None, "zero baseline cannot give a percentage");
    }
}
