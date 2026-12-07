//! Demo mode: realistic canned data so the app can be tried (and screenshotted)
//! with no API keys and no network. Everything here is invented.

use crate::scoring::{evaluate, Signals};
use crate::wallet::{summarize, Exposure, HoldingReport};
use crate::Report;

pub const SAFE: &str = "DemoSafeTokenExample11111111111111111111111";
pub const CAUTION: &str = "DemoCautionTokenExample11111111111111111111";
pub const RISKY: &str = "DemoRiskyTokenExample111111111111111111111";
pub const WALLET: &str = "DemoWalletExample11111111111111111111111111";
const UNPRICED_A: &str = "DemoUnpricedTokenOne1111111111111111111111";
const UNPRICED_B: &str = "DemoUnpricedTokenTwo1111111111111111111111";

fn safe() -> Signals {
    Signals {
        market_cap_usd: Some(120_000_000.0),
        volume_24h_usd: Some(8_000_000.0),
        age_days: Some(700),
        venues: Some(25),
        change_24h_pct: Some(-4.0),
        mint_authority_active: Some(false),
        freeze_authority_active: Some(false),
        top10_holder_pct: Some(35.0),
        excluded_supply_pct: Some(28.0),
        pool_liquidity_usd: Some(12_000_000.0),
        pool_count: Some(15),
        newest_pool_age_hours: Some(500),
        age_is_lower_bound: false,
        top_pool_liquidity_usd: Some(4_000_000.0),
        price_change_1h_pct: Some(-0.4),
        sell_ratio_24h: Some(0.48),
        trades_24h: Some(5_200),
        ..Default::default()
    }
}

fn caution() -> Signals {
    Signals {
        market_cap_usd: Some(900_000.0),
        volume_24h_usd: Some(30_000.0),
        age_days: Some(15),
        venues: Some(2),
        change_24h_pct: Some(18.0),
        mint_authority_active: Some(false),
        freeze_authority_active: Some(false),
        top10_holder_pct: Some(65.0),
        excluded_supply_pct: Some(20.0),
        pool_liquidity_usd: Some(60_000.0),
        pool_count: Some(2),
        newest_pool_age_hours: Some(300),
        age_is_lower_bound: false,
        top_pool_liquidity_usd: Some(45_000.0),
        price_change_1h_pct: Some(2.1),
        sell_ratio_24h: Some(0.6),
        trades_24h: Some(180),
        ..Default::default()
    }
}

fn risky() -> Signals {
    Signals {
        market_cap_usd: Some(40_000.0),
        volume_24h_usd: Some(300_000.0),
        age_days: Some(1),
        venues: Some(1),
        change_24h_pct: Some(400.0),
        mint_authority_active: Some(true),
        freeze_authority_active: Some(true),
        top10_holder_pct: Some(95.0),
        excluded_supply_pct: Some(2.0),
        pool_liquidity_usd: Some(8_000.0),
        pool_count: Some(1),
        newest_pool_age_hours: Some(5),
        age_is_lower_bound: false,
        top_pool_liquidity_usd: Some(8_000.0),
        price_change_1h_pct: Some(-35.0),
        sell_ratio_24h: Some(0.82),
        trades_24h: Some(640),
        liquidity_change_pct: Some(-62.0),
        liquidity_change_mins: Some(190),
        ..Default::default()
    }
}

fn scenario(mint: &str) -> Signals {
    match mint {
        SAFE => safe(),
        CAUTION => caution(),
        RISKY => risky(),
        other => match other.bytes().fold(0u32, |a, b| a.wrapping_add(b as u32)) % 3 {
            0 => safe(),
            1 => caution(),
            _ => risky(),
        },
    }
}

pub fn report(mint: &str) -> Report {
    let signals = scenario(mint);
    Report::new(mint, evaluate(&signals), signals)
}

pub fn wallet(owner: &str) -> Exposure {
    let priced = [(SAFE, 5_000.0), (CAUTION, 1_200.0), (RISKY, 300.0)];
    let mut holdings: Vec<HoldingReport> = priced
        .iter()
        .map(|(mint, value)| {
            let r = report(mint);
            HoldingReport {
                mint: mint.to_string(),
                amount: *value * 10.0,
                value_usd: Some(*value),
                verdict: Some(r.assessment.verdict),
                score: Some(r.assessment.score),
            }
        })
        .collect();
    for mint in [UNPRICED_A, UNPRICED_B] {
        holdings.push(HoldingReport {
            mint: mint.to_string(),
            amount: 1_000_000.0,
            value_usd: None,
            verdict: None,
            score: None,
        });
    }
    summarize(owner, holdings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::is_valid_address;
    use crate::scoring::Verdict;

    #[test]
    fn demo_addresses_are_valid() {
        for a in [SAFE, CAUTION, RISKY, WALLET, UNPRICED_A, UNPRICED_B] {
            assert!(is_valid_address(a), "{a} ({} chars)", a.len());
        }
    }

    #[test]
    fn scenarios_hit_each_verdict() {
        assert_eq!(report(SAFE).assessment.verdict, Verdict::Go);
        assert_eq!(report(CAUTION).assessment.verdict, Verdict::Caution);
        assert_eq!(report(RISKY).assessment.verdict, Verdict::NoGo);
    }

    #[test]
    fn demo_wallet_shape() {
        let e = wallet(WALLET);
        assert_eq!(e.unpriced_tokens, 2);
        assert!((e.risky_pct - 1500.0 / 6500.0 * 100.0).abs() < 1e-9);
    }
}
