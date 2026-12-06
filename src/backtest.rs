//! Backtest harness: run labeled cases through the scorer and report how
//! well the thresholds separate rugs from healthy tokens.

use crate::scoring::{evaluate, Signals, Verdict};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Synthetic illustrative cases bundled with the crate. NOT real tokens.
pub const SAMPLE: &str = include_str!("../data/backtest_sample.json");

#[derive(Debug, Deserialize)]
pub struct Dataset {
    #[serde(default)]
    pub note: Option<String>,
    pub cases: Vec<Case>,
}

#[derive(Debug, Deserialize)]
pub struct Case {
    pub name: String,
    pub label: Label,
    pub signals: Signals,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Label {
    Rug,
    Safe,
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
}

pub fn parse(json: &str) -> Result<Dataset> {
    serde_json::from_str(json).context("invalid backtest dataset")
}

pub fn run(ds: &Dataset) -> Summary {
    let mut s = Summary::default();
    for case in &ds.cases {
        let verdict = evaluate(&case.signals).verdict;
        match case.label {
            Label::Rug => {
                s.rugs += 1;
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
    s
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pct = |n: usize, d: usize| if d == 0 { 0.0 } else { n as f64 / d as f64 * 100.0 };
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
        if !self.missed_rugs.is_empty() {
            writeln!(f, "Missed rugs: {}", self.missed_rugs.join(", "))?;
        }
        if !self.false_alarms.is_empty() {
            writeln!(f, "False alarms: {}", self.false_alarms.join(", "))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_sample_separates_rugs_from_safe() {
        let ds = parse(SAMPLE).unwrap();
        assert!(ds.note.as_deref().unwrap_or("").to_lowercase().contains("synthetic"));
        let s = run(&ds);
        assert!(s.rugs >= 6 && s.safe >= 6);
        assert_eq!(s.rugs_non_go, s.rugs, "missed: {:?}", s.missed_rugs);
        assert_eq!(s.safe_no_go, 0, "false alarms: {:?}", s.false_alarms);
    }

    #[test]
    fn empty_dataset_is_fine() {
        let s = run(&parse(r#"{"cases": []}"#).unwrap());
        assert_eq!(s.rugs + s.safe, 0);
    }
}
