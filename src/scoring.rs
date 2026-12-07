//! Pure scoring logic: signals in, verdict out. No I/O, easy to test.

use crate::trade;
use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Signals {
    pub market_cap_usd: Option<f64>,
    pub volume_24h_usd: Option<f64>,
    pub age_days: Option<i64>,
    /// True when `age_days` came from the oldest DEX pool, so the token is at
    /// least this old (and probably older).
    #[serde(default)]
    pub age_is_lower_bound: bool,
    pub venues: Option<usize>,
    pub change_24h_pct: Option<f64>,
    pub mint_authority_active: Option<bool>,
    pub freeze_authority_active: Option<bool>,
    /// Top-10 holders' share of supply, excluding burn/PDA-owned accounts.
    pub top10_holder_pct: Option<f64>,
    /// Share of supply in excluded accounts (informational, not scored).
    pub excluded_supply_pct: Option<f64>,
    pub pool_liquidity_usd: Option<f64>,
    pub pool_count: Option<usize>,
    pub newest_pool_age_hours: Option<i64>,
    /// Reserves (USD) of the single deepest pool; used for trade-size maths.
    pub top_pool_liquidity_usd: Option<f64>,
    /// Price change over the last hour in the deepest pool.
    pub price_change_1h_pct: Option<f64>,
    /// Share (0 to 1) of the last 24h's trades that were sells.
    pub sell_ratio_24h: Option<f64>,
    pub trades_24h: Option<u64>,
    /// Change in pool liquidity since Tailguard last looked, and how long ago.
    pub liquidity_change_pct: Option<f64>,
    pub liquidity_change_mins: Option<i64>,
    /// A trade the user is planning, in USD (not fetched; supplied by the caller).
    pub trade_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Go,
    Caution,
    NoGo,
}

impl fmt::Display for Verdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Verdict::Go => "GO",
            Verdict::Caution => "CAUTION",
            Verdict::NoGo => "NO-GO",
        })
    }
}

