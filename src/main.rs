use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;
use tailguard::{
    backtest, coingecko::Tier, non_blank, ratelimit::RateConfig, solana::DEFAULT_RPC_URL, Report,
    Tailguard, Verdict,
};

#[derive(Parser)]
#[command(
    name = "tailguard",
    version,
    about = "Pre-trade safety check for long-tail Solana tokens",
    long_about = "Pre-trade safety check for long-tail Solana tokens.\n\nRun with no arguments to open the web app in your browser."
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Args, Clone)]
struct Common {
    #[arg(
        long,
        env = "SOLANA_RPC_URL",
        default_value = DEFAULT_RPC_URL
    )]
    rpc_url: String,
    #[arg(long, env = "COINGECKO_API_KEY", hide_env_values = true)]
    coingecko_key: Option<String>,
    /// pro (Analyst and above), demo, or public
    #[arg(long, env = "COINGECKO_TIER", default_value = "pro")]
    tier: String,
    /// Seconds to cache a token's verdict (0 disables)
    #[arg(long, env = "TAILGUARD_CACHE_TTL_SECS", default_value_t = 60)]
    cache_ttl_secs: u64,
}

impl Common {
    fn build(&self) -> Tailguard {
        // Blank values (an empty `KEY=` line, an unfilled dashboard field) mean "not set".
        Tailguard::new(
            non_blank(Some(&self.rpc_url)).unwrap_or_else(|| DEFAULT_RPC_URL.to_string()),
            non_blank(self.coingecko_key.as_deref()),
            Tier::parse(&self.tier),
        )
        .with_cache_ttl(Duration::from_secs(self.cache_ttl_secs))
    }
}

#[derive(Subcommand)]
enum Command {
    /// Open the web app (the default when you run `tailguard` with no arguments).
    Serve {
        /// Where to listen. Defaults to the PORT variable if a host sets one
        /// (on all interfaces), otherwise 127.0.0.1:8080.
        #[arg(long, env = "TAILGUARD_ADDR")]
        addr: Option<String>,
        /// Open the app in your browser
        #[arg(long)]
        open: bool,
        /// Use invented example data: no API keys or network needed
        #[arg(long)]
        demo: bool,
        /// Token checks allowed per visitor per minute (0 = no limit)
        #[arg(long, env = "TAILGUARD_RATE_LIMIT", default_value_t = 30)]
        rate_limit: u32,
        /// Wallet lookups allowed per visitor per minute (0 = no limit)
        #[arg(long, env = "TAILGUARD_WALLET_RATE_LIMIT", default_value_t = 6)]
        wallet_rate_limit: u32,
        /// Number of proxies in front of this server that you trust to set
        /// X-Forwarded-For (0 if visitors connect directly). Hosts like Render,
        /// Fly.io and Cloud Run put one in front: check your host's docs, then use 1.
        #[arg(long, env = "TAILGUARD_TRUSTED_PROXY_HOPS", default_value_t = 0)]
        trusted_proxy_hops: usize,
        /// Temporarily serve /debug/client-ip to work out --trusted-proxy-hops on a new host
        #[arg(long, env = "TAILGUARD_DEBUG_CLIENT_IP")]
        debug_client_ip: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Check a token mint and print a GO / CAUTION / NO-GO verdict.
    /// Exit code: 0 = GO, 10 = CAUTION, 20 = NO-GO.
    Check {
        /// SPL token mint address
        mint: String,
        /// Print the full report as JSON
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Show how much of a wallet's value sits in CAUTION / NO-GO tokens.
    Wallet {
        /// Wallet address
        owner: String,
        /// Check this many of the most valuable priced tokens
        #[arg(long, default_value_t = 10)]
        top: usize,
        #[arg(long)]
        json: bool,
        #[command(flatten)]
        common: Common,
    },
    /// Guided first-run setup: saves your API keys so you don't have to type them again.
    Init {
        /// Replace existing settings
        #[arg(long)]
        force: bool,
    },
    /// Check your setup and explain how to fix any problems.
    Doctor {
        #[command(flatten)]
        common: Common,
    },
    /// Score a labeled dataset and report how well thresholds separate rugs.
    /// Defaults to the bundled SYNTHETIC sample.
    Backtest {
        /// JSON file: {"cases": [{"name", "label": "rug"|"safe", "signals": {...}}]}
        path: Option<PathBuf>,
    },
}

fn use_color() -> bool {
    std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
}

fn paint(verdict: Verdict, text: &str) -> String {
    if !use_color() {
        return text.to_string();
    }
    let code = match verdict {
        Verdict::Go => "32",
        Verdict::Caution => "33",
        Verdict::NoGo => "31",
    };
    format!("\x1b[1;{code}m{text}\x1b[0m")
}

fn print_report(r: &Report) {
    let v = r.assessment.verdict;
    println!(
        "{}  {}  (score {}/100)",
        r.mint,
        paint(v, &v.to_string()),
        r.assessment.score
    );
    println!("{}", r.headline);
    for reason in &r.assessment.reasons {
        println!(" -{:>2}  {}", reason.penalty, reason.message);
    }
}

#[tokio::main]
async fn main() {
    // Print errors as one readable message, never a stack trace.
    if let Err(e) = run().await {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    tailguard::init::load_env();

    // Double-clicking the program (no arguments) opens the web app.
    let cli = if std::env::args_os().len() > 1 {
        Cli::parse()
    } else {
        Cli::parse_from(["tailguard", "serve", "--open"])
    };
    let Some(command) = cli.command else {
        return Ok(());
    };

    match command {
        Command::Serve {
            addr,
            open,
            demo,
            rate_limit,
            wallet_rate_limit,
            trusted_proxy_hops,
            debug_client_ip,
            common,
        } => {
            let rates = RateConfig {
                check_per_min: rate_limit,
                wallet_per_min: wallet_rate_limit,
                trusted_proxy_hops,
                debug_client_ip,
            };
            let addr = tailguard::server::resolve_addr(
                addr.as_deref(),
                std::env::var("PORT").ok().as_deref(),
            );
            tailguard::server::serve(common.build().with_demo(demo), &addr, open, rates).await
        }
        Command::Check { mint, json, common } => {
            let report = common.build().check(&mint).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                print_report(&report);
            }
            std::process::exit(match report.assessment.verdict {
                Verdict::Go => 0,
                Verdict::Caution => 10,
                Verdict::NoGo => 20,
            });
        }
        Command::Wallet {
            owner,
            top,
            json,
            common,
        } => {
            let exposure = common.build().wallet_exposure(&owner, top).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&exposure)?);
            } else {
                print!("{exposure}");
            }
            Ok(())
        }
        Command::Init { force } => tailguard::init::run(force),
        Command::Doctor { common } => {
            if !tailguard::doctor::run(&common.build()).await {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Backtest { path } => {
            let raw = match path {
                Some(p) => std::fs::read_to_string(&p)
                    .with_context(|| format!("cannot read {}", p.display()))?,
                None => backtest::SAMPLE.to_string(),
            };
            let ds = backtest::parse(&raw)?;
            if let Some(note) = &ds.note {
                println!("Note: {note}\n");
            }
            print!("{}", backtest::run(&ds));
            Ok(())
        }
    }
}
