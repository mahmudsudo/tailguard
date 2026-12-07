//! Per-client-IP rate limiting for the HTTP API, built on `rate_rs`.
//!
//! `rate_rs` supplies the token-bucket algorithm and the storage trait. This
//! module adds what a public server needs on top:
//! - the client IP comes from the TCP peer, or from `X-Forwarded-For` counted
//!   from the right when a known number of trusted proxies sit in front;
//! - IPv6 clients share a bucket per /64, so one user can't mint endless keys;
//! - a bounded in-memory store, so the table can't grow without limit;
//! - checks are serialised, so parallel requests can't slip past the limit.

use async_trait::async_trait;
use axum::{
    extract::{ConnectInfo, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    Json,
};
use chrono::Utc;
use rate_rs::limiter::{
    RateLimitConfig, RateLimitDecision, RateLimitError, RateLimiter, StorageBackend, TokenState,
};
use serde_json::json;
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

/// Most distinct clients tracked at once. Stale ones are dropped first.
const MAX_TRACKED_CLIENTS: usize = 100_000;
/// A client untouched for this long has a full bucket anyway, so can be forgotten.
const STALE_AFTER: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct RateConfig {
    /// Token checks per minute per client. 0 disables the limit.
    pub check_per_min: u32,
    /// Wallet lookups per minute per client (each costs ~10 token checks). 0 disables.
    pub wallet_per_min: u32,
    /// How many trusted proxies sit in front of this server (0 = none).
    pub trusted_proxy_hops: usize,
    /// Serve `/debug/client-ip`, which shows what each proxy-hop setting would
    /// resolve to. Meant for finding the right hop count on a new host.
    pub debug_client_ip: bool,
}

impl Default for RateConfig {
    fn default() -> Self {
        Self {
            check_per_min: 30,
            wallet_per_min: 6,
            trusted_proxy_hops: 0,
            debug_client_ip: false,
        }
    }
}

/// In-memory token store with a hard cap on the number of clients.
#[derive(Default)]
pub struct BoundedStore {
    map: Mutex<HashMap<String, TokenState>>,
}

#[async_trait]
impl StorageBackend for BoundedStore {
    async fn get(&self, key: &str) -> Result<Option<TokenState>, RateLimitError> {
        Ok(self.map.lock().unwrap().get(key).cloned())
    }

    async fn set(&self, key: &str, state: &TokenState) -> Result<(), RateLimitError> {
        let mut map = self.map.lock().unwrap();
        if map.len() >= MAX_TRACKED_CLIENTS && !map.contains_key(key) {
            let now = Utc::now();
            map.retain(|_, s| {
                now.signed_duration_since(s.last_refill)
                    .to_std()
                    .map(|age| age < STALE_AFTER)
                    .unwrap_or(true)
            });
            if map.len() >= MAX_TRACKED_CLIENTS {
                // Only a huge distributed flood gets here. Start over rather
                // than grow without bound.
                map.clear();
            }
        }
        map.insert(key.to_string(), state.clone());
        Ok(())
    }
}

/// A `rate_rs` limiter whose check-and-take is atomic across tasks.
/// (`RateLimiter::check` does a get then a set, so unguarded parallel requests
/// from one client can each see the same token count.)
pub struct Limiter {
    inner: RateLimiter<BoundedStore>,
    gate: tokio::sync::Mutex<()>,
}

impl Limiter {
    /// `per_min` requests per minute, with a burst of `per_min`.
    /// Returns None when `per_min` is 0 (limit disabled).
    pub fn per_minute(per_min: u32) -> Option<Self> {
        if per_min == 0 {
            return None;
        }
        let config = RateLimitConfig {
            capacity: per_min,
            refill_tokens: 1,
            refill_interval: Duration::from_secs_f64(60.0 / per_min as f64),
        };
        Some(Self {
            inner: RateLimiter::new(BoundedStore::default(), config),
            gate: tokio::sync::Mutex::new(()),
        })
    }

    pub async fn check(&self, key: &str) -> Result<RateLimitDecision, RateLimitError> {
        let _held = self.gate.lock().await;
        self.inner.check(key).await
    }
}

/// The client's IP. With `hops == 0` only the TCP peer is trusted. With
/// `hops == n`, the n-th entry from the right of `X-Forwarded-For` is used,
/// because proxies append the address they saw; entries further left can be
/// forged by the client. Falls back to the peer if the header can't be used.
pub fn client_ip(peer: IpAddr, forwarded_for: Option<&str>, hops: usize) -> IpAddr {
    if hops == 0 {
        return peer;
    }
    forwarded_for
        .map(|h| h.split(',').map(str::trim).collect::<Vec<_>>())
        .and_then(|parts| {
            parts
                .len()
                .checked_sub(hops)
                .and_then(|i| parts.get(i).copied())
        })
        .and_then(|s| s.parse::<IpAddr>().ok())
        .unwrap_or(peer)
}

/// Bucket key for an IP: IPv4 as is, IPv6 grouped by its /64 prefix.
pub fn limit_key(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
    }
}

