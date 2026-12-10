//! Regression gates (B-030): a candidate version of an AI against its last accepted version,
//! one sequential match per suite, and the rule that accepts it.
//!
//! On each suite the candidate (A) plays the baseline (B) until an asymmetric two-sided test
//! decides ([`GateParams::test`]):
//!
//! - **better**: the gain test (H0 `d = 0` against H1 `d = elo1`, default +5) accepts H1;
//! - **worse**: the regression test (H0 `d = 0` against H1 `d = elo0`, default −5) accepts H1;
//! - **neutral**: both accept H0 (neither a gain of `elo1` nor a loss of `−elo0`);
//! - **undecided**: the fight limit came first.
//!
//! The candidate is **accepted** when no suite is worse, every suite decided, and it is better
//! on at least one suite or **overall** — the 95 % interval of its Elo difference over the pairs
//! of every suite pooled lies above 0. It is **rejected** as soon as a suite is worse (the
//! remaining suites are not played) or when every suite is neutral without an overall gain, and
//! **inconclusive** when a suite is undecided.

use lab_ledger::{AcceptedRecord, GateStatus, NewGate, SuiteRecord};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::runner::{Arena, LoadedAi, MatchOptions, MatchProgress, MatchReport};
use crate::stats::{Estimate, Pentanomial, ScoreSample, Sprt, TestParams, Verdict};
use crate::suite::Suite;

/// The gate's test bounds and limits.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateParams {
    /// Regression bound (Elo, negative): a suite is worse when the candidate is found weaker
    /// by this much (H1 of the regression test).
    pub elo0: f64,
    /// Gain bound (Elo, positive): a suite is better when the candidate is found stronger by
    /// this much (H1 of the gain test).
    pub elo1: f64,
    /// False positive rate of each test.
    pub alpha: f64,
    /// False negative rate of each test.
    pub beta: f64,
    /// Pairs per suite at most (undecided beyond).
    pub max_pairs: u32,
    /// Pairs per round (does not change results).
    pub round: u32,
}

impl Default for GateParams {
    fn default() -> Self {
        GateParams {
            elo0: -5.0,
            elo1: 5.0,
            alpha: 0.05,
            beta: 0.05,
            max_pairs: 10_000,
            round: 64,
        }
    }
}

impl GateParams {
    /// Checks the bounds.
    pub fn validate(&self) -> Result<(), Error> {
        if !(self.elo0 < 0.0 && self.elo1 > 0.0) {
            return Err(Error::Run(format!(
                "gate bounds: elo0 must be negative and elo1 positive (got {} and {})",
                self.elo0, self.elo1
            )));
        }
        if !(self.alpha > 0.0 && self.alpha < 0.5 && self.beta > 0.0 && self.beta < 0.5) {
            return Err(Error::Run(
                "gate: alpha and beta must be in (0, 0.5)".into(),
            ));
        }
        Ok(())
    }

    /// The test of each suite's match: the gain test (0 against `elo1`) and, as its mirror,
    /// the regression test (0 against `elo0`).
    pub fn test(&self) -> TestParams {
        TestParams {
            sprt: Sprt {
                elo0: 0.0,
                elo1: self.elo1,
                alpha: self.alpha,
                beta: self.beta,
            },
            two_sided: true,
            mirror: Some(Sprt {
                elo0: 0.0,
                elo1: self.elo0,
                alpha: self.alpha,
                beta: self.beta,
            }),
        }
    }
}

/// What a suite's match says about the candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SuiteOutcome {
    /// Stronger by the gain bound.
    Better,
    /// Neither stronger by the gain bound nor weaker by the regression bound.
    Neutral,
    /// Weaker by the regression bound.
    Worse,
    /// The fight limit came before a decision.
    Undecided,
    /// Cancelled.
    Cancelled,
}

impl SuiteOutcome {
    /// The outcome of a gate match.
    pub fn of(report: &MatchReport) -> Self {
        match report.verdict {
            Some(Verdict::AStronger) => SuiteOutcome::Better,
            Some(Verdict::BStronger) => SuiteOutcome::Worse,
            Some(Verdict::NoDifference) => SuiteOutcome::Neutral,
            None if report.status == lab_ledger::MatchStatus::Cancelled => SuiteOutcome::Cancelled,
            None => SuiteOutcome::Undecided,
        }
    }

