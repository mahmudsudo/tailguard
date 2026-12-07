//! A saved list of tokens to re-check, with alerts when one gets worse.
//! Stored as JSON next to the config file (override with TAILGUARD_WATCHLIST).

use crate::scoring::Verdict;
use crate::{is_valid_address, redact_urls, Report, Tailguard};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Alert when the score falls by at least this many points.
pub const SCORE_DROP_ALERT: i32 = 15;
/// Alert when pool liquidity falls by at least this many percent.
pub const LIQUIDITY_DROP_ALERT_PCT: f64 = 30.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub mint: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub last_verdict: Option<Verdict>,
    #[serde(default)]
    pub last_score: Option<u8>,
    #[serde(default)]
    pub last_liquidity_usd: Option<f64>,
    #[serde(default)]
    pub last_checked: Option<String>,
}

impl Entry {
    pub fn name(&self) -> String {
        match &self.label {
            Some(l) => l.clone(),
            None if self.mint.chars().count() > 14 => {
                let head: String = self.mint.chars().take(6).collect();
                let tail: String = self.mint.chars().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
                format!("{head}…{tail}")
            }
            None => self.mint.clone(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Watchlist {
    #[serde(default)]
    pub entries: Vec<Entry>,
}

pub fn default_path() -> Option<PathBuf> {
    if let Some(p) = crate::non_blank(std::env::var("TAILGUARD_WATCHLIST").ok().as_deref()) {
        return Some(PathBuf::from(p));
    }
    Some(crate::init::config_path()?.parent()?.join("watchlist.json"))
}

impl Watchlist {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is not a valid watchlist file", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
        }
    }

    /// Writes to a temporary file and renames it, so a crash cannot leave half a file.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)
                .with_context(|| format!("cannot create {}", dir.display()))?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("cannot write {}", tmp.display()))?;
        std::fs::rename(&tmp, path).with_context(|| format!("cannot save {}", path.display()))
    }

    /// Returns false (and changes nothing) when the token is already listed.
    pub fn add(&mut self, mint: &str, label: Option<String>) -> Result<bool> {
        if !is_valid_address(mint) {
            bail!("'{mint}' does not look like a Solana mint address");
        }
        if self.entries.iter().any(|e| e.mint == mint) {
            return Ok(false);
        }
        let label = crate::non_blank(label.as_deref());
        self.entries.push(Entry {
            mint: mint.to_string(),
            label,
            last_verdict: None,
            last_score: None,
            last_liquidity_usd: None,
            last_checked: None,
        });
        Ok(true)
    }

    /// Removes by mint address or by label (case-insensitive).
    pub fn remove(&mut self, target: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            e.mint != target
                && !e
                    .label
                    .as_deref()
                    .map_or(false, |l| l.eq_ignore_ascii_case(target))
        });
        self.entries.len() != before
    }
}

fn rank(v: Verdict) -> u8 {
    match v {
        Verdict::Go => 0,
        Verdict::Caution => 1,
        Verdict::NoGo => 2,
    }
}

fn compact_usd(n: f64) -> String {
    if n >= 1e9 {
        format!("${:.1}B", n / 1e9)
    } else if n >= 1e6 {
        format!("${:.1}M", n / 1e6)
    } else if n >= 1e3 {
        format!("${:.0}K", n / 1e3)
    } else {
        format!("${n:.0}")
    }
}

/// What got worse since the last check. Empty on the first check (no baseline)
/// and when things stayed the same or improved.
pub fn alerts_for(e: &Entry, r: &Report) -> Vec<String> {
    let mut out = Vec::new();
    let name = e.name();
    let (verdict, score) = (r.assessment.verdict, r.assessment.score);
    if let (Some(old_v), Some(old_s)) = (e.last_verdict, e.last_score) {
        if rank(verdict) > rank(old_v) {
            out.push(format!("{name}: verdict went from {old_v} to {verdict} (score {old_s} to {score})"));
        } else if (old_s as i32) - (score as i32) >= SCORE_DROP_ALERT {
            out.push(format!(
                "{name}: score dropped {} points ({old_s} to {score})",
                old_s - score
            ));
        }
    }
    if let (Some(old), Some(now)) = (e.last_liquidity_usd, r.signals.pool_liquidity_usd) {
        if old > 0.0 {
            let pct = (now - old) / old * 100.0;
            if pct <= -LIQUIDITY_DROP_ALERT_PCT {
                out.push(format!(
                    "{name}: pool liquidity fell {:.0}% since the last check ({} to {})",
                    pct.abs(),
                    compact_usd(old),
                    compact_usd(now)
                ));
            }
        }
    }
    out
}

