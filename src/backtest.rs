//! Backtest harness: score labeled tokens and report how well the verdicts
//! separate rugs from healthy tokens.
//!
//! Two steps:
//!   1. `collect` reads a labels file (mint + label + source), fetches each
//!      token's signals with the normal checker and saves a dataset.
//!   2. `run` scores a dataset and reports hit rates, a ranking-quality score
//!      (AUC) and every case.
//!
//! Important limit: a collected dataset is a snapshot of *today's* data. For a
//! token that already rugged, today's pools are often empty, which makes it
//! easy to flag. That measures "does Tailguard flag dead tokens", not "would it
//! have warned before the rug". The `safe` side (do healthy tokens avoid false
//! alarms) is unaffected. For a before-the-rug test, collect at launch time and
//! label the outcome later.

use crate::scoring::{evaluate, Signals, Verdict};
use crate::{redact_urls, Report, Tailguard};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// Synthetic illustrative cases bundled with the crate. NOT real tokens.
pub const SAMPLE: &str = include_str!("../data/backtest_sample.json");
/// Hand-labeled real mints with sources. Used by `tailguard backtest --collect`.
pub const LABELS: &str = include_str!("../data/labels.json");

#[derive(Debug, Serialize, Deserialize)]
pub struct Dataset {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collected_at: Option<String>,
    pub cases: Vec<Case>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Case {
    pub name: String,
    pub label: Label,
    pub signals: Signals,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Rug,
    Safe,
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Label::Rug => "rug",
            Label::Safe => "safe",
        })
    }
}

#[derive(Debug, Deserialize)]
pub struct LabelFile {
    #[serde(default)]
    pub note: Option<String>,
    pub labels: Vec<LabelEntry>,
}

#[derive(Debug, Deserialize)]
pub struct LabelEntry {
    pub mint: String,
    pub name: String,
    /// Expected CoinGecko ticker. A mismatch means the mint is probably wrong
    /// (or a copycat), so the case is skipped rather than mislabeled.
    #[serde(default)]
    pub symbol: Option<String>,
    pub label: Label,
    /// Where the label comes from (a report, a link). Required for rugs.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct CaseResult {
    pub name: String,
    pub label: Label,
    pub score: u8,
    pub verdict: Verdict,
    pub top_reason: Option<String>,
}

#[derive(Debug, Default, Serialize)]
pub struct Summary {
    pub rugs: usize,
    pub rugs_no_go: usize,
    pub rugs_non_go: usize,
    pub safe: usize,
    pub safe_no_go: usize,
    pub safe_non_go: usize,
    /// Rugs that scored GO (the dangerous failure).
    pub missed_rugs: Vec<String>,
    /// Safe tokens that scored CAUTION or NO-GO.
    pub false_alarms: Vec<String>,
    /// Chance that a random safe token outscores a random rug (0.5 = coin flip).
    pub auc: Option<f64>,
    pub results: Vec<CaseResult>,
}

pub fn parse(json: &str) -> Result<Dataset> {
    serde_json::from_str(json).context("invalid backtest dataset")
}

pub fn parse_labels(json: &str) -> Result<LabelFile> {
    serde_json::from_str(json).context("invalid labels file")
}

/// Turns one fetched report into a dataset case, or says why it can't be used.
pub fn classify(e: &LabelEntry, r: Report) -> std::result::Result<Case, String> {
    if let (Some(want), Some(got)) = (&e.symbol, &r.symbol) {
        if !want.eq_ignore_ascii_case(got) {
            return Err(format!(
                "ticker mismatch: expected {want}, CoinGecko lists {got}. Check the mint address."
            ));
        }
    }
    // A real failure (rate limit, provider error) would look like missing data
    // and unfairly score as risky, so those cases are not scored.
    if let Some(w) = r.warnings.iter().find(|w| w.detail.is_some()) {
        return Err(format!("{} (not scored; re-run later)", w.message));
    }
    Ok(Case {
        name: e.name.clone(),
        label: e.label,
        signals: r.signals,
        mint: Some(e.mint.clone()),
        source: e.source.clone(),
    })
}