    /// Its name.
    pub fn as_str(self) -> &'static str {
        match self {
            SuiteOutcome::Better => "better",
            SuiteOutcome::Neutral => "neutral",
            SuiteOutcome::Worse => "worse",
            SuiteOutcome::Undecided => "undecided",
            SuiteOutcome::Cancelled => "cancelled",
        }
    }
}

/// A suite's result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuiteResult {
    /// Suite name.
    pub suite: String,
    /// Suite row.
    pub suite_id: i32,
    /// The match.
    pub match_id: i64,
    /// Outcome.
    pub outcome: SuiteOutcome,
    /// Pair outcomes (candidate's points).
    pub pentanomial: Pentanomial,
    /// Battle royales: the exact pair scores.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<ScoreSample>,
    /// Candidate's score and Elo difference.
    pub estimate: Estimate,
}

impl SuiteResult {
    /// A suite's result from its match.
    pub fn of(report: &MatchReport, suite_id: i32) -> Self {
        SuiteResult {
            suite: report.suite.clone(),
            suite_id,
            match_id: report.match_id,
            outcome: SuiteOutcome::of(report),
            pentanomial: report.pentanomial,
            scores: report.scores.clone(),
            estimate: report.estimate,
        }
    }
}

/// The gate's decision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    /// Accepted, rejected, inconclusive or cancelled.
    pub status: GateStatus,
    /// Why, in words.
    pub reason: String,
    /// The candidate's estimate over every suite's pairs pooled.
    pub overall: Estimate,
}

/// The rule (module documentation) applied to the results of the suites played, `planned`
/// being how many were to be played.
pub fn decide(results: &[SuiteResult], planned: usize) -> Decision {
    let overall = if results.iter().any(|r| r.scores.is_some()) {
        // Battle royales among the suites: pool exact pair scores.
        let mut pooled = ScoreSample::default();
        for r in results {
            match &r.scores {
                Some(s) => pooled.merge(s),
                None => pooled.merge(&ScoreSample::from(&r.pentanomial)),
            }
        }
        pooled.estimate()
    } else {
        let mut pooled = Pentanomial::default();
        for r in results {
            for (k, n) in r.pentanomial.0.iter().enumerate() {
                pooled.0[k] += n;
            }
        }
        pooled.estimate()
    };
    let names = |o: SuiteOutcome| {
        results
            .iter()
            .filter(|r| r.outcome == o)
            .map(|r| r.suite.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let has = |o: SuiteOutcome| results.iter().any(|r| r.outcome == o);
    let (status, reason) = if has(SuiteOutcome::Worse) {
        (
            GateStatus::Rejected,
            format!("regression on {}", names(SuiteOutcome::Worse)),
        )
    } else if has(SuiteOutcome::Cancelled) {
        (GateStatus::Cancelled, "cancelled".to_owned())
    } else if has(SuiteOutcome::Undecided) {
        (
            GateStatus::Inconclusive,
            format!(
                "undecided on {} (raise --max-fights)",
                names(SuiteOutcome::Undecided)
            ),
        )
    } else if results.len() < planned || results.is_empty() {
        (
            GateStatus::Inconclusive,
            format!("{} of {planned} suites played", results.len()),
        )
    } else if has(SuiteOutcome::Better) {
        (
            GateStatus::Accepted,
            format!(
                "better on {}, no regression elsewhere",
                names(SuiteOutcome::Better)
            ),
        )
    } else if overall.elo_low > 0.0 {
        (
            GateStatus::Accepted,
            format!(
                "overall gain {:+.1} Elo [{:+.1}, {:+.1}], no regression",
                overall.elo, overall.elo_low, overall.elo_high
            ),
        )
    } else {
        (
            GateStatus::Rejected,
            format!(
                "no gain: neutral on every suite, overall {:+.1} Elo [{:+.1}, {:+.1}]",
                overall.elo, overall.elo_low, overall.elo_high
            ),
        )
    };
    Decision {
        status,
        reason,
        overall,
    }
}

/// A gate to play.
#[derive(Clone, Debug)]
pub struct Gate<'g> {
    /// The lineage (registered repository name).
    pub name: &'g str,
    /// The candidate.
    pub candidate: &'g LoadedAi,
    /// The revision asked for.
    pub candidate_rev: Option<&'g str>,
    /// Its commit.
    pub candidate_commit: Option<&'g str>,
    /// The last accepted version.
    pub baseline: &'g LoadedAi,
    /// Suites, in the order they are played.
    pub suites: &'g [(SuiteRecord, Suite)],
    /// Bounds and limits.
    pub params: GateParams,
}

/// What happens during a gate.
#[derive(Debug)]
pub enum GateEvent<'e> {
    /// A suite's match progressed.
    Progress {
        /// The suite.
        suite: &'e str,
        /// Where its match stands.
        progress: &'e MatchProgress,
    },
    /// A suite's match ended.
    Suite(&'e SuiteResult),
}

/// A gate's result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateReport {
    /// Ledger id.
    pub gate_id: i64,
    /// The lineage.
    pub name: String,
    /// The candidate's label.
    pub candidate: String,
    /// Its bundle hash.
    pub candidate_hash: String,
    /// Its commit.
    pub candidate_commit: Option<String>,
    /// The baseline's label.
    pub baseline: String,
    /// Its bundle hash.
    pub baseline_hash: String,
    /// Bounds and limits.
    pub params: GateParams,
    /// Status.
    pub status: GateStatus,
    /// Why.
    pub reason: String,
    /// Suites played, in order.
    pub suites: Vec<SuiteResult>,
    /// Over every suite.
    pub overall: Estimate,
    /// The matches.
    pub match_ids: Vec<i64>,
    /// The new accepted version, when accepted.
    pub accepted: Option<AcceptedRecord>,
}

