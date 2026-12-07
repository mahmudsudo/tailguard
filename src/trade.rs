//! Trade-size maths: how much a sale of a given size would move the price.
//!
//! Uses the constant-product (x * y = k) model that most Solana pools follow.
//! A pool's `reserve_in_usd` is the value of both sides, so each side holds
//! about half. Selling a position worth `t` into a side of size `r` returns
//! `t * r / (r + t)`, so the price impact is `t / (r + t)`. Pool fees and
//! concentrated-liquidity pools are ignored, so treat the result as a rough
//! guide, not a quote.

use crate::scoring::Signals;
use serde::Serialize;

/// Largest trade size we accept (guards against absurd or overflowing input).
pub const MAX_TRADE_USD: f64 = 1e12;

/// Pool depth to measure against: the single deepest pool if known (a
/// conservative choice, since trades are not always split across pools),
/// otherwise the total across pools.
pub fn depth(s: &Signals) -> Option<f64> {
    s.top_pool_liquidity_usd
        .or(s.pool_liquidity_usd)
        .filter(|l| l.is_finite() && *l > 0.0)
}

/// Percent of a sale lost to price impact, before fees.
pub fn slippage_pct(trade_usd: f64, pool_liquidity_usd: f64) -> f64 {
    let side = pool_liquidity_usd / 2.0;
    if side <= 0.0 || trade_usd <= 0.0 {
        return 0.0;
    }
    100.0 * trade_usd / (side + trade_usd)
}

/// Largest sale that keeps price impact at or below `pct` percent.
pub fn max_trade_for(pct: f64, pool_liquidity_usd: f64) -> f64 {
    let side = pool_liquidity_usd / 2.0;
    let p = pct / 100.0;
    if side <= 0.0 || !(0.0..1.0).contains(&p) {
        return 0.0;
    }
    side * p / (1.0 - p)
}

/// Always shown: how big a trade the deepest pool can absorb.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExitGuide {
    pub pool_liquidity_usd: f64,
    pub max_trade_usd_1pct: f64,
    pub max_trade_usd_3pct: f64,
}

pub fn exit_guide(s: &Signals) -> Option<ExitGuide> {
    let liq = depth(s)?;
    Some(ExitGuide {
        pool_liquidity_usd: liq,
        max_trade_usd_1pct: max_trade_for(1.0, liq),
        max_trade_usd_3pct: max_trade_for(3.0, liq),
    })
}

/// The answer for one specific trade size.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TradeCheck {
    pub trade_usd: f64,
    pub slippage_pct: f64,
    /// "low" (under 1%), "noticeable" (1 to 3%), "high" (3 to 10%), "severe" (10%+).
    pub level: &'static str,
    pub summary: String,
}

pub fn level_for(slippage_pct: f64) -> &'static str {
    if slippage_pct < 1.0 {
        "low"
    } else if slippage_pct < 3.0 {
        "noticeable"
    } else if slippage_pct < 10.0 {
        "high"
    } else {
        "severe"
    }
}

fn money(n: f64) -> String {
    let n = n.round() as i64;
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("${out}")
}

pub fn analyze(s: &Signals, trade_usd: f64) -> TradeCheck {
    match depth(s) {
        Some(liq) => {
            let slip = slippage_pct(trade_usd, liq);
            TradeCheck {
                trade_usd,
                slippage_pct: slip,
                level: level_for(slip),
                summary: format!(
                    "Selling {} would move the price about {:.1}% in the deepest pool (estimate, before fees).",
                    money(trade_usd),
                    slip
                ),
            }
        }
        None => TradeCheck {
            trade_usd,
            slippage_pct: f64::NAN,
            level: "unknown",
            summary: "We couldn't measure pool depth, so the cost of a trade this size is unknown.".to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slippage_matches_the_constant_product_formula() {
        // $1M pool => $500k a side. A $5k sale: 5/505 = ~0.99%.
        assert!((slippage_pct(5_000.0, 1_000_000.0) - 0.9901).abs() < 1e-3);
        // Selling as much as one side holds loses half.
        assert!((slippage_pct(500_000.0, 1_000_000.0) - 50.0).abs() < 1e-9);
        assert_eq!(slippage_pct(0.0, 1_000_000.0), 0.0);
        assert_eq!(slippage_pct(100.0, 0.0), 0.0);
    }

    #[test]
    fn max_trade_is_the_inverse_of_slippage() {
        for (pct, liq) in [(1.0, 1_000_000.0), (3.0, 60_000.0), (10.0, 5_000_000.0)] {
            let t = max_trade_for(pct, liq);
            assert!((slippage_pct(t, liq) - pct).abs() < 1e-9, "{pct} {liq}");
        }
        assert_eq!(max_trade_for(100.0, 1_000.0), 0.0);
        assert_eq!(max_trade_for(1.0, -5.0), 0.0);
    }

    #[test]
    fn deepest_pool_is_preferred_over_the_total() {
        let s = Signals {
            pool_liquidity_usd: Some(1_000_000.0),
            top_pool_liquidity_usd: Some(200_000.0),
            ..Default::default()
        };
        assert_eq!(depth(&s), Some(200_000.0));
        let total_only = Signals {
            pool_liquidity_usd: Some(1_000_000.0),
            ..Default::default()
        };
        assert_eq!(depth(&total_only), Some(1_000_000.0));
        assert_eq!(depth(&Signals::default()), None);
        let zero = Signals { pool_liquidity_usd: Some(0.0), ..Default::default() };
        assert_eq!(depth(&zero), None);
    }

    #[test]
    fn levels_and_summary_read_naturally() {
        assert_eq!(level_for(0.5), "low");
        assert_eq!(level_for(1.0), "noticeable");
        assert_eq!(level_for(3.0), "high");
        assert_eq!(level_for(10.0), "severe");
        let s = Signals { pool_liquidity_usd: Some(60_000.0), ..Default::default() };
        let t = analyze(&s, 5_000.0);
        assert_eq!(t.level, "severe");
        assert!(t.summary.starts_with("Selling $5,000 would move the price about 14."), "{}", t.summary);
    }

    #[test]
    fn unknown_depth_is_reported_not_guessed() {
        let t = analyze(&Signals::default(), 1_000.0);
        assert_eq!(t.level, "unknown");
        assert!(t.slippage_pct.is_nan());
    }

    #[test]
    fn money_has_thousands_separators() {
        assert_eq!(money(1_234_567.4), "$1,234,567");
        assert_eq!(money(999.0), "$999");
        assert_eq!(money(1_000.0), "$1,000");
    }
}
