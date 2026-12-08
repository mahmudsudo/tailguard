//! Tailguard: pre-trade safety check for long-tail Solana tokens.

pub mod backtest;
pub mod cache;
pub mod card;
pub mod coingecko;
pub mod demo;
pub mod doctor;
pub mod http;
pub mod init;
pub mod mcp;
pub mod ratelimit;
pub mod scoring;
pub mod server;
pub mod solana;
pub mod trade;
pub mod trend;
pub mod wallet;
pub mod watch;

use anyhow::{bail, Result};
use serde::Serialize;
use std::fmt;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub use scoring::{Assessment, Signals, Verdict};

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub mint: String,
    /// Ticker from CoinGecko, when the token is listed there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// One plain-language sentence summarising the verdict.
    pub headline: String,
    #[serde(flatten)]
    pub assessment: Assessment,
    pub signals: Signals,
    /// Data that couldn't be loaded, so the score may be less reliable.
    pub warnings: Vec<Warning>,
    /// How big a trade the deepest pool can absorb. Present when pool depth is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_guide: Option<trade::ExitGuide>,
    /// The cost of the specific trade the caller asked about (`?amount=`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade: Option<trade::TradeCheck>,
    /// Which provider call produced which signal, and whether it worked.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
    /// Attribution required wherever CoinGecko data is shown. Absent for demo data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_by: Option<&'static str>,
}

pub const ATTRIBUTION: &str = "Data by CoinGecko API";
pub const ATTRIBUTION_URL: &str = "https://www.coingecko.com/en/api";

impl Report {
    pub fn new(mint: &str, assessment: Assessment, signals: Signals) -> Self {
        Self {
            mint: mint.to_string(),
            symbol: None,
            headline: assessment.verdict.headline().to_string(),
            exit_guide: trade::exit_guide(&signals),
            assessment,
            signals,
            warnings: Vec::new(),
            trade: None,
            sources: Vec::new(),
            data_by: None,
        }
    }

    /// Re-scores this report for a planned trade of `trade_usd` (no network).
    pub fn with_trade(mut self, trade_usd: f64) -> Self {
        self.signals.trade_usd = Some(trade_usd);
        self.assessment = scoring::evaluate(&self.signals);
        self.headline = self.assessment.verdict.headline().to_string();
        self.trade = Some(trade::analyze(&self.signals, trade_usd));
        self
    }
}

/// Checks a user-supplied trade size.
pub fn validate_trade(usd: f64) -> Result<f64> {
    if !usd.is_finite() || usd <= 0.0 || usd > trade::MAX_TRADE_USD {
        bail!("the trade size must be a positive dollar amount");
    }
    Ok(usd)
}

/// One upstream data call: what it provides and whether it worked this time.
#[derive(Debug, Clone, Serialize)]
pub struct Source {
    pub id: &'static str,
    pub provider: &'static str,
    pub endpoint: &'static str,
    pub provides: &'static [&'static str],
    pub ok: bool,
}

/// `failed` holds the ids (matching `Warning::source`) of calls that did not work.
pub fn sources(failed: &[&str]) -> Vec<Source> {
    let ok = |id: &str| !failed.contains(&id);
    vec![
        Source {
            id: "market",
            provider: "CoinGecko API",
            endpoint: "GET /coins/solana/contract/{mint}",
            provides: &["Market cap", "24h volume", "Listing age", "Places it trades", "24h price change"],
            ok: ok("market"),
        },
        Source {
            id: "pools",
            provider: "CoinGecko API (onchain)",
            endpoint: "GET /onchain/networks/solana/tokens/{mint}/pools",
            provides: &["Pool liquidity and count", "Pool age", "1h price change", "Buy and sell share"],
            ok: ok("pools"),
        },
        Source {
            id: "mint",
            provider: "Solana RPC",
            endpoint: "getAccountInfo",
            provides: &["Mint authority", "Freeze authority"],
            ok: ok("mint"),
        },
        Source {
            id: "holders",
            provider: "Solana RPC",
            endpoint: "getTokenSupply, getTokenLargestAccounts, getMultipleAccounts",
            provides: &["Top 10 holders"],
            ok: ok("holders"),
        },
    ]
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

/// Replaces every `http(s)://...` in `s` with `<url>`. Provider URLs often
/// carry an API key in the path or query string, so anything that is logged or
/// sent to a browser goes through this first.
pub fn redact_urls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = ["https://", "http://"]
        .iter()
        .filter_map(|p| rest.find(p))
        .min()
    {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, ')' | '"' | '\'' | ',' | '>' | ']' | '}')
            })
            .unwrap_or(tail.len());
        out.push_str("<url>");
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn shorten(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let cut: String = s.chars().take(max_chars).collect();
    format!("{cut}…")
}