/// Plays a gate and records it; on acceptance, the candidate becomes the lineage's accepted
/// version (with the gate's matches).
pub fn run_gate(
    arena: &mut Arena<'_>,
    gate: &Gate<'_>,
    observer: &mut dyn FnMut(GateEvent<'_>),
) -> Result<GateReport, Error> {
    gate.params.validate()?;
    let params = serde_json::json!({
        "rules": gate.params,
        "data_version": arena.data().version.key(),
        "engine_version": arena.engine().key(),
        "ai_mode": arena.mode().name(),
        "distributed": arena.is_remote(),
    });
    let gate_id = arena.ledger().create_gate(&NewGate {
        name: gate.name.to_owned(),
        candidate: gate.candidate.record.id,
        candidate_rev: gate.candidate_rev.map(str::to_owned),
        candidate_commit: gate.candidate_commit.map(str::to_owned),
        baseline: Some(gate.baseline.record.id),
        suite_ids: gate.suites.iter().map(|(r, _)| r.id).collect(),
        params,
    })?;
    let mut report = GateReport {
        gate_id,
        name: gate.name.to_owned(),
        candidate: gate.candidate.label(),
        candidate_hash: gate.candidate.record.hash.clone(),
        candidate_commit: gate.candidate_commit.map(str::to_owned),
        baseline: gate.baseline.label(),
        baseline_hash: gate.baseline.record.hash.clone(),
        params: gate.params,
        status: GateStatus::Unchanged,
        reason: String::new(),
        suites: Vec::new(),
        overall: Estimate::default(),
        match_ids: Vec::new(),
        accepted: None,
    };
    if gate.candidate.record.id == gate.baseline.record.id {
        report.reason = "the candidate's files are the accepted version's".into();
        let summary = serde_json::to_value(&report).unwrap_or_default();
        arena
            .ledger()
            .finish_gate(gate_id, GateStatus::Unchanged, &[], &summary)?;
        return Ok(report);
    }
    let options = MatchOptions {
        test: Some(gate.params.test()),
        max_pairs: gate.params.max_pairs,
        round: gate.params.round,
        cores: Default::default(),
    };
    for (record, suite) in gate.suites {
        let played = arena.run_match(
            gate.candidate,
            gate.baseline,
            record,
            suite,
            &options,
            &mut |p| {
                observer(GateEvent::Progress {
                    suite: &suite.name,
                    progress: p,
                })
            },
        );
        let m = match played {
            Ok(m) => m,
            Err(e) => {
                let summary =
                    serde_json::json!({ "error": e.to_string(), "suites": report.suites });
                arena.ledger().finish_gate(
                    gate_id,
                    GateStatus::Failed,
                    &report.match_ids,
                    &summary,
                )?;
                return Err(e);
            }
        };
        let result = SuiteResult::of(&m, record.id);
        report.match_ids.push(m.match_id);
        arena
            .ledger()
            .set_gate_matches(gate_id, &report.match_ids)?;
        observer(GateEvent::Suite(&result));
        let stop = matches!(
            result.outcome,
            SuiteOutcome::Worse | SuiteOutcome::Cancelled
        );
        report.suites.push(result);
        if stop {
            break;
        }
    }
    let decision = decide(&report.suites, gate.suites.len());
    report.status = decision.status;
    report.reason = decision.reason;
    report.overall = decision.overall;
    let summary = serde_json::to_value(&report).unwrap_or_default();
    arena
        .ledger()
        .finish_gate(gate_id, report.status, &report.match_ids, &summary)?;
    if report.status == GateStatus::Accepted {
        report.accepted = Some(arena.ledger().accept(
            gate.name,
            gate.candidate.record.id,
            gate.candidate_commit,
            Some(gate_id),
            &report.match_ids,
            None,
        )?);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(suite: &str, outcome: SuiteOutcome, counts: [u64; 5]) -> SuiteResult {
        let pentanomial = Pentanomial(counts);
        SuiteResult {
            suite: suite.into(),
            suite_id: 1,
            match_id: 1,
            outcome,
            pentanomial,
            scores: None,
            estimate: pentanomial.estimate(),
        }
    }

    #[test]
    fn rules() {
        use SuiteOutcome::*;
        let even = [10, 40, 100, 40, 10];
        let slightly_up = [10, 35, 100, 45, 10];
        let d = |r: &[SuiteResult]| decide(r, r.len()).status;
        assert_eq!(
            d(&[result("a", Better, even), result("b", Neutral, even)]),
            GateStatus::Accepted
        );
        assert_eq!(
            d(&[result("a", Better, even), result("b", Worse, even)]),
            GateStatus::Rejected
        );
        assert_eq!(
            d(&[result("a", Neutral, even), result("b", Neutral, even)]),
            GateStatus::Rejected
        );
        assert_eq!(
            d(&[result("a", Better, even), result("b", Undecided, even)]),
            GateStatus::Inconclusive
        );
        assert_eq!(d(&[result("a", Cancelled, even)]), GateStatus::Cancelled);
        // Neutral everywhere but a gain over the pooled pairs.
        let many = slightly_up.map(|n| n * 40);
        assert_eq!(
            d(&[result("a", Neutral, many), result("b", Neutral, many)]),
            GateStatus::Accepted
        );
        // A rejection stops the gate: fewer suites than planned is still a rejection.
        assert_eq!(
            decide(&[result("a", Worse, even)], 3).status,
            GateStatus::Rejected
        );
        assert_eq!(
            decide(&[result("a", Better, even)], 2).status,
            GateStatus::Inconclusive
        );
        assert_eq!(decide(&[], 0).status, GateStatus::Inconclusive);
    }

    #[test]
    fn asymmetric_test() {
        let params = GateParams {
            elo0: -3.0,
            elo1: 10.0,
            ..GateParams::default()
        };
        let t = params.test();
        assert_eq!((t.sprt.elo0, t.sprt.elo1), (0.0, 10.0));
        let m = t.mirror.unwrap();
        assert_eq!((m.elo0, m.elo1), (0.0, -3.0));
        // Identical behaviour (every pair split) decides "neutral" quickly.
        let mut test = crate::stats::SequentialTest::new(t);
        let mut verdict = None;
        for _ in 0..2000 {
            if let Some(v) = test.push(1.0) {
                verdict = Some(v);
                break;
            }
        }
        assert_eq!(verdict, Some(Verdict::NoDifference));
        assert!(test.counts.pairs() < 2000);
        // Losing every pair is a regression.
        let mut test = crate::stats::SequentialTest::new(t);
        let v = (0..1000).find_map(|_| test.push(0.0));
        assert_eq!(v, Some(Verdict::BStronger));
        assert!(
            GateParams {
                elo0: 1.0,
                ..params
            }
            .validate()
            .is_err()
        );
    }
}