#[derive(Clone)]
pub struct LimitState {
    pub limiter: Option<Arc<Limiter>>,
    pub trusted_proxy_hops: usize,
}

/// Axum middleware: 429 with `Retry-After` when a client is over its limit.
pub async fn limit_middleware(
    State(state): State<LimitState>,
    req: Request,
    next: Next,
) -> Response {
    let Some(limiter) = &state.limiter else {
        return next.run(req).await;
    };
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
        .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let forwarded = req
        .headers()
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok());
    let key = limit_key(client_ip(peer, forwarded, state.trusted_proxy_hops));

    match limiter.check(&key).await {
        Ok(RateLimitDecision::Allowed { remaining }) => {
            let mut resp = next.run(req).await;
            if let Ok(v) = HeaderValue::from_str(&remaining.to_string()) {
                resp.headers_mut().insert("x-rate-limit-remaining", v);
            }
            resp
        }
        Ok(RateLimitDecision::Limited { retry_after }) => {
            let secs = retry_after.as_secs().max(1);
            let mut resp = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({
                    "error": format!("Too many requests from your connection. Try again in {secs} seconds."),
                    "retry_after_secs": secs,
                })),
            )
                .into_response();
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
            resp
        }
        Err(e) => {
            // The limiter is a safety net, not a gate: if it breaks, serve.
            eprintln!("warn: rate limiter error: {e}");
            next.run(req).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn zero_hops_ignores_the_header() {
        let got = client_ip(ip("10.0.0.1"), Some("6.6.6.6"), 0);
        assert_eq!(got, ip("10.0.0.1"));
    }

    #[test]
    fn one_hop_takes_the_last_entry_so_spoofing_fails() {
        // The client claims 6.6.6.6; the trusted proxy appended the real 1.2.3.4.
        let got = client_ip(ip("10.0.0.1"), Some("6.6.6.6, 1.2.3.4"), 1);
        assert_eq!(got, ip("1.2.3.4"));
    }

    #[test]
    fn two_hops_take_the_second_from_the_right() {
        let got = client_ip(ip("10.0.0.1"), Some("6.6.6.6, 1.2.3.4, 10.9.9.9"), 2);
        assert_eq!(got, ip("1.2.3.4"));
    }

    #[test]
    fn unusable_header_falls_back_to_the_peer() {
        assert_eq!(client_ip(ip("10.0.0.1"), None, 1), ip("10.0.0.1"));
        assert_eq!(client_ip(ip("10.0.0.1"), Some("not-an-ip"), 1), ip("10.0.0.1"));
        assert_eq!(client_ip(ip("10.0.0.1"), Some("1.2.3.4"), 3), ip("10.0.0.1"));
    }

    #[test]
    fn ipv6_clients_share_a_bucket_per_slash_64() {
        let a = limit_key(ip("2001:db8:1:2:aaaa::1"));
        let b = limit_key(ip("2001:db8:1:2:bbbb::ffff"));
        let c = limit_key(ip("2001:db8:1:3::1"));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn ipv4_mapped_ipv6_uses_the_ipv4_key() {
        assert_eq!(limit_key(ip("::ffff:1.2.3.4")), limit_key(ip("1.2.3.4")));
        assert_eq!(limit_key(ip("1.2.3.4")), "1.2.3.4");
    }

    #[test]
    fn zero_per_minute_disables() {
        assert!(Limiter::per_minute(0).is_none());
        assert!(Limiter::per_minute(30).is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn parallel_requests_cannot_exceed_the_limit() {
        let limiter = Arc::new(Limiter::per_minute(50).unwrap());
        let mut tasks = Vec::new();
        for _ in 0..2000 {
            let l = limiter.clone();
            tasks.push(tokio::spawn(async move {
                matches!(l.check("1.2.3.4").await.unwrap(), RateLimitDecision::Allowed { .. })
            }));
        }
        let mut allowed = 0;
        for t in tasks {
            if t.await.unwrap() {
                allowed += 1;
            }
        }
        assert_eq!(allowed, 50);
    }

    #[tokio::test]
    async fn different_clients_have_separate_buckets() {
        let limiter = Limiter::per_minute(1).unwrap();
        assert!(matches!(limiter.check("a").await.unwrap(), RateLimitDecision::Allowed { .. }));
        assert!(matches!(limiter.check("a").await.unwrap(), RateLimitDecision::Limited { .. }));
        assert!(matches!(limiter.check("b").await.unwrap(), RateLimitDecision::Allowed { .. }));
    }
}