impl Verdict {
    /// One-sentence plain-language summary for non-technical users.
    pub fn headline(&self) -> &'static str {
        match self {
            Verdict::Go => "No major red flags found. Still do your own research.",
            Verdict::Caution => "Some warning signs. Take a closer look before trading.",
            Verdict::NoGo => "Serious red flags. Avoid unless you know exactly what you're doing.",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Reason {
    pub penalty: u8,
    pub message: String,
    /// One plain-language sentence explaining why this matters.
    pub help: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Assessment {
    pub verdict: Verdict,
    pub score: u8,
    pub reasons: Vec<Reason>,
}

/// Large, widely traded assets (stablecoins, wrapped majors) keep mint/freeze
/// authority with a known issuer; that is not a rug-pull signal for them.
fn is_established(s: &Signals) -> bool {
    matches!(s.market_cap_usd, Some(m) if m >= 500_000_000.0)
        && matches!(s.venues, Some(v) if v >= 10)
}

/// "in the last 3h", "in the last 40 min", or "since the last check".
fn fmt_mins(mins: Option<i64>) -> String {
    match mins {
        Some(m) if m >= 120 => format!("in the last {}h", m / 60),
        Some(m) if m >= 1 => format!("in the last {m} min"),
        _ => "since the last check".to_string(),
    }
}

pub fn evaluate(s: &Signals) -> Assessment {
    let mut reasons: Vec<Reason> = Vec::new();
    let mut add = |penalty: u8, message: &str, help: &str| {
        reasons.push(Reason {
            penalty,
            message: message.to_string(),
            help: help.to_string(),
        })
    };

    match s.volume_24h_usd {
        None => add(15, "24h volume unknown", "We couldn't find trading volume, so it's hard to tell whether anyone is really buying and selling."),
        Some(v) if v < 1_000.0 => add(40, "24h volume under $1k", "Almost nobody is trading this token. You may not be able to sell when you want to."),
        Some(v) if v < 50_000.0 => add(20, "24h volume under $50k", "Trading is thin, so larger orders can move the price a lot."),
        _ => {}
    }

    if let (Some(v), Some(m)) = (s.volume_24h_usd, s.market_cap_usd) {
        if m > 0.0 && v / m > 2.0 {
            add(15, "24h volume is over 2x market cap", "Trading far above the token's total value can mean fake 'wash' trading to look popular.");
        }
    }

    match s.age_days {
        Some(d) if d < 7 => add(20, "listed less than 7 days ago", "Brand-new tokens are where most rug pulls happen."),
        Some(d) if d < 30 => add(10, "listed less than 30 days ago", "Still very young, so there is little track record."),
        _ => {}
    }

    if matches!(s.venues, Some(n) if n <= 1) {
        add(10, "traded on one venue or fewer", "There is only one place to trade it. If that venue has trouble, you're stuck.");
    }

    if matches!(s.change_24h_pct, Some(c) if c.abs() > 50.0) {
        add(15, "price moved more than 50% in 24h", "Huge one-day swings make it very easy to buy or sell at a bad moment.");
    }

    let established = is_established(s);
    match s.mint_authority_active {
        None => add(15, "mint authority status unknown", "We couldn't read the token's on-chain settings."),
        Some(true) if established => add(5, "mint authority active (issuer-controlled, established asset)", "The issuer can create more tokens. That's normal for large, regulated stablecoins."),
        Some(true) => add(20, "mint authority still active (supply can be inflated)", "The creator can print unlimited new tokens, which would crash the price."),
        Some(false) => {}
    }

    match s.freeze_authority_active {
        Some(true) if established => add(5, "freeze authority active (issuer-controlled, established asset)", "The issuer can freeze accounts. That's normal for large stablecoins."),
        Some(true) => add(15, "freeze authority active (accounts can be frozen)", "The creator can freeze your tokens so you can't sell them."),
        _ => {}
    }

    match s.top10_holder_pct {
        None => add(10, "holder concentration unknown", "We couldn't check who owns the supply."),
        Some(p) if p > 80.0 => add(25, "top 10 holders control over 80% of supply", "A handful of wallets own almost everything. If they sell, the price collapses."),
        Some(p) if p > 50.0 => add(10, "top 10 holders control over 50% of supply", "A small group owns more than half the supply, which is a risk if they sell."),
        _ => {}
    }

    if s.pool_count == Some(0) {
        add(30, "no DEX pools found", "We found no place to swap this token. You may not be able to sell it.");
    } else {
        match s.pool_liquidity_usd {
            None => add(10, "DEX pool liquidity unknown", "We couldn't measure how much money backs the trading pools."),
            Some(l) if l < 10_000.0 => add(30, "DEX liquidity under $10k", "Very little money sits in the trading pools. Even a small sale can crash the price."),
            Some(l) if l < 100_000.0 => add(10, "DEX liquidity under $100k", "The pools are shallow, so bigger trades will move the price noticeably."),
            _ => {}
        }
    }

    // Established assets and tokens with deep, many-pool liquidity add pools
    // all the time; only flag a new pool when liquidity is thin or unknown.
    let deep = matches!(s.pool_liquidity_usd, Some(l) if l >= 500_000.0)
        && matches!(s.pool_count, Some(n) if n >= 10);
    if !established && !deep && matches!(s.newest_pool_age_hours, Some(h) if h < 24) {
        add(10, "a new pool was created in the last 24h", "A new trading pool appeared in the last day. Liquidity is moving, which deserves a closer look.");
    }

    // Trend signals: what the market is doing right now.
    if let (Some(r), Some(n)) = (s.sell_ratio_24h, s.trades_24h) {
        if n >= 50 && r > 0.75 {
            add(
                10,
                &format!("{:.0}% of trades in the last 24h were sells", r * 100.0),
                "Far more people are selling than buying, which often comes before a price drop.",
            );
        }
    }
    if let Some(c) = s.price_change_1h_pct {
        if c <= -20.0 {
            add(
                10,
                &format!("price fell {:.0}% in the last hour", c.abs()),
                "A sharp drop in the last hour can mean holders are rushing out.",
            );
        }
    }
    if let Some(c) = s.liquidity_change_pct {
        let when = fmt_mins(s.liquidity_change_mins);
        if c <= -50.0 {
            add(
                30,
                &format!("pool liquidity fell {:.0}% {when}", c.abs()),
                "Money is leaving the trading pools fast. Pulled liquidity is how many rug pulls happen.",
            );
        } else if c <= -25.0 {
            add(
                15,
                &format!("pool liquidity fell {:.0}% {when}", c.abs()),
                "A big chunk of the money in the pools has left recently, so selling may get harder.",
            );
        }
    }

    // The trade the user plans to make, against the deepest pool.
    if let (Some(t), Some(liq)) = (s.trade_usd, trade::depth(s)) {
        let slip = trade::slippage_pct(t, liq);
        if slip >= 10.0 {
            add(
                25,
                &format!("your trade would move the price about {slip:.0}%"),
                "The pool is too shallow for a trade this size. You would lose a large share of it to price impact.",
            );
        } else if slip >= 3.0 {
            add(
                10,
                &format!("your trade would move the price about {slip:.1}%"),
                "A trade this size will push the price against you noticeably. Consider splitting it up.",
            );
        }
    }

    let total: u32 = reasons.iter().map(|r| r.penalty as u32).sum();
    let score = 100u32.saturating_sub(total) as u8;
    let verdict = match score {
        70..=100 => Verdict::Go,
        40..=69 => Verdict::Caution,
        _ => Verdict::NoGo,
    };

    Assessment {
        verdict,
        score,
        reasons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Signals {
        Signals {
            market_cap_usd: Some(50_000_000.0),
            volume_24h_usd: Some(5_000_000.0),
            age_days: Some(400),
            venues: Some(12),
            change_24h_pct: Some(3.0),
            mint_authority_active: Some(false),
            freeze_authority_active: Some(false),
            top10_holder_pct: Some(25.0),
            excluded_supply_pct: Some(30.0),
            pool_liquidity_usd: Some(5_000_000.0),
            pool_count: Some(8),
            newest_pool_age_hours: Some(2_000),
            age_is_lower_bound: false,
            ..Default::default()
        }
    }

    #[test]
    fn every_reason_has_plain_language_help() {
        let a = evaluate(&Signals::default());
        assert!(!a.reasons.is_empty());
        assert!(a.reasons.iter().all(|r| r.help.len() > 20));
    }

    #[test]
    fn headlines_differ_per_verdict() {
        let h: std::collections::HashSet<_> = [Verdict::Go, Verdict::Caution, Verdict::NoGo]
            .iter()
            .map(|v| v.headline())
            .collect();
        assert_eq!(h.len(), 3);
    }

    #[test]
    fn healthy_token_is_go() {
        let a = evaluate(&healthy());
        assert_eq!(a.verdict, Verdict::Go);
        assert_eq!(a.score, 100);
        assert!(a.reasons.is_empty());
    }

    #[test]
    fn dead_concentrated_token_is_no_go() {
        let s = Signals {
            volume_24h_usd: Some(200.0),
            age_days: Some(2),
            venues: Some(1),
            mint_authority_active: Some(true),
            top10_holder_pct: Some(92.0),
            ..healthy()
        };
        assert_eq!(evaluate(&s).verdict, Verdict::NoGo);
    }

    #[test]
    fn unknown_data_is_never_go() {
        assert_eq!(evaluate(&Signals::default()).verdict, Verdict::Caution);
    }

    #[test]
    fn score_never_underflows() {
        let s = Signals {
            market_cap_usd: Some(1.0),
            volume_24h_usd: Some(10.0),
            age_days: Some(0),
            venues: Some(0),
            change_24h_pct: Some(-90.0),
            mint_authority_active: Some(true),
            freeze_authority_active: Some(true),
            top10_holder_pct: Some(99.0),
            excluded_supply_pct: None,
            pool_liquidity_usd: Some(10.0),
            pool_count: Some(1),
            newest_pool_age_hours: Some(1),
            age_is_lower_bound: false,
            ..Default::default()
        };
        assert_eq!(evaluate(&s).score, 0);
    }

    #[test]
    fn thin_pool_liquidity_is_penalised() {
        let s = Signals {
            pool_liquidity_usd: Some(5_000.0),
            ..healthy()
        };
        let a = evaluate(&s);
        assert_eq!(a.score, 70);
        assert!(a.reasons.iter().any(|r| r.message.contains("under $10k")));
    }

    #[test]
    fn no_pools_is_penalised_once() {
        let s = Signals {
            pool_count: Some(0),
            pool_liquidity_usd: Some(0.0),
            ..healthy()
        };
        let a = evaluate(&s);
        assert_eq!(a.reasons.len(), 1);
        assert_eq!(a.score, 70);
    }

    #[test]
    fn established_asset_with_issuer_authorities_is_go() {
        let s = Signals {
            market_cap_usd: Some(8_000_000_000.0),
            mint_authority_active: Some(true),
            freeze_authority_active: Some(true),
            ..healthy()
        };
        let a = evaluate(&s);
        assert_eq!(a.verdict, Verdict::Go);
        assert_eq!(a.score, 90);
    }

    #[test]
    fn new_pool_is_ignored_for_established_assets_only() {
        let big = Signals {
            market_cap_usd: Some(8_000_000_000.0),
            newest_pool_age_hours: Some(3),
            age_is_lower_bound: false,
            ..healthy()
        };
        assert_eq!(evaluate(&big).score, 100);
        let small = Signals {
            newest_pool_age_hours: Some(3),
            age_is_lower_bound: false,
            ..healthy()
        };
        assert_eq!(evaluate(&small).score, 90);
    }

    #[test]
    fn new_pool_is_ignored_for_deep_many_pool_tokens() {
        // Mid-cap, not "established", but liquidity is deep across many pools.
        let deep = Signals {
            market_cap_usd: Some(165_000_000.0),
            pool_liquidity_usd: Some(725_000.0),
            pool_count: Some(20),
            newest_pool_age_hours: Some(4),
            ..healthy()
        };
        assert_eq!(evaluate(&deep).score, 100);
        // Same liquidity in only 3 pools still counts as thin.
        let few = Signals {
            pool_count: Some(3),
            ..deep.clone()
        };
        assert_eq!(evaluate(&few).score, 90);
        // Many pools but shallow money is still flagged.
        let shallow = Signals {
            pool_liquidity_usd: Some(60_000.0),
            ..deep
        };
        assert!(evaluate(&shallow).reasons.iter().any(|r| r.message.contains("new pool")));
    }

    #[test]
    fn small_token_with_authorities_is_not_waived() {
        let s = Signals {
            mint_authority_active: Some(true),
            freeze_authority_active: Some(true),
            ..healthy()
        };
        assert_eq!(evaluate(&s).score, 65);
    }

    #[test]
    fn sell_pressure_needs_enough_trades() {
        let few = Signals { sell_ratio_24h: Some(0.9), trades_24h: Some(20), ..healthy() };
        assert_eq!(evaluate(&few).score, 100);
        let many = Signals { sell_ratio_24h: Some(0.9), trades_24h: Some(400), ..healthy() };
        let a = evaluate(&many);
        assert_eq!(a.score, 90);
        assert!(a.reasons[0].message.contains("90% of trades"));
        let balanced = Signals { sell_ratio_24h: Some(0.55), trades_24h: Some(400), ..healthy() };
        assert_eq!(evaluate(&balanced).score, 100);
    }

    #[test]
    fn hourly_crash_is_flagged() {
        let s = Signals { price_change_1h_pct: Some(-35.0), ..healthy() };
        assert!(evaluate(&s).reasons.iter().any(|r| r.message == "price fell 35% in the last hour"));
        let ok = Signals { price_change_1h_pct: Some(-8.0), ..healthy() };
        assert_eq!(evaluate(&ok).score, 100);
    }

    #[test]
    fn liquidity_drain_is_the_heaviest_trend_penalty() {
        let big = Signals { liquidity_change_pct: Some(-63.0), liquidity_change_mins: Some(180), ..healthy() };
        let a = evaluate(&big);
        assert_eq!(a.score, 70);
        assert!(a.reasons[0].message.contains("fell 63% in the last 3h"));
        let mid = Signals { liquidity_change_pct: Some(-30.0), liquidity_change_mins: Some(40), ..healthy() };
        let a = evaluate(&mid);
        assert_eq!(a.score, 85);
        assert!(a.reasons[0].message.contains("in the last 40 min"));
        let gain = Signals { liquidity_change_pct: Some(40.0), ..healthy() };
        assert_eq!(evaluate(&gain).score, 100);
    }

    #[test]
    fn oversized_trades_lower_the_score() {
        // $5M total liquidity => $2.5M a side in the biggest pool (falls back to the total).
        let small = Signals { trade_usd: Some(1_000.0), ..healthy() };
        assert_eq!(evaluate(&small).score, 100);
        let mid = Signals { trade_usd: Some(100_000.0), ..healthy() };
        assert_eq!(evaluate(&mid).score, 90); // ~3.8%
        let huge = Signals { trade_usd: Some(1_000_000.0), ..healthy() };
        assert_eq!(evaluate(&huge).score, 75); // ~28.6%
        let deep_pool_shallow_total = Signals {
            top_pool_liquidity_usd: Some(100_000.0),
            trade_usd: Some(10_000.0),
            ..healthy()
        };
        assert_eq!(evaluate(&deep_pool_shallow_total).score, 75); // ~16.7% of the biggest pool
    }

    #[test]
    fn old_signals_json_without_new_fields_still_loads() {
        let s: Signals = serde_json::from_str(r#"{"market_cap_usd": 5.0}"#).unwrap();
        assert!(s.sell_ratio_24h.is_none() && s.trade_usd.is_none());
    }
}
