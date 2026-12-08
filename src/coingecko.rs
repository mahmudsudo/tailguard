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
    pub symbol: Option<String>,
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
    /// Reserves (USD) of the deepest pool.
    pub top_pool_liquidity_usd: Option<f64>,
    /// 1h price change in the deepest pool, in this token's terms.
    pub price_change_1h_pct: Option<f64>,
    /// Sells as a share (0 to 1) of all trades in the last 24h, across pools.
    pub sell_ratio_24h: Option<f64>,
    pub trades_24h: Option<u64>,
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
            .map_err(reqwest::Error::without_url)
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
            .map_err(reqwest::Error::without_url)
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
            symbol: coin.symbol.filter(|x| !x.trim().is_empty()),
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
            .map_err(reqwest::Error::without_url)
            .context("coingecko pools returned an error")?
            .text()
            .await?;
        parse_pools(&body, Utc::now(), mint).map(Some)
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
            .map_err(reqwest::Error::without_url)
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

/// Which side of a pool the token is on. Price change and buy/sell counts are
/// reported for the base token, so they are flipped for quote-side tokens.
#[derive(Clone, Copy, PartialEq)]
enum Side {
    Base,
    Quote,
    Unknown,
}

fn side_of(pool: &PoolItem, mint: &str) -> Side {
    let id_matches = |rel: &Option<Relation>| {
        rel.as_ref()
            .and_then(|r| r.data.as_ref())
            .map_or(false, |d| d.id.ends_with(&format!("_{mint}")) || d.id == mint)
    };
    let rels = pool.relationships.as_ref();
    if id_matches(&rels.and_then(|r| r.base_token.clone())) {
        Side::Base
    } else if id_matches(&rels.and_then(|r| r.quote_token.clone())) {
        Side::Quote
    } else {
        Side::Unknown
    }
}

