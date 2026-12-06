//! First-run setup: `tailguard init` writes a config file; `load_env` reads it.

use anyhow::{bail, Context, Result};
use std::io::{self, Write};
use std::path::PathBuf;

/// Where `tailguard init` saves settings. Override with `TAILGUARD_CONFIG`.
pub fn config_path() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("TAILGUARD_CONFIG") {
        return Some(PathBuf::from(p));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("tailguard").join("config.env"))
}

/// Load settings without overriding real environment variables.
/// Precedence: environment > ./.env > saved config file.
pub fn load_env() {
    let _ = dotenvy::dotenv();
    if let Some(p) = config_path() {
        let _ = dotenvy::from_path(&p);
    }
}

pub fn render_env(key: Option<&str>, tier: &str, rpc: Option<&str>) -> String {
    let mut out = String::from("# Saved by `tailguard init`. Safe to edit.\n");
    if let Some(k) = key {
        out.push_str(&format!("COINGECKO_API_KEY=\"{k}\"\nCOINGECKO_TIER=\"{tier}\"\n"));
    }
    if let Some(r) = rpc {
        out.push_str(&format!("SOLANA_RPC_URL=\"{r}\"\n"));
    }
    out
}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn clean(v: String) -> Result<Option<String>> {
    if v.contains('"') || v.contains('\n') {
        bail!("that value contains a quote character, which isn't allowed");
    }
    Ok((!v.is_empty()).then_some(v))
}

pub fn run(force: bool) -> Result<()> {
    let path = config_path().context("could not work out where to save settings")?;
    if path.exists() && !force {
        bail!(
            "settings already exist at {}\nRun `tailguard init --force` to replace them, or edit that file.",
            path.display()
        );
    }
    println!("Tailguard setup. Press Enter to skip any question.\n");
    println!("1. CoinGecko API key. Needed for full data. Get one at https://www.coingecko.com/en/api");
    let key = clean(ask("   API key: ")?)?;
    let tier = if key.is_some() {
        let t = ask("   Key type: 'pro' (Analyst plan or above) or 'demo' (free Demo key) [pro]: ")?;
        if t.eq_ignore_ascii_case("demo") { "demo" } else { "pro" }.to_string()
    } else {
        "pro".to_string()
    };
    println!("\n2. Solana RPC URL. The free public one is often rate-limited.");
    println!("   Free keys: Helius, QuickNode, Alchemy, Triton.");
    let rpc = clean(ask("   RPC URL: ")?)?;

    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, render_env(key.as_deref(), &tier, rpc.as_deref()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    println!("\nSaved to {}", path.display());
    println!("Run `tailguard doctor` to check everything works, or just run `tailguard`.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_all_fields() {
        let s = render_env(Some("abc"), "demo", Some("https://rpc.example/x?k=1"));
        assert!(s.contains("COINGECKO_API_KEY=\"abc\""));
        assert!(s.contains("COINGECKO_TIER=\"demo\""));
        assert!(s.contains("SOLANA_RPC_URL=\"https://rpc.example/x?k=1\""));
    }

    #[test]
    fn skips_missing_fields() {
        let s = render_env(None, "pro", None);
        assert!(!s.contains("COINGECKO"));
        assert!(!s.contains("SOLANA_RPC_URL"));
    }

    #[test]
    fn rejects_quotes() {
        assert!(clean("a\"b".into()).is_err());
        assert_eq!(clean("".into()).unwrap(), None);
    }
}
