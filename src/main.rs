use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;
use tailguard::{
    backtest, coingecko::Tier, non_blank, ratelimit::RateConfig, solana::DEFAULT_RPC_URL, watch,
    Report, Tailguard, Verdict,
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
        /// Planned trade size in USD, to estimate how much a sale would move the price
        #[arg(long)]
        amount: Option<f64>,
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
    /// Keep a list of tokens and get alerted when one gets worse.
    Watch {
        #[command(subcommand)]
        action: WatchCmd,
    },
    /// Run as an MCP server over stdio, so AI agents can call Tailguard as a tool.
    Mcp {
        /// Use invented example data (for trying the connection)
        #[arg(long)]
        demo: bool,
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
        /// Fetch live data for the hand-labeled mints in this file (try data/labels.json),
        /// save a dataset, then score it. Needs your CoinGecko key and RPC.
        #[arg(long, value_name = "LABELS_FILE")]
        collect: Option<PathBuf>,
        /// Where --collect saves the dataset
        #[arg(long, default_value = "backtest_dataset.json")]
        out: PathBuf,
        /// Print the results as Markdown tables for pasting into a README
        #[arg(long)]
        markdown: bool,
        #[command(flatten)]
        common: Common,
    },
}

#[derive(Subcommand)]
enum WatchCmd {
    /// Add a token to the list
    Add {
        mint: String,
        /// A short name to show instead of the address
        #[arg(long)]
        label: Option<String>,
    },
    /// Show the list and the last verdict for each token
    List,
    /// Remove a token (by address or label)
    Remove { target: String },
    /// Re-check every token and report what got worse
    Run {
        /// Discord or Slack incoming-webhook address to post alerts to
        #[arg(long, env = "TAILGUARD_WEBHOOK_URL", hide_env_values = true)]
        webhook: Option<String>,
        /// Keep running, re-checking every this many minutes
        #[arg(long)]
        every: Option<u64>,
        #[command(flatten)]
        common: Common,
    },
}

fn watchlist_path() -> Result<PathBuf> {
    watch::default_path().context("could not work out where to keep the watchlist (set TAILGUARD_WATCHLIST)")
}

async fn watch_command(action: WatchCmd) -> Result<()> {
    let path = watchlist_path()?;
    let mut list = watch::Watchlist::load(&path)?;
    match action {
        WatchCmd::Add { mint, label } => {
            if list.add(&mint, label)? {
                list.save(&path)?;
                println!("Added. {} token(s) on your watchlist.", list.entries.len());
                println!("Check them with: tailguard watch run");
            } else {
                println!("Already on your watchlist.");
            }
        }
        WatchCmd::List => {
            if list.entries.is_empty() {
                println!("Your watchlist is empty. Add a token with: tailguard watch add <MINT> --label NAME");
            }
            for e in &list.entries {
                let last = match (e.last_verdict, e.last_score) {
                    (Some(v), Some(s)) => format!("{v} {s}/100"),
                    _ => "not checked yet".to_string(),
                };
                println!("{:<16} {:<18} {}", e.name(), last, e.mint);
            }
        }
        WatchCmd::Remove { target } => {
            if list.remove(&target) {
                list.save(&path)?;
                println!("Removed.");
            } else {
                println!("Nothing on your watchlist matches '{target}'.");
            }
        }
        WatchCmd::Run { webhook, every, common } => {
            if list.entries.is_empty() {
                println!("Your watchlist is empty. Add a token with: tailguard watch add <MINT> --label NAME");
                return Ok(());
            }
            let tg = common.build();
            let webhook = non_blank(webhook.as_deref());
            loop {
                let lines = watch::run_once(&tg, &mut list, Duration::from_millis(1200)).await;
                list.save(&path)?;
                let mut alerts: Vec<String> = Vec::new();
                for l in &lines {
                    match (&l.error, l.verdict, l.score) {
                        (Some(e), _, _) => println!("{:<16} could not be checked: {e}", l.name),
                        (None, Some(v), Some(s)) => {
                            let tag = if l.alerts.is_empty() { "" } else { "  <-- got worse" };
                            println!("{:<16} {} {s}/100{tag}", l.name, paint(v, &v.to_string()));
                        }
                        _ => {}
                    }
                    alerts.extend(l.alerts.iter().cloned());
                }
                for a in &alerts {
                    println!("ALERT: {a}");
                }
                if let (Some(url), false) = (&webhook, alerts.is_empty()) {
                    let text = format!("Tailguard alert\n{}", alerts.join("\n"));
                    if let Err(e) = watch::notify(&tg, url, &text).await {
                        eprintln!("Could not send the webhook message: {e:#}");
                    }
                }
                match every {
                    Some(mins) if mins > 0 => {
                        println!("Next check in {mins} minute(s). Press Ctrl+C to stop.");
                        tokio::time::sleep(Duration::from_secs(mins * 60)).await;
                    }
                    _ => break,
                }
            }
        }
    }
    Ok(())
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
    for w in &r.warnings {
        match &w.detail {
            Some(d) => println!(" note: {} ({d})", w.message),
            None => println!(" note: {}", w.message),
        }
    }
    if let Some(t) = &r.trade {
        println!(" trade: {}", t.summary);
    }
    if let Some(g) = &r.exit_guide {
        println!(
            " depth: about ${:.0} can be sold for ~1% price impact, ${:.0} for ~3%",
            g.max_trade_usd_1pct, g.max_trade_usd_3pct
        );
    }
    if let Some(by) = r.data_by {
        println!(" {by} ({})", tailguard::ATTRIBUTION_URL);
    }
}

