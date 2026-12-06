//! Tiny TTL cache. Time is passed in so tests don't need to sleep.

use std::collections::HashMap;
use std::time::{Duration, Instant};

pub struct TtlCache<V> {
    ttl: Duration,
    max_entries: usize,
    map: HashMap<String, (Instant, V)>,
}

impl<V: Clone> TtlCache<V> {
    /// A zero TTL disables caching.
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries: max_entries.max(1),
            map: HashMap::new(),
        }
    }

    pub fn get_at(&self, key: &str, now: Instant) -> Option<V> {
        let (stored, v) = self.map.get(key)?;
        (now.saturating_duration_since(*stored) < self.ttl).then(|| v.clone())
    }

    pub fn put_at(&mut self, key: String, value: V, now: Instant) {
        if self.ttl.is_zero() {
            return;
        }
        if self.map.len() >= self.max_entries && !self.map.contains_key(&key) {
            let ttl = self.ttl;
            self.map
                .retain(|_, (t, _)| now.saturating_duration_since(*t) < ttl);
            if self.map.len() >= self.max_entries {
                if let Some(oldest) = self
                    .map
                    .iter()
                    .min_by_key(|(_, (t, _))| *t)
                    .map(|(k, _)| k.clone())
                {
                    self.map.remove(&oldest);
                }
            }
        }
        self.map.insert(key, (now, value));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_then_expire() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(Duration::from_secs(60), 10);
        c.put_at("a".into(), 1, t0);
        assert_eq!(c.get_at("a", t0 + Duration::from_secs(59)), Some(1));
        assert_eq!(c.get_at("a", t0 + Duration::from_secs(60)), None);
    }

    #[test]
    fn zero_ttl_disables() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(Duration::ZERO, 10);
        c.put_at("a".into(), 1, t0);
        assert_eq!(c.get_at("a", t0), None);
    }

    #[test]
    fn evicts_oldest_when_full() {
        let t0 = Instant::now();
        let mut c = TtlCache::new(Duration::from_secs(600), 2);
        c.put_at("a".into(), 1, t0);
        c.put_at("b".into(), 2, t0 + Duration::from_secs(1));
        c.put_at("c".into(), 3, t0 + Duration::from_secs(2));
        let now = t0 + Duration::from_secs(3);
        assert_eq!(c.get_at("a", now), None);
        assert_eq!(c.get_at("b", now), Some(2));
        assert_eq!(c.get_at("c", now), Some(3));
    }
}