pub async fn collect(tg: &Tailguard, labels: &LabelFile, pause: Duration) -> (Dataset, Vec<Skipped>) {
    let mut cases = Vec::new();
    let mut skipped = Vec::new();
    for (i, e) in labels.labels.iter().enumerate() {
        if i > 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        let outcome = match tg.check(&e.mint).await {
            Ok(report) => classify(e, report),
            Err(err) => Err(redact_urls(&format!("{err:#}"))),
        };
        match outcome {
            Ok(c) => cases.push(c),
            Err(reason) => skipped.push(Skipped {
                name: e.name.clone(),
                reason,
            }),
        }
    }
    let ds = Dataset {
        note: labels.note.clone(),
        collected_at: Some(chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
        cases,
    };
    (ds, skipped)
}

fn auc(rugs: &[u8], safe: &[u8]) -> Option<f64> {
    if rugs.is_empty() || safe.is_empty() {
        return None;
    }
    let mut wins = 0.0;
    for s in safe {
        for r in rugs {
            wins += match s.cmp(r) {
                std::cmp::Ordering::Greater => 1.0,
                std::cmp::Ordering::Equal => 0.5,
                std::cmp::Ordering::Less => 0.0,
            };
        }
    }
    Some(wins / (rugs.len() * safe.len()) as f64)
}

pub fn run(ds: &Dataset) -> Summary {
    let mut s = Summary::default();
    let (mut rug_scores, mut safe_scores) = (Vec::new(), Vec::new());
    for case in &ds.cases {
        let a = evaluate(&case.signals);
        let verdict = a.verdict;
        let mut reasons: Vec<_> = a.reasons.iter().collect();
        reasons.sort_by(|x, y| y.penalty.cmp(&x.penalty));
        s.results.push(CaseResult {
            name: case.name.clone(),
            label: case.label,
            score: a.score,
            verdict,
            top_reason: reasons.first().map(|r| r.message.clone()),
        });
        match case.label {
            Label::Rug => {
                s.rugs += 1;
                rug_scores.push(a.score);
                if verdict == Verdict::NoGo {
                    s.rugs_no_go += 1;
                }
                if verdict != Verdict::Go {
                    s.rugs_non_go += 1;
                } else {
                    s.missed_rugs.push(case.name.clone());
                }
            }
            Label::Safe => {
                s.safe += 1;
                safe_scores.push(a.score);
                if verdict == Verdict::NoGo {
                    s.safe_no_go += 1;
                }
                if verdict != Verdict::Go {
                    s.safe_non_go += 1;
                    s.false_alarms.push(format!("{} ({verdict})", case.name));
                }
            }
        }
    }
    s.auc = auc(&rug_scores, &safe_scores);
    s.results.sort_by_key(|r| r.score);
    s
}

fn pct(n: usize, d: usize) -> f64 {
    if d == 0 {
        0.0
    } else {
        n as f64 / d as f64 * 100.0
    }
}

impl Summary {
    /// README-ready tables.
    pub fn markdown(&self, ds: &Dataset) -> String {
        let mut out = String::new();
        if let Some(when) = &ds.collected_at {
            out.push_str(&format!("Data collected {when}.\n\n"));
        }
        out.push_str("| | Tokens | Flagged NO-GO | Flagged CAUTION or NO-GO |\n| --- | --- | --- | --- |\n");
        out.push_str(&format!(
            "| Rugs | {} | {} ({:.0}%) | {} ({:.0}%) |\n",
            self.rugs,
            self.rugs_no_go,
            pct(self.rugs_no_go, self.rugs),
            self.rugs_non_go,
            pct(self.rugs_non_go, self.rugs)
        ));
        out.push_str(&format!(
            "| Safe | {} | {} ({:.0}%) | {} ({:.0}%) |\n",
            self.safe,
            self.safe_no_go,
            pct(self.safe_no_go, self.safe),
            self.safe_non_go,
            pct(self.safe_non_go, self.safe)
        ));
        if let Some(a) = self.auc {
            out.push_str(&format!(
                "\nRanking quality (AUC): **{a:.2}** (1.00 = every safe token outscores every rug, 0.50 = a coin flip).\n"
            ));
        }
        out.push_str("\n| Token | Label | Score | Verdict | Main reason |\n| --- | --- | --- | --- | --- |\n");
        for r in &self.results {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                r.name,
                r.label,
                r.score,
                r.verdict,
                r.top_reason.as_deref().unwrap_or("nothing flagged")
            ));
        }
        out
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "Rugs:  {} total | flagged NO-GO {} ({:.0}%) | flagged NO-GO or CAUTION {} ({:.0}%)",
            self.rugs,
            self.rugs_no_go,
            pct(self.rugs_no_go, self.rugs),
            self.rugs_non_go,
            pct(self.rugs_non_go, self.rugs)
        )?;
        writeln!(
            f,
            "Safe:  {} total | wrongly NO-GO {} ({:.0}%) | wrongly NO-GO or CAUTION {} ({:.0}%)",
            self.safe,
            self.safe_no_go,
            pct(self.safe_no_go, self.safe),
            self.safe_non_go,
            pct(self.safe_non_go, self.safe)
        )?;
        if let Some(a) = self.auc {
            writeln!(f, "AUC:   {a:.2} (1.00 = perfect separation, 0.50 = coin flip)")?;
        }
        if !self.missed_rugs.is_empty() {
            writeln!(f, "Missed rugs: {}", self.missed_rugs.join(", "))?;
        }
        if !self.false_alarms.is_empty() {
            writeln!(f, "False alarms: {}", self.false_alarms.join(", "))?;
        }
        writeln!(f, "\nScore verdict label  token (main reason)")?;
        for r in &self.results {
            writeln!(
                f,
                "{:>5} {:<8} {:<5} {} ({})",
                r.score,
                r.verdict.to_string(),
                r.label.to_string(),
                r.name,
                r.top_reason.as_deref().unwrap_or("nothing flagged")
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;

    #[test]
    fn bundled_sample_separates_rugs_from_safe() {
        let ds = parse(SAMPLE).unwrap();
        assert!(ds.note.as_deref().unwrap_or("").to_lowercase().contains("synthetic"));
        let s = run(&ds);
        assert!(s.rugs >= 6 && s.safe >= 6);
        assert_eq!(s.rugs_non_go, s.rugs, "missed: {:?}", s.missed_rugs);
        assert_eq!(s.safe_no_go, 0, "false alarms: {:?}", s.false_alarms);
        assert_eq!(s.auc, Some(1.0));
        assert_eq!(s.results.len(), s.rugs + s.safe);
        assert!(s.results.windows(2).all(|w| w[0].score <= w[1].score));
    }

    #[test]
    fn empty_dataset_is_fine() {
        let s = run(&parse(r#"{"cases": []}"#).unwrap());
        assert_eq!(s.rugs + s.safe, 0);
        assert_eq!(s.auc, None);
    }

    #[test]
    fn auc_handles_ties_and_inversions() {
        assert_eq!(auc(&[10, 20], &[80, 90]), Some(1.0));
        assert_eq!(auc(&[80, 90], &[10, 20]), Some(0.0));
        assert_eq!(auc(&[50], &[50]), Some(0.5));
        assert_eq!(auc(&[], &[50]), None);
    }

    #[test]
    fn bundled_labels_are_well_formed() {
        let l = parse_labels(LABELS).unwrap();
        let mut seen = std::collections::HashSet::new();
        for e in &l.labels {
            assert!(crate::is_valid_address(&e.mint), "{} has a bad mint", e.name);
            assert!(seen.insert(e.mint.clone()), "{} is listed twice", e.name);
            if e.label == Label::Rug {
                assert!(e.source.as_deref().map_or(false, |s| s.starts_with("http")), "rug {} needs a source link", e.name);
            }
        }
        assert!(l.labels.iter().any(|e| e.label == Label::Safe));
        assert!(l.labels.iter().any(|e| e.label == Label::Rug));
        assert!(l.note.as_deref().unwrap_or("").len() > 20);
    }

    fn entry(symbol: Option<&str>) -> LabelEntry {
        LabelEntry {
            mint: demo::SAFE.to_string(),
            name: "x".into(),
            symbol: symbol.map(str::to_string),
            label: Label::Safe,
            source: None,
        }
    }

    #[test]
    fn classify_checks_ticker_and_data_quality() {
        let mut r = demo::report(demo::SAFE);
        r.symbol = Some("jup".into());
        assert!(classify(&entry(Some("JUP")), r.clone()).is_ok());
        let err = classify(&entry(Some("BONK")), r.clone()).unwrap_err();
        assert!(err.contains("ticker mismatch"), "{err}");
        // No ticker on either side: nothing to compare, so it is accepted.
        assert!(classify(&entry(None), r.clone()).is_ok());
        // "Not listed" is a note, not a failure, so a dead token is still scored.
        r.warnings.push(crate::Warning::note("market", "Not listed on CoinGecko, so market data is unavailable."));
        assert!(classify(&entry(None), r.clone()).is_ok());
        // A real failure is not scored.
        let e = anyhow::anyhow!("HTTP status client error (429 Too Many Requests)");
        r.warnings.push(crate::Warning::from_error("holders", "Holder data", &e));
        let err = classify(&entry(None), r).unwrap_err();
        assert!(err.contains("rate limited"), "{err}");
    }

    #[tokio::test]
    async fn collect_builds_a_dataset_in_demo_mode() {
        let tg = Tailguard::new("http://127.0.0.1:1".into(), None, crate::coingecko::Tier::Public).with_demo(true);
        let labels = parse_labels(&format!(
            r#"{{"note": "n", "labels": [
              {{"mint": "{}", "name": "healthy", "label": "safe"}},
              {{"mint": "{}", "name": "scam", "label": "rug", "source": "https://example.com"}},
              {{"mint": "bad", "name": "typo", "label": "safe"}}]}}"#,
            demo::SAFE,
            demo::RISKY
        ))
        .unwrap();
        let (ds, skipped) = collect(&tg, &labels, Duration::ZERO).await;
        assert_eq!(ds.cases.len(), 2);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].name, "typo");
        assert!(ds.collected_at.is_some());
        // The dataset round-trips through JSON and scores the way it should.
        let again = parse(&serde_json::to_string(&ds).unwrap()).unwrap();
        let s = run(&again);
        assert_eq!(s.auc, Some(1.0));
        assert_eq!(s.safe_no_go, 0);
        assert_eq!(s.rugs_no_go, 1);
    }

    #[test]
    fn markdown_has_both_tables() {
        let ds = parse(SAMPLE).unwrap();
        let md = run(&ds).markdown(&ds);
        assert!(md.contains("| Rugs |") && md.contains("| Safe |") && md.contains("AUC"));
        assert!(md.contains("| Token | Label | Score |"));
    }
}
