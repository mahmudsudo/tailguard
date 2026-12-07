//! On-chain checks over plain Solana JSON-RPC.

use crate::http::send_with_retry;
use anyhow::{bail, Context, Result};
use curve25519_dalek::edwards::CompressedEdwardsY;
use serde_json::{json, Value};
use std::collections::HashMap;

pub const DEFAULT_RPC_URL: &str = "https://api.mainnet-beta.solana.com";
pub const INCINERATOR: &str = "1nc1nerator11111111111111111111111111111111";
pub const TOKEN_PROGRAM: &str = "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA";
pub const TOKEN_2022_PROGRAM: &str = "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb";

pub struct MintInfo {
    pub mint_authority_active: bool,
    pub freeze_authority_active: bool,
}

/// One of the largest token accounts. `excluded` accounts (burn address,
/// program-owned vaults and pools) are not counted as concentration.
#[derive(Debug, Clone, PartialEq)]
pub struct Holder {
    pub amount: f64,
    pub excluded: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HolderStats {
    /// Share of supply (0-100) held by the 10 largest non-excluded holders.
    pub top10_pct: f64,
    /// Share of supply (0-100) sitting in excluded accounts.
    pub excluded_pct: f64,
}

/// `holders` must be sorted largest first, as the RPC returns them.
pub fn concentration(total_supply: f64, holders: &[Holder]) -> HolderStats {
    let pct = |x: f64| (x / total_supply * 100.0).clamp(0.0, 100.0);
    let top10: f64 = holders
        .iter()
        .filter(|h| !h.excluded)
        .take(10)
        .map(|h| h.amount)
        .sum();
    let excluded: f64 = holders.iter().filter(|h| h.excluded).map(|h| h.amount).sum();
    HolderStats {
        top10_pct: pct(top10),
        excluded_pct: pct(excluded),
    }
}

/// Program-derived addresses are off the ed25519 curve; ordinary wallets
/// (which have a private key) are on it.
pub fn is_off_curve(addr: &str) -> bool {
    let Ok(bytes) = bs58::decode(addr).into_vec() else {
        return false;
    };
    let Ok(arr) = <[u8; 32]>::try_from(bytes.as_slice()) else {
        return false;
    };
    CompressedEdwardsY(arr).decompress().is_none()
}

fn is_excluded_owner(owner: &str) -> bool {
    owner == INCINERATOR || is_off_curve(owner)
}

fn ui_amount(v: &Value) -> Option<f64> {
    v.get("uiAmountString")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .or_else(|| v.get("uiAmount").and_then(Value::as_f64))
}

async fn rpc(http: &reqwest::Client, url: &str, method: &str, params: Value) -> Result<Value> {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let resp: Value = send_with_retry(|| http.post(url).json(&body))
        .await
        .with_context(|| format!("rpc {method} request failed"))?
        .error_for_status().map_err(reqwest::Error::without_url)?
        .json()
        .await?;
    if let Some(err) = resp.get("error") {
        bail!("rpc {method} error: {err}");
    }
    resp.get("result")
        .cloned()
        .with_context(|| format!("rpc {method}: missing result"))
}

/// Reachability check; returns the node's version string.
pub async fn node_version(http: &reqwest::Client, rpc_url: &str) -> Result<String> {
    let r = rpc(http, rpc_url, "getVersion", json!([])).await?;
    Ok(r.get("solana-core")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string())
}

pub async fn mint_info(http: &reqwest::Client, rpc_url: &str, mint: &str) -> Result<MintInfo> {
    let result = rpc(
        http,
        rpc_url,
        "getAccountInfo",
        json!([mint, { "encoding": "jsonParsed" }]),
    )
    .await?;
    let parsed = result
        .pointer("/value/data/parsed")
        .context("account not found or not a parsed token mint")?;
    if parsed.get("type").and_then(Value::as_str) != Some("mint") {
        bail!("account is not an SPL token mint");
    }
    let info = parsed.get("info").context("mint has no info")?;
    let is_set = |k: &str| info.get(k).map(|v| !v.is_null()).unwrap_or(false);
    Ok(MintInfo {
        mint_authority_active: is_set("mintAuthority"),
        freeze_authority_active: is_set("freezeAuthority"),
    })
}

/// Holder concentration over the 20 largest token accounts, ignoring the
/// burn address and any account owned by a program-derived address (DEX
/// pool vaults, escrows, vesting contracts).
pub async fn holder_stats(
    http: &reqwest::Client,
    rpc_url: &str,
    mint: &str,
) -> Result<HolderStats> {
    let supply = rpc(http, rpc_url, "getTokenSupply", json!([mint])).await?;
    let total = supply
        .get("value")
        .and_then(ui_amount)
        .context("token supply unavailable")?;
    if total <= 0.0 {
        bail!("token supply is zero");
    }

    let largest = rpc(http, rpc_url, "getTokenLargestAccounts", json!([mint])).await?;
    let accounts: Vec<(String, f64)> = largest
        .get("value")
        .and_then(Value::as_array)
        .context("largest accounts unavailable")?
        .iter()
        .filter_map(|a| {
            Some((
                a.get("address")?.as_str()?.to_string(),
                ui_amount(a).unwrap_or(0.0),
            ))
        })
        .collect();

    // If owner lookup fails we fall back to "nothing excluded" (conservative).
    let owners = rpc(
        http,
        rpc_url,
        "getMultipleAccounts",
        json!([accounts.iter().map(|(a, _)| a).collect::<Vec<_>>(), { "encoding": "jsonParsed" }]),
    )
    .await
    .ok();
    let values = owners
        .as_ref()
        .and_then(|o| o.get("value"))
        .and_then(Value::as_array);

    let holders: Vec<Holder> = accounts
        .iter()
        .enumerate()
        .map(|(i, (_, amount))| {
            let owner = values
                .and_then(|v| v.get(i))
                .and_then(|a| a.pointer("/data/parsed/info/owner"))
                .and_then(Value::as_str);
            Holder {
                amount: *amount,
                excluded: owner.map(is_excluded_owner).unwrap_or(false),
            }
        })
        .collect();
    Ok(concentration(total, &holders))
}

/// Non-zero SPL token balances (Token and Token-2022) held by `owner`,
/// aggregated per mint. Native SOL is not included.
pub async fn token_holdings(
    http: &reqwest::Client,
    rpc_url: &str,
    owner: &str,
) -> Result<Vec<(String, f64)>> {
    let mut balances: HashMap<String, f64> = HashMap::new();
    for (i, program) in [TOKEN_PROGRAM, TOKEN_2022_PROGRAM].into_iter().enumerate() {
        let result = rpc(
            http,
            rpc_url,
            "getTokenAccountsByOwner",
            json!([owner, { "programId": program }, { "encoding": "jsonParsed" }]),
        )
        .await;
        let result = match result {
            Ok(r) => r,
            Err(e) if i == 1 => {
                eprintln!(
                    "warn: token-2022 accounts unavailable: {}",
                    crate::redact_urls(&format!("{e:#}"))
                );
                continue;
            }
            Err(e) => return Err(e),
        };
        for acc in result
            .get("value")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let info = acc.pointer("/account/data/parsed/info");
            let mint = info.and_then(|i| i.get("mint")).and_then(Value::as_str);
            let amount = info.and_then(|i| i.get("tokenAmount")).and_then(ui_amount);
            if let (Some(m), Some(a)) = (mint, amount) {
                if a > 0.0 {
                    *balances.entry(m.to_string()).or_default() += a;
                }
            }
        }
    }
    Ok(balances.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use curve25519_dalek::{constants::ED25519_BASEPOINT_POINT, scalar::Scalar};

    fn h(amount: f64, excluded: bool) -> Holder {
        Holder { amount, excluded }
    }

    #[test]
    fn concentration_skips_excluded_accounts() {
        // 1000 supply: a 500 pool vault, then 100, 50, 50
        let holders = [h(500.0, true), h(100.0, false), h(50.0, false), h(50.0, false)];
        let s = concentration(1000.0, &holders);
        assert!((s.top10_pct - 20.0).abs() < 1e-9);
        assert!((s.excluded_pct - 50.0).abs() < 1e-9);
    }

    #[test]
    fn concentration_only_counts_ten_holders() {
        let holders: Vec<Holder> = (0..15).map(|_| h(10.0, false)).collect();
        let s = concentration(1000.0, &holders);
        assert!((s.top10_pct - 10.0).abs() < 1e-9);
    }

    #[test]
    fn wallet_keys_are_on_curve() {
        let point = (ED25519_BASEPOINT_POINT * Scalar::from(5u64)).compress();
        let addr = bs58::encode(point.to_bytes()).into_string();
        assert!(!is_off_curve(&addr));
    }

    #[test]
    fn some_addresses_are_off_curve() {
        let found = (0..=255u8).any(|i| {
            let mut b = [7u8; 32];
            b[0] = i;
            is_off_curve(&bs58::encode(b).into_string())
        });
        assert!(found);
    }

    #[test]
    fn garbage_is_not_off_curve() {
        assert!(!is_off_curve("not base58 !!"));
        assert!(!is_off_curve("abc"));
    }

    #[test]
    fn incinerator_is_excluded() {
        assert!(is_excluded_owner(INCINERATOR));
    }
}