pub fn record(e: &mut Entry, r: &Report, now: &str) {
    e.last_verdict = Some(r.assessment.verdict);
    e.last_score = Some(r.assessment.score);
    if r.signals.pool_liquidity_usd.is_some() {
        e.last_liquidity_usd = r.signals.pool_liquidity_usd;
    }
    e.last_checked = Some(now.to_string());
}

#[derive(Debug)]
pub struct RunLine {
    pub name: String,
    pub mint: String,
    pub verdict: Option<Verdict>,
    pub score: Option<u8>,
    pub alerts: Vec<String>,
    pub error: Option<String>,
}

/// Re-checks every entry (one at a time, `pause` apart, to respect rate
/// limits), updates the stored baselines and returns what happened.
pub async fn run_once(tg: &Tailguard, list: &mut Watchlist, pause: Duration) -> Vec<RunLine> {
    let mut lines = Vec::new();
    for (i, entry) in list.entries.iter_mut().enumerate() {
        if i > 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        match tg.check(&entry.mint).await {
            Ok(report) => {
                let alerts = alerts_for(entry, &report);
                let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
                record(entry, &report, &now);
                lines.push(RunLine {
                    name: entry.name(),
                    mint: entry.mint.clone(),
                    verdict: Some(report.assessment.verdict),
                    score: Some(report.assessment.score),
                    alerts,
                    error: None,
                });
            }
            Err(e) => lines.push(RunLine {
                name: entry.name(),
                mint: entry.mint.clone(),
                verdict: None,
                score: None,
                alerts: Vec::new(),
                error: Some(redact_urls(&format!("{e:#}"))),
            }),
        }
    }
    lines
}