/// CoinGecko sends some numbers as JSON strings and some as numbers.
fn num(v: Option<&serde_json::Value>) -> Option<f64> {
    match v? {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub fn parse_pools(body: &str, now: DateTime<Utc>, mint: &str) -> Result<PoolSignals> {
    let parsed: PoolsResponse =
        serde_json::from_str(body).context("unexpected pools response shape")?;
    let mut liquidity = 0.0;
    let mut created: Vec<DateTime<Utc>> = Vec::new();
    let mut top: Option<(f64, &PoolItem)> = None;
    let (mut buys, mut sells) = (0.0_f64, 0.0_f64);
    for pool in &parsed.data {
        let reserve = pool
            .attributes
            .reserve_in_usd
            .as_deref()
            .and_then(|s| s.parse::<f64>().ok());
        if let Some(r) = reserve {
            liquidity += r;
            if top.map_or(true, |(best, _)| r > best) {
                top = Some((r, pool));
            }
        }
        if let Some(c) = pool
            .attributes
            .pool_created_at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            created.push(c.with_timezone(&Utc));
        }
        let h24 = pool.attributes.transactions.as_ref().and_then(|t| t.get("h24"));
        if let (Some(b), Some(sl)) = (num(h24.and_then(|t| t.get("buys"))), num(h24.and_then(|t| t.get("sells")))) {
            match side_of(pool, mint) {
                Side::Base => {
                    buys += b;
                    sells += sl;
                }
                // Buying the base token with this one is a sale of this one.
                Side::Quote => {
                    buys += sl;
                    sells += b;
                }
                Side::Unknown => {}
            }
        }
    }
    let price_change_1h_pct = top.and_then(|(_, pool)| {
        let c = num(pool.attributes.price_change_percentage.as_ref().and_then(|p| p.get("h1")))?;
        match side_of(pool, mint) {
            Side::Base => Some(c),
            // The quote token moves opposite to the base: 1/(1+c) - 1.
            Side::Quote if c > -100.0 => Some(((1.0 / (1.0 + c / 100.0)) - 1.0) * 100.0),
            _ => None,
        }
    });
    let trades = buys + sells;
    Ok(PoolSignals {
        liquidity_usd: liquidity,
        pool_count: parsed.data.len(),
        oldest_pool_age_days: created.iter().min().map(|c| (now - *c).num_days()),
        newest_pool_age_hours: created.iter().max().map(|c| (now - *c).num_hours()),
        top_pool_liquidity_usd: top.map(|(r, _)| r),
        price_change_1h_pct,
        sell_ratio_24h: (trades > 0.0).then(|| sells / trades),
        trades_24h: (trades > 0.0).then(|| trades as u64),
    })
}

#[derive(Debug, Deserialize)]
struct CoinResponse {
    symbol: Option<String>,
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
    relationships: Option<PoolRelations>,
}

#[derive(Debug, Deserialize)]
struct PoolRelations {
    base_token: Option<Relation>,
    quote_token: Option<Relation>,
}

#[derive(Debug, Clone, Deserialize)]
struct Relation {
    data: Option<RelationData>,
}

#[derive(Debug, Clone, Deserialize)]
struct RelationData {
    id: String,
}

#[derive(Debug, Deserialize)]
struct PoolAttrs {
    reserve_in_usd: Option<String>,
    pool_created_at: Option<String>,
    /// {"m5": .., "h1": .., "h6": .., "h24": ..}
    price_change_percentage: Option<serde_json::Value>,
    /// {"h24": {"buys": n, "sells": n, ...}, ...}
    transactions: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINT: &str = "TokenMint1111111111111111111111111111111111";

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
        let p = parse_pools(POOLS, now, MINT).unwrap();
        assert_eq!(p.pool_count, 3);
        assert!((p.liquidity_usd - 1_750_000.5).abs() < 1e-6);
        assert_eq!(p.oldest_pool_age_days, Some(158));
        assert_eq!(p.newest_pool_age_hours, Some(24));
        assert_eq!(p.top_pool_liquidity_usd, Some(1_500_000.5));
        // No trend fields in this fixture, so there is nothing to report.
        assert_eq!(p.price_change_1h_pct, None);
        assert_eq!(p.sell_ratio_24h, None);
    }

    fn trend_fixture() -> String {
        format!(
            r#"{{"data": [
          {{"attributes": {{"reserve_in_usd": "900000", "pool_created_at": "2024-01-05T10:00:00Z",
             "price_change_percentage": {{"h1": "-12.5", "h24": "3"}},
             "transactions": {{"h24": {{"buys": 300, "sells": 100}}}}}},
            "relationships": {{"base_token": {{"data": {{"id": "solana_{MINT}"}}}},
                               "quote_token": {{"data": {{"id": "solana_So11111111111111111111111111111111111111112"}}}}}}}},
          {{"attributes": {{"reserve_in_usd": "100000", "pool_created_at": "2024-02-05T10:00:00Z",
             "price_change_percentage": {{"h1": 5}},
             "transactions": {{"h24": {{"buys": 20, "sells": 80}}}}}},
            "relationships": {{"base_token": {{"data": {{"id": "solana_Other"}}}},
                               "quote_token": {{"data": {{"id": "solana_{MINT}"}}}}}}}}
        ]}}"#
        )
    }

    #[test]
    fn trend_fields_come_from_the_right_side_of_each_pool() {
        let p = parse_pools(&trend_fixture(), Utc::now(), MINT).unwrap();
        // Deepest pool has the token as base: price change taken as-is.
        assert_eq!(p.price_change_1h_pct, Some(-12.5));
        // Pool 1: 300 buys / 100 sells. Pool 2 has the token as quote, so its
        // 20 "buys" of the other token are 20 sells of ours, and 80 sells are 80 buys.
        // Totals: buys 300 + 80 = 380, sells 100 + 20 = 120.
        assert_eq!(p.trades_24h, Some(500));
        assert!((p.sell_ratio_24h.unwrap() - 0.24).abs() < 1e-9);
    }

    #[test]
    fn quote_side_price_change_is_inverted() {
        let body = format!(
            r#"{{"data": [{{"attributes": {{"reserve_in_usd": "10", "price_change_percentage": {{"h1": "100"}}}},
              "relationships": {{"base_token": {{"data": {{"id": "solana_Other"}}}},
                                 "quote_token": {{"data": {{"id": "solana_{MINT}"}}}}}}}}]}}"#
        );
        let p = parse_pools(&body, Utc::now(), MINT).unwrap();
        // The other token doubled against ours, so ours halved.
        assert!((p.price_change_1h_pct.unwrap() - -50.0).abs() < 1e-9);
    }

    #[test]
    fn unknown_side_gives_no_trend_instead_of_a_guess() {
        let body = r#"{"data": [{"attributes": {"reserve_in_usd": "10",
              "price_change_percentage": {"h1": "-40"},
              "transactions": {"h24": {"buys": 1, "sells": 99}}}}]}"#;
        let p = parse_pools(body, Utc::now(), MINT).unwrap();
        assert_eq!(p.price_change_1h_pct, None);
        assert_eq!(p.sell_ratio_24h, None);
    }

    #[test]
    fn empty_data_means_zero_pools() {
        let p = parse_pools(r#"{"data": []}"#, Utc::now(), MINT).unwrap();
        assert_eq!(p.pool_count, 0);
        assert_eq!(p.liquidity_usd, 0.0);
        assert_eq!(p.oldest_pool_age_days, None);
        assert_eq!(p.top_pool_liquidity_usd, None);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_pools("not json", Utc::now(), MINT).is_err());
    }
}
