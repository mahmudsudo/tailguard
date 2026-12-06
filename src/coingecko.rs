//! CoinGecko client: market data, DEX-pool data and token prices for Solana.

use crate::http::send_with_retry;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Public,
    Demo,
    Pro,
}

impl Tier {
    pub fn parse(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "demo" => Tier::Demo,
            "public" => Tier::Public,
            _ => Tier::Pro,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MarketSignals {
    pub market_cap_usd: Option<f64>,
    pub volume_24h_usd: Option<f64>,
    pub age_days: Option<i64>,
    pub venues: usize,
    pub change_24h_pct: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PoolSignals {
    /// Sum of reserves (USD) across the token's top DEX pools.
    pub liquidity_usd: f64,
    pub pool_count: usize,
    pub oldest_pool_age_days: Option<i64>,
    pub newest_pool_age_hours: Option<i64>,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: &'static str,
    key: Option<(&'static str, String)>,
}

impl Client {
    pub fn new(http: reqwest::Client, api_key: Option<String>, tier: Tier) -> Self {
        let (base, header) = match (api_key.is_some(), tier) {
            (true, Tier::Pro) => ("https://pro-api.coingecko.com/api/v3", "x-cg-pro-api-key"),
            (true, Tier::Demo) => ("https://api.coingecko.com/api/v3", "x-cg-demo-api-key"),
            _ => ("https://api.coingecko.com/api/v3", ""),
        };
        let key = api_key.filter(|_| !header.is_empty()).map(|k| (header, k));
        Self { http, base, key }
    }

    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// Cheap reachability / key check.
    pub async fn ping(&self) -> Result<()> {
        send_with_retry(|| self.get("/ping"))
            .await
            .context("could not reach CoinGecko")?
            .error_for_status()
            .context("CoinGecko rejected the request")?;
        Ok(())
    }

    fn get(&self, path: &str) -> reqwest::RequestBuilder {
        let mut req = self.http.get(format!("{}{}", self.base, path));
        if let Some((name, value)) = &self.key {
            req = req.header(*name, value);
        }
        req
    }

    /// Returns `Ok(None)` when CoinGecko has no listing for this mint.
    pub async fn market_signals(&self, mint: &str) -> Result<Option<MarketSignals>> {
        let path = format!("/coins/solana/contract/{mint}");
        let resp = send_with_retry(|| self.get(&path))
            .await
            .context("coingecko request failed")?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let coin: CoinResponse = resp
            .error_for_status()
            .context("coingecko returned an error")?
            .json()
            .await
            .context("unexpected coingecko response shape")?;

        let md = coin.market_data.unwrap_or_default();
        let age_days = coin
            .genesis_date
            .as_deref()
            .and_then(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .map(|d| (Utc::now().date_naive() - d).num_days());
        let venues = coin
            .tickers
            .unwrap_or_default()
            .iter()
            .map(|t| t.market.identifier.clone())
            .collect::<HashSet<_>>()
            .len();

        Ok(Some(MarketSignals {
            market_cap_usd: md.market_cap.and_then(|m| m.get("usd").copied()),
            volume_24h_usd: md.total_volume.and_then(|m| m.get("usd").copied()),
            age_days,
            venues,
            change_24h_pct: md.price_change_percentage_24h,
        }))
    }

    /// DEX pool data from CoinGecko's on-chain endpoints.
    /// Returns `Ok(None)` when the token is not indexed (HTTP 404).
    pub async fn pool_signals(&self, mint: &str) -> Result<Option<PoolSignals>> {
        let path = format!("/onchain/networks/solana/tokens/{mint}/pools");
        let resp = send_with_retry(|| self.get(&path))
            .await
            .context("coingecko pools request failed")?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let body = resp
            .error_for_status()
            .context("coingecko pools returned an error")?
            .text()
            .await?;
        parse_pools(&body, Utc::now()).map(Some)
    }

    /// USD prices for many mints. Keys of the result are lowercased mints.
    pub async fn token_prices(&self, mints: &[String]) -> Result<HashMap<String, f64>> {
        let mut out = HashMap::new();
        for chunk in mints.chunks(50) {
            let joined = chunk.join(",");
            let resp = send_with_retry(|| {
                self.get("/simple/token_price/solana").query(&[
                    ("contract_addresses", joined.as_str()),
                    ("vs_currencies", "usd"),
                ])
            })
            .await
            .context("coingecko price request failed")?;
            let body: HashMap<String, HashMap<String, f64>> = resp
                .error_for_status()
                .context("coingecko price lookup failed")?
                .json()
                .await
                .context("unexpected price response shape")?;
            for (mint, prices) in body {
                if let Some(p) = prices.get("usd") {
                    out.insert(mint.to_lowercase(), *p);
                }
            }
        }
        Ok(out)
    }
}

pub fn parse_pools(body: &str, now: DateTime<Utc>) -> Result<PoolSignals> {
    let parsed: PoolsResponse =
        serde_json::from_str(body).context("unexpected pools response shape")?;
    let mut liquidity = 0.0;
    let mut created: Vec<DateTime<Utc>> = Vec::new();
    for pool in &parsed.data {
        if let Some(r) = pool
            .attributes
            .reserve_in_usd
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok())
        {
            liquidity += r;
        }
        if let Some(c) = pool
            .attributes
            .pool_created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            created.push(c.with_timezone(&Utc));
        }
    }
    Ok(PoolSignals {
        liquidity_usd: liquidity,
        pool_count: parsed.data.len(),
        oldest_pool_age_days: created.iter().min().map(|c| (now - *c).num_days()),
        newest_pool_age_hours: created.iter().max().map(|c| (now - *c).num_hours()),
    })
}

#[derive(Debug, Deserialize)]
struct CoinResponse {
    genesis_date: Option<String>,
    market_data: Option<MarketData>,
    tickers: Option<Vec<Ticker>>,
}

#[derive(Debug, Default, Deserialize)]
struct MarketData {
    market_cap: Option<HashMap<String, f64>>,
    total_volume: Option<HashMap<String, f64>>,
    price_change_percentage_24h: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct Ticker {
    market: TickerMarket,
}

#[derive(Debug, Deserialize)]
struct TickerMarket {
    identifier: String,
}

#[derive(Debug, Deserialize)]
struct PoolsResponse {
    #[serde(default)]
    data: Vec<PoolItem>,
}

#[derive(Debug, Deserialize)]
struct PoolItem {
    attributes: PoolAttrs,
}

#[derive(Debug, Deserialize)]
struct PoolAttrs {
    reserve_in_usd: Option<String>,
    pool_created_at: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const POOLS: &str = r#"{
      "data": [
        {"attributes": {"reserve_in_usd": "1500000.5", "pool_created_at": "2024-01-05T10:00:00Z"}},
        {"attributes": {"reserve_in_usd": "250000", "pool_created_at": "2024-06-01T00:00:00Z"}},
        {"attributes": {"reserve_in_usd": null, "pool_created_at": "2024-06-10T12:00:00Z"}}
      ]
    }"#;

    #[test]
    fn parses_pool_fixture() {
        let now = DateTime::parse_from_rfc3339("2024-06-11T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let p = parse_pools(POOLS, now).unwrap();
        assert_eq!(p.pool_count, 3);
        assert!((p.liquidity_usd - 1_750_000.5).abs() < 1e-6);
        assert_eq!(p.oldest_pool_age_days, Some(158));
        assert_eq!(p.newest_pool_age_hours, Some(24));
    }

    #[test]
    fn empty_data_means_zero_pools() {
        let p = parse_pools(r#"{"data": []}"#, Utc::now()).unwrap();
        assert_eq!(p.pool_count, 0);
        assert_eq!(p.liquidity_usd, 0.0);
        assert_eq!(p.oldest_pool_age_days, None);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_pools("not json", Utc::now()).is_err());
    }
}
