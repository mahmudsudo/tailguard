//! Wallet exposure: how much of a wallet's value sits in risky tokens.

use crate::{is_valid_address, solana, Tailguard, Verdict};
use anyhow::{bail, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::fmt;

#[derive(Debug, Clone, Serialize)]
pub struct HoldingReport {
    pub mint: String,
    pub amount: f64,
    pub value_usd: Option<f64>,
    pub verdict: Option<Verdict>,
    pub score: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct Exposure {
    pub owner: String,
    /// Total USD value of holdings CoinGecko could price.
    pub total_priced_usd: f64,
    /// USD value of priced holdings whose verdict is CAUTION or NO-GO.
    pub risky_usd: f64,
    pub risky_pct: f64,
    pub no_go_pct: f64,
    /// Tokens with no CoinGecko price (often the riskiest; not scored).
    pub unpriced_tokens: usize,
    /// Priced tokens beyond the top-N cut-off that were not checked.
    pub unchecked_tokens: usize,
    pub holdings: Vec<HoldingReport>,
}

pub fn summarize(owner: &str, mut holdings: Vec<HoldingReport>) -> Exposure {
    holdings.sort_by(|a, b| {
        b.value_usd
            .unwrap_or(-1.0)
            .partial_cmp(&a.value_usd.unwrap_or(-1.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let mut total = 0.0;
    let mut risky = 0.0;
    let mut no_go = 0.0;
    let mut unpriced = 0;
    let mut unchecked = 0;
    for h in &holdings {
        match h.value_usd {
            None => unpriced += 1,
            Some(v) => {
                total += v;
                match h.verdict {
                    None => unchecked += 1,
                    Some(Verdict::Go) => {}
                    Some(Verdict::Caution) => risky += v,
                    Some(Verdict::NoGo) => {
                        risky += v;
                        no_go += v;
                    }
                }
            }
        }
    }
    let pct = |x: f64| if total > 0.0 { x / total * 100.0 } else { 0.0 };
    Exposure {
        owner: owner.to_string(),
        total_priced_usd: total,
        risky_usd: risky,
        risky_pct: pct(risky),
        no_go_pct: pct(no_go),
        unpriced_tokens: unpriced,
        unchecked_tokens: unchecked,
        holdings,
    }
}

impl fmt::Display for Exposure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Wallet {}", self.owner)?;
        writeln!(
            f,
            "Priced value ${:.2} | CAUTION/NO-GO ${:.2} ({:.1}%) | NO-GO {:.1}%",
            self.total_priced_usd, self.risky_usd, self.risky_pct, self.no_go_pct
        )?;
        writeln!(
            f,
            "Unpriced tokens: {} | priced but unchecked: {}",
            self.unpriced_tokens, self.unchecked_tokens
        )?;
        for h in &self.holdings {
            let value = h
                .value_usd
                .map(|v| format!("${v:>12.2}"))
                .unwrap_or_else(|| format!("{:>13}", "unpriced"));
            let verdict = h
                .verdict
                .map(|v| format!("{v} ({})", h.score.unwrap_or(0)))
                .unwrap_or_else(|| "-".into());
            writeln!(f, "  {}  {}  {}", h.mint, value, verdict)?;
        }
        Ok(())
    }
}

impl Tailguard {
    /// Prices a wallet's SPL holdings and checks the `top_n` most valuable.
    pub async fn wallet_exposure(&self, owner: &str, top_n: usize) -> Result<Exposure> {
        if !is_valid_address(owner) {
            bail!("'{owner}' does not look like a Solana address");
        }
        if self.demo {
            return Ok(crate::demo::wallet(owner));
        }
        let balances = solana::token_holdings(&self.http, &self.rpc_url, owner).await?;
        let mints: Vec<String> = balances.iter().map(|(m, _)| m.clone()).collect();
        let prices = match self.cg.token_prices(&mints).await {
            Ok(p) => p,
            Err(e) => {
                eprintln!("warn: prices: {}", crate::redact_urls(&format!("{e:#}")));
                HashMap::new()
            }
        };

        let mut holdings: Vec<HoldingReport> = balances
            .into_iter()
            .map(|(mint, amount)| HoldingReport {
                value_usd: prices.get(&mint.to_lowercase()).map(|p| p * amount),
                mint,
                amount,
                verdict: None,
                score: None,
            })
            .collect();
        holdings.sort_by(|a, b| {
            b.value_usd
                .unwrap_or(-1.0)
                .partial_cmp(&a.value_usd.unwrap_or(-1.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let to_check: Vec<usize> = holdings
            .iter()
            .enumerate()
            .filter(|(_, h)| h.value_usd.is_some())
            .map(|(i, _)| i)
            .take(top_n)
            .collect();
        let reports = futures::future::join_all(
            to_check.iter().map(|&i| self.check(&holdings[i].mint)),
        )
        .await;
        for (&i, report) in to_check.iter().zip(reports) {
            match report {
                Ok(r) => {
                    holdings[i].verdict = Some(r.assessment.verdict);
                    holdings[i].score = Some(r.assessment.score);
                }
                Err(e) => eprintln!(
                    "warn: check {}: {}",
                    holdings[i].mint,
                    crate::redact_urls(&format!("{e:#}"))
                ),
            }
        }
        Ok(summarize(owner, holdings))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hr(value: Option<f64>, verdict: Option<Verdict>) -> HoldingReport {
        HoldingReport {
            mint: "m".into(),
            amount: 1.0,
            value_usd: value,
            verdict,
            score: verdict.map(|_| 50),
        }
    }

    #[test]
    fn computes_risky_shares() {
        let e = summarize(
            "w",
            vec![
                hr(Some(600.0), Some(Verdict::Go)),
                hr(Some(300.0), Some(Verdict::Caution)),
                hr(Some(100.0), Some(Verdict::NoGo)),
                hr(None, None),
            ],
        );
        assert!((e.total_priced_usd - 1000.0).abs() < 1e-9);
        assert!((e.risky_pct - 40.0).abs() < 1e-9);
        assert!((e.no_go_pct - 10.0).abs() < 1e-9);
        assert_eq!(e.unpriced_tokens, 1);
        assert_eq!(e.unchecked_tokens, 0);
        assert_eq!(e.holdings[0].value_usd, Some(600.0));
    }

    #[test]
    fn counts_unchecked_and_handles_empty_wallet() {
        let e = summarize("w", vec![hr(Some(10.0), None)]);
        assert_eq!(e.unchecked_tokens, 1);
        assert_eq!(e.risky_pct, 0.0);
        let empty = summarize("w", vec![]);
        assert_eq!(empty.total_priced_usd, 0.0);
        assert_eq!(empty.risky_pct, 0.0);
    }
}