#[tokio::main]
async fn main() {
    // Print errors as one readable message, never a stack trace.
    if let Err(e) = run().await {
        eprintln!("Error: {}", tailguard::redact_urls(&format!("{e:#}")));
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
        Command::Check { mint, json, amount, common } => {
            let report = common.build().check_with_trade(&mint, amount).await?;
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
        Command::Watch { action } => watch_command(action).await,
        Command::Mcp { demo, common } => {
            tailguard::mcp::serve_stdio(&common.build().with_demo(demo)).await
        }
        Command::Init { force } => tailguard::init::run(force),
        Command::Doctor { common } => {
            if !tailguard::doctor::run(&common.build()).await {
                std::process::exit(1);
            }
            Ok(())
        }
        Command::Backtest { path, collect, out, markdown, common } => {
            let ds = if let Some(labels_path) = collect {
                let raw = std::fs::read_to_string(&labels_path)
                    .with_context(|| format!("cannot read {}", labels_path.display()))?;
                let labels = backtest::parse_labels(&raw)?;
                println!("Collecting {} labeled tokens (about {} seconds)...", labels.labels.len(), labels.labels.len() * 2);
                let (ds, skipped) = backtest::collect(&common.build(), &labels, Duration::from_millis(1500)).await;
                std::fs::write(&out, serde_json::to_string_pretty(&ds)?)
                    .with_context(|| format!("cannot write {}", out.display()))?;
                println!("Saved {} cases to {}.", ds.cases.len(), out.display());
                for sk in &skipped {
                    println!("Skipped {}: {}", sk.name, sk.reason);
                }
                println!();
                ds
            } else {
                let raw = match path {
                    Some(p) => std::fs::read_to_string(&p)
                        .with_context(|| format!("cannot read {}", p.display()))?,
                    None => backtest::SAMPLE.to_string(),
                };
                backtest::parse(&raw)?
            };
            if let Some(note) = &ds.note {
                println!("Note: {note}\n");
            }
            let summary = backtest::run(&ds);
            if markdown {
                print!("{}", summary.markdown(&ds));
            } else {
                print!("{summary}");
            }
            Ok(())
        }
    }
}
