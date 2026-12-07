//! `tailguard doctor`: check configuration and connectivity, with fix hints.

use crate::{solana, Tailguard};

const USDC: &str = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";

enum Status {
    Ok,
    Warn,
    Fail,
}

/// Prints one result line and returns false only for failures.
fn show(status: Status, msg: &str, hint: Option<&str>) -> bool {
    let symbol = match status {
        Status::Ok => "✔",
        Status::Warn => "⚠",
        Status::Fail => "✖",
    };
    println!("{symbol} {msg}");
    if let Some(h) = hint {
        println!("    → {h}");
    }
    !matches!(status, Status::Fail)
}

/// Runs every check. Returns true when nothing failed.
pub async fn run(tg: &Tailguard) -> bool {
    let mut ok = true;
    println!("Checking your Tailguard setup...\n");

    if tg.cg.has_key() {
        ok &= show(Status::Ok, "CoinGecko API key found", None);
    } else {
        ok &= show(
            Status::Warn,
            "No CoinGecko API key set",
            Some("Data will be limited and rate-limited. Run `tailguard init` to add one."),
        );
    }

    match tg.cg.ping().await {
        Ok(()) => ok &= show(Status::Ok, "CoinGecko is reachable and accepted the request", None),
        Err(e) => {
            ok &= show(
                Status::Fail,
                &format!("CoinGecko check failed: {}", crate::redact_urls(&format!("{e:#}"))),
                Some("If the key was rejected, check COINGECKO_API_KEY and COINGECKO_TIER ('pro' for Analyst and above, 'demo' for the free Demo key). Otherwise check your internet connection."),
            )
        }
    }

    match tg.cg.pool_signals(USDC).await {
        Ok(Some(p)) => {
            ok &= show(
                Status::Ok,
                &format!("On-chain DEX data works ({} pools found for a test token)", p.pool_count),
                None,
            )
        }
        Ok(None) => {
            ok &= show(
                Status::Warn,
                "On-chain DEX data returned nothing for a well-known token",
                Some("Pool liquidity checks will show as 'unknown'. Check that your CoinGecko plan includes on-chain data."),
            )
        }
        Err(e) => {
            ok &= show(
                Status::Fail,
                &format!("On-chain DEX data failed: {}", crate::redact_urls(&format!("{e:#}"))),
                Some("Check that your CoinGecko plan includes on-chain (DEX) data."),
            )
        }
    }

    let public_rpc = tg.rpc_url.contains("api.mainnet-beta.solana.com");
    match solana::node_version(&tg.http, &tg.rpc_url).await {
        Ok(v) if public_rpc => {
            ok &= show(
                Status::Warn,
                &format!("Solana RPC reachable (node {v}), but it's the free public one"),
                Some("It rate-limits heavily. Get a free key from Helius, QuickNode or Alchemy and run `tailguard init`."),
            )
        }
        Ok(v) => ok &= show(Status::Ok, &format!("Solana RPC reachable (node {v})"), None),
        Err(e) => {
            ok &= show(
                Status::Fail,
                &format!("Solana RPC check failed: {}", crate::redact_urls(&format!("{e:#}"))),
                Some("Check SOLANA_RPC_URL, or run `tailguard init` to set it."),
            )
        }
    }

    match solana::holder_stats(&tg.http, &tg.rpc_url, USDC).await {
        Ok(_) => ok &= show(Status::Ok, "Holder lookups work", None),
        Err(e) => {
            ok &= show(
                Status::Fail,
                &format!("Holder lookup failed: {}", crate::redact_urls(&format!("{e:#}"))),
                Some("Usually a rate limit on the public RPC. A dedicated RPC URL fixes it."),
            )
        }
    }

    println!();
    if ok {
        println!("All good. Run `tailguard` to open the app.");
    } else {
        println!("Some checks failed. Fix the ✖ items above and run `tailguard doctor` again.");
    }
    ok
}
