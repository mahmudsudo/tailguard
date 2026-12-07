//! Tailguard: pre-trade safety check for long-tail Solana tokens.

pub mod backtest;
pub mod cache;
pub mod coingecko;
pub mod demo;
pub mod doctor;
pub mod http;
pub mod init;
pub mod ratelimit;
pub mod scoring;
pub mod server;
pub mod solana;
pub mod wallet;

use anyhow::{bail, Result};
use serde::Serialize;
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use scoring::{Assessment, Signals, Verdict};

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub mint: String,
    /// One plain-language sentence summarising the verdict.
    pub headline: String,
    #[serde(flatten)]
    pub assessment: Assessment,
    pub signals: Signals,
}

impl Report {
    pub fn new(mint: &str, assessment: Assessment, signals: Signals) -> Self {
        Self {
            mint: mint.to_string(),
            headline: assessment.verdict.headline().to_string(),
            assessment,
            signals,
        }
    }
}

/// What the web UI needs to know about how the server is configured.
#[derive(Debug, Serialize)]
pub struct Info {
    pub version: &'static str,
    pub demo: bool,
    pub has_coingecko_key: bool,
    pub rpc_is_public: bool,
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{}  {}  (score {}/100)",
            self.mint, self.assessment.verdict, self.assessment.score
        )?;
        for r in &self.assessment.reasons {
            writeln!(f, " -{:>2}  {}", r.penalty, r.message)?;
        }
        Ok(())
    }
}

/// Treats a missing, empty or whitespace-only setting as unset, and trims the
/// rest. A blank `KEY=` line in a `.env` file or hosting dashboard is common.
pub fn non_blank(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

/// Cheap syntactic check for a base58 Solana address.
pub fn is_valid_address(s: &str) -> bool {
    (32..=44).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric())
}

pub struct Tailguard {
    pub(crate) http: reqwest::Client,
    pub(crate) rpc_url: String,
    pub(crate) cg: coingecko::Client,
    cache: Mutex<cache::TtlCache<Report>>,
    pub(crate) demo: bool,
}

impl Tailguard {
    pub fn new(rpc_url: String, coingecko_key: Option<String>, tier: coingecko::Tier) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(concat!("tailguard/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(15))
            .build()
            .expect("failed to build HTTP client");
        let cg = coingecko::Client::new(http.clone(), coingecko_key, tier);
        Self {
            http,
            rpc_url,
            cg,
            cache: Mutex::new(cache::TtlCache::new(Duration::from_secs(60), 1024)),
            demo: false,
        }
    }

    /// Serve canned example data instead of calling any API.
    pub fn with_demo(mut self, demo: bool) -> Self {
        self.demo = demo;
        self
    }

    pub fn info(&self) -> Info {
        Info {
            version: env!("CARGO_PKG_VERSION"),
            demo: self.demo,
            has_coingecko_key: self.cg.has_key(),
            rpc_is_public: self.rpc_url.contains("api.mainnet-beta.solana.com"),
        }
    }

    /// Cache verdicts for `ttl` (default 60s). A zero TTL disables caching.
    pub fn with_cache_ttl(mut self, ttl: Duration) -> Self {
        self.cache = Mutex::new(cache::TtlCache::new(ttl, 1024));
        self
    }

    pub async fn check(&self, mint: &str) -> Result<Report> {
        if !is_valid_address(mint) {
            bail!("'{mint}' does not look like a Solana mint address");
        }
        if self.demo {
            return Ok(demo::report(mint));
        }
        if let Some(hit) = self.cache.lock().unwrap().get_at(mint, Instant::now()) {
            return Ok(hit);
        }
        let report = self.check_uncached(mint).await?;
        self.cache
            .lock()
            .unwrap()
            .put_at(mint.to_string(), report.clone(), Instant::now());
        Ok(report)
    }

    async fn check_uncached(&self, mint: &str) -> Result<Report> {
        let (market, pools, mint_info, holders) = tokio::join!(
            self.cg.market_signals(mint),
            self.cg.pool_signals(mint),
            solana::mint_info(&self.http, &self.rpc_url, mint),
            solana::holder_stats(&self.http, &self.rpc_url, mint),
        );

        let mut s = Signals::default();
        match market {
            Ok(Some(m)) => {
                s.market_cap_usd = m.market_cap_usd;
                s.volume_24h_usd = m.volume_24h_usd;
                s.age_days = m.age_days;
                s.venues = Some(m.venues);
                s.change_24h_pct = m.change_24h_pct;
            }
            Ok(None) => eprintln!("note: mint is not listed on CoinGecko"),
            Err(e) => eprintln!("warn: coingecko: {e:#}"),
        }
        match pools {
            Ok(Some(p)) => {
                s.pool_liquidity_usd = Some(p.liquidity_usd);
                s.pool_count = Some(p.pool_count);
                s.newest_pool_age_hours = p.newest_pool_age_hours;
                // Long-tail tokens often lack a CoinGecko genesis date.
                if s.age_days.is_none() {
                    s.age_days = p.oldest_pool_age_days;
                }
            }
            Ok(None) => eprintln!("note: no on-chain pool data for this mint"),
            Err(e) => eprintln!("warn: pools: {e:#}"),
        }
        match mint_info {
            Ok(i) => {
                s.mint_authority_active = Some(i.mint_authority_active);
                s.freeze_authority_active = Some(i.freeze_authority_active);
            }
            Err(e) => eprintln!("warn: mint info: {e:#}"),
        }
        match holders {
            Ok(h) => {
                s.top10_holder_pct = Some(h.top10_pct);
                s.excluded_supply_pct = Some(h.excluded_pct);
            }
            Err(e) => eprintln!("warn: holders: {e:#}"),
        }

        let assessment = scoring::evaluate(&s);
        Ok(Report::new(mint, assessment, s))
    }
}

#[cfg(test)]
mod tests {
    use super::non_blank;

    #[test]
    fn blank_settings_count_as_unset() {
        assert_eq!(non_blank(None), None);
        assert_eq!(non_blank(Some("")), None);
        assert_eq!(non_blank(Some("   \n")), None);
    }

    #[test]
    fn real_values_are_trimmed() {
        assert_eq!(non_blank(Some("  abc123\n")).as_deref(), Some("abc123"));
    }
}