/// Something that couldn't be loaded, in words a visitor can act on.
#[derive(Debug, Clone, Serialize)]
pub struct Warning {
    pub source: &'static str,
    pub message: String,
    /// Technical detail with URLs removed, for whoever runs the server.
    pub detail: Option<String>,
}

impl Warning {
    pub fn note(source: &'static str, message: &str) -> Self {
        Self {
            source,
            message: message.to_string(),
            detail: None,
        }
    }

    pub fn from_error(source: &'static str, label: &str, e: &anyhow::Error) -> Self {
        let detail = redact_urls(&format!("{e:#}"));
        let lower = detail.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
        let reason = if has(&["429", "too many requests", "rate limit"]) {
            "rate limited by the provider"
        } else if has(&["401", "403", "unauthorized", "forbidden"]) {
            "access denied (check the API key or plan)"
        } else if has(&["timed out", "timeout"]) {
            "timed out"
        } else if has(&["error sending request", "connect", "dns error", "tunnel"]) {
            "could not connect to the provider"
        } else if has(&["rpc"]) && lower.contains(" error: ") {
            "the provider rejected the request"
        } else if has(&["server error", "500", "502", "503", "504"]) {
            "the provider had an error (try again shortly)"
        } else {
            "could not be loaded"
        };
        Self {
            source,
            message: format!("{label}: {reason}"),
            detail: Some(shorten(&detail, 240)),
        }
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
    history: Mutex<trend::History>,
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
            history: Mutex::new(trend::History::new(2048)),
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

    /// Like `check`, plus the cost of selling `trade_usd` worth of the token.
    pub async fn check_with_trade(&self, mint: &str, trade_usd: Option<f64>) -> Result<Report> {
        let trade_usd = trade_usd.map(validate_trade).transpose()?;
        let report = self.check(mint).await?;
        Ok(match trade_usd {
            Some(t) => report.with_trade(t),
            None => report,
        })
    }

    async fn check_uncached(&self, mint: &str) -> Result<Report> {
        let (market, pools, mint_info, holders) = tokio::join!(
            self.cg.market_signals(mint),
            self.cg.pool_signals(mint),
            solana::mint_info(&self.http, &self.rpc_url, mint),
            solana::holder_stats(&self.http, &self.rpc_url, mint),
        );

        let mut s = Signals::default();
        let mut warnings: Vec<Warning> = Vec::new();
        let mut symbol: Option<String> = None;
        let mut failed = |w: Warning| {
            eprintln!(
                "warn: {}: {}",
                w.source,
                w.detail.as_deref().unwrap_or(&w.message)
            );
            warnings.push(w);
        };
        match market {
            Ok(Some(m)) => {
                symbol = m.symbol.clone();
                s.market_cap_usd = m.market_cap_usd;
                s.volume_24h_usd = m.volume_24h_usd;
                s.age_days = m.age_days;
                s.venues = Some(m.venues);
                s.change_24h_pct = m.change_24h_pct;
            }
            Ok(None) => failed(Warning::note(
                "market",
                "Not listed on CoinGecko, so market data is unavailable.",
            )),
            Err(e) => failed(Warning::from_error("market", "Market data", &e)),
        }
        match pools {
            Ok(Some(p)) => {
                s.pool_liquidity_usd = Some(p.liquidity_usd);
                s.pool_count = Some(p.pool_count);
                s.newest_pool_age_hours = p.newest_pool_age_hours;
                s.top_pool_liquidity_usd = p.top_pool_liquidity_usd;
                s.price_change_1h_pct = p.price_change_1h_pct;
                s.sell_ratio_24h = p.sell_ratio_24h;
                s.trades_24h = p.trades_24h;
                let now = chrono::Utc::now().timestamp();
                if let Some(c) = self.history.lock().unwrap().record(mint, now, p.liquidity_usd) {
                    s.liquidity_change_pct = Some(c.pct);
                    s.liquidity_change_mins = Some(c.minutes);
                }
                // Long-tail tokens often lack a CoinGecko genesis date. The
                // oldest pool is only a lower bound on the token's age.
                if s.age_days.is_none() && p.oldest_pool_age_days.is_some() {
                    s.age_days = p.oldest_pool_age_days;
                    s.age_is_lower_bound = true;
                }
            }
            Ok(None) => failed(Warning::note(
                "pools",
                "No DEX pool data was found for this token.",
            )),
            Err(e) => failed(Warning::from_error("pools", "DEX pool data", &e)),
        }
        match mint_info {
            Ok(i) => {
                s.mint_authority_active = Some(i.mint_authority_active);
                s.freeze_authority_active = Some(i.freeze_authority_active);
            }
            Err(e) => failed(Warning::from_error("mint", "Token settings (mint and freeze)", &e)),
        }
        match holders {
            Ok(h) => {
                s.top10_holder_pct = Some(h.top10_pct);
                s.excluded_supply_pct = Some(h.excluded_pct);
            }
            Err(e) => failed(Warning::from_error("holders", "Holder data", &e)),
        }

        let assessment = scoring::evaluate(&s);
        let mut report = Report::new(mint, assessment, s);
        report.sources = sources(&warnings.iter().map(|w| w.source).collect::<Vec<_>>());
        report.warnings = warnings;
        report.data_by = Some(ATTRIBUTION);
        report.symbol = symbol;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::{non_blank, redact_urls, sources, validate_trade, Warning};

    #[test]
    fn sources_mark_failed_calls() {
        let s = sources(&["holders"]);
        assert_eq!(s.len(), 4);
        assert!(s.iter().find(|x| x.id == "market").unwrap().ok);
        assert!(!s.iter().find(|x| x.id == "holders").unwrap().ok);
        assert!(s.iter().all(|x| !x.provides.is_empty() && !x.endpoint.is_empty()));
    }

    #[test]
    fn trade_sizes_are_validated() {
        assert_eq!(validate_trade(250.0).unwrap(), 250.0);
        for bad in [0.0, -5.0, f64::NAN, f64::INFINITY, 1e15] {
            assert!(validate_trade(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn urls_and_their_keys_are_removed() {
        let msg = "error sending request for url (https://rpc.example/v1?api-key=SECRET123): boom";
        let out = redact_urls(msg);
        assert!(!out.contains("SECRET123"));
        assert_eq!(out, "error sending request for url (<url>): boom");
        assert_eq!(redact_urls("a http://x.y/z?k=1 b https://q.r"), "a <url> b <url>");
        assert_eq!(redact_urls("no links here"), "no links here");
    }

    #[test]
    fn warnings_explain_the_cause_without_leaking_urls() {
        let e = anyhow::anyhow!("HTTP status client error (429 Too Many Requests) for url (https://rpc.example/?api-key=SECRET123)");
        let w = Warning::from_error("holders", "Holder data", &e);
        assert_eq!(w.message, "Holder data: rate limited by the provider");
        let detail = w.detail.unwrap();
        assert!(detail.contains("429") && !detail.contains("SECRET123"));

        let e = anyhow::anyhow!("rpc getTokenLargestAccounts error: {{\"code\":-32010,\"message\":\"too many accounts\"}}");
        let w = Warning::from_error("holders", "Holder data", &e);
        assert_eq!(w.message, "Holder data: the provider rejected the request");
        assert!(w.detail.unwrap().contains("too many accounts"));
    }

    #[test]
    fn connection_and_server_failures_are_named_correctly() {
        let e = anyhow::anyhow!("rpc getTokenSupply request failed: error sending request: client error (Connect): dns error");
        assert_eq!(
            Warning::from_error("holders", "Holder data", &e).message,
            "Holder data: could not connect to the provider"
        );
        let e = anyhow::anyhow!("HTTP status server error (503 Service Unavailable)");
        assert_eq!(
            Warning::from_error("market", "Market data", &e).message,
            "Market data: the provider had an error (try again shortly)"
        );
        let e = anyhow::anyhow!("HTTP status client error (403 Forbidden)");
        assert_eq!(
            Warning::from_error("pools", "DEX pool data", &e).message,
            "DEX pool data: access denied (check the API key or plan)"
        );
    }

    #[test]
    fn long_details_are_shortened() {
        let e = anyhow::anyhow!("x".repeat(1000));
        let w = Warning::from_error("market", "Market data", &e);
        assert!(w.detail.unwrap().chars().count() <= 241);
    }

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