/// Posts a message to a Discord- or Slack-style incoming webhook.
/// The URL is a secret (it contains a token), so it never appears in errors.
pub async fn notify(tg: &Tailguard, url: &str, text: &str) -> Result<()> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        bail!("the webhook address must start with https://");
    }
    let text: String = text.chars().take(1900).collect();
    tg.http
        .post(url)
        .json(&serde_json::json!({ "content": text, "text": text }))
        .send()
        .await
        .map_err(reqwest::Error::without_url)
        .context("could not reach the webhook")?
        .error_for_status()
        .map_err(reqwest::Error::without_url)
        .context("the webhook rejected the message")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    fn entry(v: Verdict, score: u8, liq: Option<f64>) -> Entry {
        Entry {
            mint: demo::SAFE.to_string(),
            label: Some("MYTOKEN".into()),
            last_verdict: Some(v),
            last_score: Some(score),
            last_liquidity_usd: liq,
            last_checked: None,
        }
    }

    #[test]
    fn first_check_sets_a_baseline_without_alerts() {
        let mut e = Entry { last_verdict: None, last_score: None, ..entry(Verdict::Go, 0, None) };
        let r = demo::report(demo::RISKY);
        assert!(alerts_for(&e, &r).is_empty());
        record(&mut e, &r, "2026-12-07T10:00:00Z");
        assert_eq!(e.last_verdict, Some(Verdict::NoGo));
        assert_eq!(e.last_checked.as_deref(), Some("2026-12-07T10:00:00Z"));
    }

    #[test]
    fn worse_verdict_alerts_and_better_does_not() {
        let r = demo::report(demo::RISKY);
        let a = alerts_for(&entry(Verdict::Go, 90, None), &r);
        assert_eq!(a.len(), 1);
        assert!(a[0].starts_with("MYTOKEN: verdict went from GO to NO-GO"), "{a:?}");
        let safe = demo::report(demo::SAFE);
        assert!(alerts_for(&entry(Verdict::NoGo, 10, None), &safe).is_empty());
    }

    #[test]
    fn big_score_drop_within_a_verdict_alerts() {
        let safe = demo::report(demo::SAFE);
        let s = safe.assessment.score;
        let a = alerts_for(&entry(Verdict::Go, s + 20, None), &safe);
        assert_eq!(a.len(), 1);
        assert!(a[0].contains("score dropped 20 points"), "{a:?}");
        assert!(alerts_for(&entry(Verdict::Go, s + 5, None), &safe).is_empty());
    }

    #[test]
    fn liquidity_drop_alerts() {
        let safe = demo::report(demo::SAFE); // $12M in pools
        let liq = safe.signals.pool_liquidity_usd.unwrap();
        let s = safe.assessment.score;
        let a = alerts_for(&entry(Verdict::Go, s, Some(liq * 2.0)), &safe);
        assert_eq!(a.len(), 1);
        assert!(a[0].contains("liquidity fell 50%") && a[0].contains("$24.0M to $12.0M"), "{a:?}");
        assert!(alerts_for(&entry(Verdict::Go, s, Some(liq * 1.2)), &safe).is_empty());
    }

    #[test]
    fn add_remove_and_dedupe() {
        let mut w = Watchlist::default();
        assert!(w.add(demo::SAFE, Some(" Safe ".into())).unwrap());
        assert!(!w.add(demo::SAFE, None).unwrap());
        assert!(w.add("nope", None).is_err());
        assert_eq!(w.entries[0].label.as_deref(), Some("Safe"));
        assert!(w.remove("safe"));
        assert!(!w.remove("safe"));
        w.add(demo::RISKY, None).unwrap();
        assert!(w.remove(demo::RISKY));
        assert!(w.entries.is_empty());
    }

    #[test]
    fn save_and_load_round_trip_and_missing_file_is_empty() {
        let dir = std::env::temp_dir().join(format!("tg-watch-test-{}", std::process::id()));
        let path = dir.join("nested").join("watchlist.json");
        assert!(Watchlist::load(&path).unwrap().entries.is_empty());
        let mut w = Watchlist::default();
        w.add(demo::CAUTION, Some("c".into())).unwrap();
        let r = demo::report(demo::CAUTION);
        record(&mut w.entries[0], &r, "2026-12-07T10:00:00Z");
        w.save(&path).unwrap();
        let back = Watchlist::load(&path).unwrap();
        assert_eq!(back.entries.len(), 1);
        assert_eq!(back.entries[0].last_verdict, Some(Verdict::Caution));
        std::fs::write(&path, "{ not json").unwrap();
        assert!(Watchlist::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_once_updates_baselines_and_reports_worsening() {
        let tg = Tailguard::new("http://127.0.0.1:1".into(), None, crate::coingecko::Tier::Public)
            .with_demo(true);
        let mut w = Watchlist::default();
        w.add(demo::RISKY, Some("risky".into())).unwrap();
        w.add("short", None).unwrap_err();
        // Pretend it used to look fine.
        w.entries[0].last_verdict = Some(Verdict::Go);
        w.entries[0].last_score = Some(90);
        let lines = run_once(&tg, &mut w, Duration::ZERO).await;
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].verdict, Some(Verdict::NoGo));
        assert_eq!(lines[0].alerts.len(), 1);
        assert_eq!(w.entries[0].last_verdict, Some(Verdict::NoGo));
        // Second run: nothing new to report.
        let again = run_once(&tg, &mut w, Duration::ZERO).await;
        assert!(again[0].alerts.is_empty());
    }

    #[tokio::test]
    async fn webhook_must_be_http() {
        let tg = Tailguard::new("http://127.0.0.1:1".into(), None, crate::coingecko::Tier::Public);
        assert!(notify(&tg, "ftp://x", "hi").await.is_err());
    }
}
