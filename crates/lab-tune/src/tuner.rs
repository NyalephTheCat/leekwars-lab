//! The tuning loop: candidates as bundles, evaluations as matches, iterations in the ledger,
//! then the confirmation match.

use lab_arena::stats::TestParams;
use lab_arena::{Arena, LoadedAi, MatchOptions, MatchProgress, MatchReport, Suite};
use lab_ledger::{
    AiBundle, DataVersion, MatchStatus, NewTuneRun, SuiteRecord, TuneCandidate, TuneIteration,
    TuneStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Error;
use crate::cem::{CemConfig, CemState};
use crate::params::Tunables;
use crate::spsa::{SpsaConfig, SpsaState};

/// First suite pair of the confirmation match. Tuning iterations play pairs `k · pairs …`
/// below it, so the confirmation is played on pairs no candidate has seen (held out).
pub const HOLDOUT_FIRST_PAIR: u32 = 1_000_000_000;

/// The optimiser and its hyper-parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "lowercase")]
pub enum Method {
    /// SPSA.
    Spsa(SpsaConfig),
    /// The cross-entropy method.
    Cem(CemConfig),
}

impl Method {
    /// `spsa` or `cem`.
    pub fn name(&self) -> &'static str {
        match self {
            Method::Spsa(_) => "spsa",
            Method::Cem(_) => "cem",
        }
    }

    /// Fights of one iteration with `opponents` opponents (0: self-play for SPSA, the original
    /// AI for CEM) and `pairs` pairs per match.
    pub fn fights_per_iteration(&self, opponents: usize, pairs: u32) -> u64 {
        let per_match = 2 * u64::from(pairs);
        match self {
            Method::Spsa(_) if opponents == 0 => per_match,
            Method::Spsa(_) => 2 * opponents as u64 * per_match,
            Method::Cem(c) => u64::from(c.population) * opponents.max(1) as u64 * per_match,
        }
    }
}

/// The confirmation match: the tuned bundle against the original, on held-out pairs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Confirm {
    /// The sequential test.
    pub test: TestParams,
    /// Pairs at most.
    pub max_pairs: u32,
}

/// Everything a run is defined by (stored as the run's `config`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TuneConfig {
    /// Optimiser.
    pub method: Method,
    /// Iterations.
    pub iterations: u32,
    /// Pairs of each evaluation match.
    pub pairs: u32,
    /// Fight budget of the loop (the confirmation comes on top).
    pub budget: u64,
    /// Seed of the perturbations and samples.
    pub seed: u64,
    /// Confirmation, if any.
    pub confirm: Option<Confirm>,
}

/// A new run.
#[derive(Clone, Debug)]
pub struct TuneSetup {
    /// The AI (name, hash prefix or `#id`).
    pub ai: String,
    /// The suite.
    pub suite: String,
    /// Parameters to tune (empty: every `@tune` one).
    pub params: Vec<String>,
    /// Opponents (empty: self-play for SPSA, the original for CEM).
    pub opponents: Vec<String>,
    /// Optimiser; SPSA's `iterations` is set from the budget.
    pub method: Method,
    /// Pairs per evaluation match.
    pub pairs: u32,
    /// Fight budget of the loop.
    pub budget: u64,
    /// Seed.
    pub seed: u64,
    /// Confirmation.
    pub confirm: Option<Confirm>,
}

/// Something that happened (for progress displays).
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum TuneEvent {
    /// The loop starts or resumes.
    Started {
        /// Run id.
        run_id: i64,
        /// Iterations done before.
        done: u32,
        /// Iterations planned.
        iterations: u32,
        /// Fights per iteration.
        fights_per_iteration: u64,
        /// The parameters.
        params: Tunables,
    },
    /// An iteration is stored.
    Iteration {
        /// Its number (from 0).
        k: u32,
        /// Iterations planned.
        iterations: u32,
        /// The current estimate's values (θ or μ).
        values: Vec<f64>,
        /// Candidates' scores.
        scores: Vec<f64>,
    },
    /// The tuned bundle is stored.
    Tuned {
        /// Its label.
        label: String,
        /// Its values.
        values: Value,
    },
    /// The confirmation match progresses.
    Confirming(MatchProgress),
}

/// Where a run stands after [`Tuner::drive`].
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TuneOutcome {
    /// Run id.
    pub run_id: i64,
    /// Final status.
    pub status: TuneStatus,
    /// Tuned values.
    pub tuned: Option<Value>,
    /// Tuned bundle (row id).
    pub tuned_ai_id: Option<i64>,
    /// Its label.
    pub tuned_label: Option<String>,
    /// The confirmation match.
    pub confirmation: Option<MatchReport>,
}

/// Optimiser state as stored after each iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "lowercase")]
enum State {
    Spsa(SpsaState),
    Cem(CemState),
}

impl State {
    fn result(&self) -> Vec<f64> {
        match self {
            State::Spsa(s) => s.result(),
            State::Cem(s) => s.result(),
        }
    }

    fn current(&self) -> Vec<f64> {
        match self {
            State::Spsa(s) => s.theta.clone(),
            State::Cem(s) => s.mean.clone(),
        }
    }
}

/// Runs tuning loops on an arena.
pub struct Tuner<'t, 'a> {
    arena: &'t mut Arena<'a>,
    data: DataVersion,
    data_key: String,
    round: u32,
}

impl std::fmt::Debug for Tuner<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tuner")
            .field("data", &self.data_key)
            .finish_non_exhaustive()
    }
}

/// What one evaluation gives a candidate.
struct Eval {
    score: f64,
    pairs: u64,
    fights: u64,
    match_ids: Vec<i64>,
}

impl<'t, 'a> Tuner<'t, 'a> {
    /// A tuner on `arena`, whose game data has version `data`; `round`: pairs per round of
    /// each match (does not change results).
    pub fn new(arena: &'t mut Arena<'a>, data: &DataVersion, round: u32) -> Self {
        Tuner {
            arena,
            data: data.clone(),
            data_key: data.key(),
            round: round.max(1),
        }
    }

    /// Creates a run (parameters found in the AI's bundle, iterations from the budget).
    pub fn create(&mut self, setup: &TuneSetup) -> Result<i64, Error> {
        let ledger = self.arena.ledger();
        let ai = ledger.ai(&setup.ai)?;
        let bundle = ledger.ai_bundle(ai.id)?;
        let tunables = Tunables::discover(&bundle)?.select(&setup.params)?;
        if tunables.is_empty() {
            return Err(Error::Invalid(format!(
                "AI `{}` has no `@tune` parameter",
                ai.label()
            )));
        }
        let suite = ledger.suite(&setup.suite)?;
        let mut opponents = Vec::new();
        for o in &setup.opponents {
            opponents.push(ledger.ai(o)?.id);
        }
        if setup.pairs == 0 {
            return Err(Error::Invalid(
                "pairs per evaluation must be positive".into(),
            ));
        }
        let mut method = setup.method;
        let per_iteration = method.fights_per_iteration(opponents.len(), setup.pairs);
        let iterations = u32::try_from(setup.budget / per_iteration)
            .unwrap_or(u32::MAX)
            .max(1);
        if u64::from(iterations) * u64::from(setup.pairs) > u64::from(HOLDOUT_FIRST_PAIR) {
            return Err(Error::Invalid(
                "the budget would reach the held-out pairs; lower it".into(),
            ));
        }
        if let Method::Spsa(c) = &mut method {
            c.iterations = iterations;
        }
        let config = TuneConfig {
            method,
            iterations,
            pairs: setup.pairs,
            budget: setup.budget,
            seed: setup.seed,
            confirm: setup.confirm,
        };
        let engine = self.arena.engine().clone();
        let ai_mode = self.arena.mode().name().to_owned();
        let ledger = self.arena.ledger();
        let data = ledger.data_version_id(&self.data)?;
        let engine_id = ledger.engine_version_id(&engine)?;
        let id = ledger.create_tune_run(&NewTuneRun {
            ai_id: ai.id,
            suite_id: suite.id,
            method: method.name().to_owned(),
            params: serde_json::to_value(&tunables).map_err(json_error)?,
            config: serde_json::to_value(&config).map_err(json_error)?,
            opponents,
            data_version_id: data,
            engine_version_id: engine_id,
            ai_mode,
        })?;
        Ok(id)
    }

    /// Plays a run from where it stands (new, interrupted, tuned but not confirmed) to its
    /// end. A cancellation (the arena's token) stops it, resumable.
    pub fn drive(
        &mut self,
        run_id: i64,
        events: &mut dyn FnMut(TuneEvent),
    ) -> Result<TuneOutcome, Error> {
        match self.drive_inner(run_id, events) {
            Ok(o) => Ok(o),
            Err(e) => {
                let _ = self.arena.ledger().set_tune_status(
                    run_id,
                    TuneStatus::Failed,
                    Some(&e.to_string()),
                );
                Err(e)
            }
        }
    }

    fn drive_inner(
        &mut self,
        run_id: i64,
        events: &mut dyn FnMut(TuneEvent),
    ) -> Result<TuneOutcome, Error> {
        let run = self.arena.ledger().tune_run(run_id)?;
        let mut outcome = TuneOutcome {
            run_id,
            status: run.status,
            tuned: run.tuned.clone(),
            tuned_ai_id: run.tuned_ai_id,
            tuned_label: None,
            confirmation: None,
        };
        if run.status == TuneStatus::Confirmed {
            if let Some(m) = run.confirm_match_id {
                outcome.confirmation = self
                    .arena
                    .ledger()
                    .match_by_id(m)?
                    .summary
                    .and_then(|s| serde_json::from_value(s).ok());
            }
            return Ok(outcome);
        }
        if run.data_version != self.data_key || run.engine_version != self.arena.engine().key() {
            return Err(Error::Invalid(format!(
                "run #{run_id} plays data {} / engine {}; this process has data {} / engine {} \
                 (a run never mixes versions: start a new one)",
                run.data_version,
                run.engine_version,
                self.data_key,
                self.arena.engine().key()
            )));
        }
        let config: TuneConfig = serde_json::from_value(run.config.clone()).map_err(json_error)?;
        let tunables: Tunables = serde_json::from_value(run.params.clone()).map_err(json_error)?;
        let base_bundle = self.arena.ledger().ai_bundle(run.ai_id)?;
        let base = self.arena.load_ai(&format!("#{}", run.ai_id))?;
        let (suite_rec, suite) = self.arena.load_suite(&format!("#{}", run.suite_id))?;
        let mut opponents = Vec::new();
        for o in &run.opponents {
            opponents.push(self.arena.load_ai(&format!("#{o}"))?);
        }
        self.arena
            .ledger()
            .set_tune_status(run_id, TuneStatus::Running, None)?;

        let tuned_ai_id = match run.tuned_ai_id {
            Some(id) => id,
            None => {
                let done = self.arena.ledger().tune_iterations(run_id)?;
                let mut state = match done.last() {
                    Some(it) => serde_json::from_value(it.state.clone()).map_err(json_error)?,
                    None => {
                        let start = tunables.initial_point();
                        match &config.method {
                            Method::Spsa(_) => State::Spsa(SpsaState::new(start)),
                            Method::Cem(c) => State::Cem(CemState::new(start, c)),
                        }
                    }
                };
                let done = u32::try_from(done.len()).unwrap_or(u32::MAX);
                events(TuneEvent::Started {
                    run_id,
                    done,
                    iterations: config.iterations,
                    fights_per_iteration: config
                        .method
                        .fights_per_iteration(opponents.len(), config.pairs),
                    params: tunables.clone(),
                });
                let ctx = Ctx {
                    run_id,
                    config: &config,
                    tunables: &tunables,
                    base_bundle: &base_bundle,
                    base: &base,
                    suite_rec: &suite_rec,
                    suite: &suite,
                    opponents: &opponents,
                };
                for k in done..config.iterations {
                    let Some((next, scores)) = self.iteration(&ctx, k, &state)? else {
                        self.arena
                            .ledger()
                            .set_tune_status(run_id, TuneStatus::Cancelled, None)?;
                        outcome.status = TuneStatus::Cancelled;
                        return Ok(outcome);
                    };
                    state = next;
                    events(TuneEvent::Iteration {
                        k,
                        iterations: config.iterations,
                        values: tunables.values(&state.current()),
                        scores,
                    });
                }
                let values = tunables.values(&state.result());
                let bundle = tunables.apply(&base_bundle, &values)?;
                let label = tuned_name(&run.ai_label, run_id);
                let name = (label.len() <= 64).then_some(label.as_str());
                let (rec, _) = self.arena.ledger().put_ai(&bundle, name, None)?;
                let tuned = tunables.values_json(&values);
                self.arena.ledger().set_tuned(run_id, rec.id, &tuned)?;
                events(TuneEvent::Tuned {
                    label: rec.label(),
                    values: tuned.clone(),
                });
                outcome.tuned = Some(tuned);
                rec.id
            }
        };
        outcome.tuned_ai_id = Some(tuned_ai_id);
        let tuned = self.arena.load_ai(&format!("#{tuned_ai_id}"))?;
        outcome.tuned_label = Some(tuned.label());
        let Some(confirm) = config.confirm else {
            outcome.status = TuneStatus::Tuned;
            return Ok(outcome);
        };
        let options = MatchOptions {
            test: Some(confirm.test),
            max_pairs: confirm.max_pairs,
            round: self.round,
            cores: Default::default(),
            same_after: None,
        };
        let report = self.arena.run_match_from(
            &tuned,
            &base,
            &suite_rec,
            &suite,
            &options,
            HOLDOUT_FIRST_PAIR,
            &mut |p| events(TuneEvent::Confirming(p.clone())),
        )?;
        if report.status == MatchStatus::Cancelled {
            self.arena
                .ledger()
                .set_tune_status(run_id, TuneStatus::Cancelled, None)?;
            outcome.status = TuneStatus::Cancelled;
        } else {
            let verdict = report.verdict_text.clone().unwrap_or_else(|| {
                format!(
                    "undecided after {} fights (Elo {:+.1} ± {:.1})",
                    report.fights,
                    report.estimate.elo,
                    report.estimate.elo_error()
                )
            });
            self.arena
                .ledger()
                .set_confirmed(run_id, report.match_id, Some(&verdict))?;
            outcome.status = TuneStatus::Confirmed;
        }
        outcome.confirmation = Some(report);
        Ok(outcome)
    }

    /// A candidate bundle for `point`, stored and loaded.
    fn candidate(&mut self, ctx: &Ctx<'_>, point: &[f64]) -> Result<(LoadedAi, Vec<f64>), Error> {
        let values = ctx.tunables.values(point);
        let bundle = ctx.tunables.apply(ctx.base_bundle, &values)?;
        let (rec, _) = self.arena.ledger().put_ai(&bundle, None, None)?;
        let ai = self.arena.load_ai(&format!("#{}", rec.id))?;
        Ok((ai, values))
    }

    /// A fixed match of `a` against `b` on the iteration's pairs; `None` when cancelled.
    fn play(
        &mut self,
        ctx: &Ctx<'_>,
        a: &LoadedAi,
        b: &LoadedAi,
        first_pair: u32,
    ) -> Result<Option<MatchReport>, Error> {
        let options = MatchOptions {
            test: None,
            max_pairs: ctx.config.pairs,
            round: self.round,
            cores: Default::default(),
            same_after: None,
        };
        let r = self.arena.run_match_from(
            a,
            b,
            ctx.suite_rec,
            ctx.suite,
            &options,
            first_pair,
            &mut |_| {},
        )?;
        Ok((r.status != MatchStatus::Cancelled).then_some(r))
    }

    /// Scores of `cands` against the opponents (each on the same pairs); `None` if cancelled.
    fn against(
        &mut self,
        ctx: &Ctx<'_>,
        cands: &[LoadedAi],
        first_pair: u32,
    ) -> Result<Option<Vec<Eval>>, Error> {
        let opponents: Vec<&LoadedAi> = if ctx.opponents.is_empty() {
            vec![ctx.base]
        } else {
            ctx.opponents.iter().collect()
        };
        let mut out = Vec::new();
        for c in cands {
            let mut e = Eval {
                score: 0.0,
                pairs: 0,
                fights: 0,
                match_ids: Vec::new(),
            };
            for o in &opponents {
                let Some(r) = self.play(ctx, c, o, first_pair)? else {
                    return Ok(None);
                };
                e.score += r.estimate.score / opponents.len() as f64;
                e.pairs += r.pairs;
                e.fights += r.fights;
                e.match_ids.push(r.match_id);
            }
            out.push(e);
        }
        Ok(Some(out))
    }

    /// Iteration `k` from `state`: plays it, stores it, returns the next state and the
    /// candidates' scores (`None` if cancelled; nothing is stored then).
    fn iteration(
        &mut self,
        ctx: &Ctx<'_>,
        k: u32,
        state: &State,
    ) -> Result<Option<(State, Vec<f64>)>, Error> {
        let first_pair = k * ctx.config.pairs;
        let seed = ctx.config.seed;
        let (points, labels): (Vec<Vec<f64>>, Vec<String>) = match (state, &ctx.config.method) {
            (State::Spsa(s), Method::Spsa(c)) => {
                let ask = s.ask(c, seed);
                (
                    vec![ask.plus, ask.minus],
                    vec!["plus".into(), "minus".into()],
                )
            }
            (State::Cem(s), Method::Cem(c)) => {
                let pts = s.ask(c, seed);
                let labels = (0..pts.len())
                    .map(|i| {
                        if i == 0 {
                            "mean".to_owned()
                        } else {
                            format!("sample-{i}")
                        }
                    })
                    .collect();
                (pts, labels)
            }
            _ => {
                return Err(Error::Invalid(
                    "stored state does not match the method".into(),
                ));
            }
        };
        let mut cands = Vec::new();
        let mut values = Vec::new();
        for p in &points {
            let (ai, v) = self.candidate(ctx, p)?;
            cands.push(ai);
            values.push(v);
        }
        let refs: Vec<&LoadedAi> = cands.iter().collect();
        self.arena.prepare(&refs)?;
        let played: Vec<Vec<f64>> = points
            .iter()
            .map(|p| ctx.tunables.quantized_point(p))
            .collect();
        let self_play = matches!(ctx.config.method, Method::Spsa(_)) && ctx.opponents.is_empty();
        let evals = if self_play {
            let Some(r) = self.play(ctx, &cands[0], &cands[1], first_pair)? else {
                return Ok(None);
            };
            let s = r.estimate.score;
            let e = |score| Eval {
                score,
                pairs: r.pairs,
                fights: r.fights,
                match_ids: vec![r.match_id],
            };
            vec![e(s), e(1.0 - s)]
        } else {
            match self.against(ctx, &cands, first_pair)? {
                Some(e) => e,
                None => return Ok(None),
            }
        };
        let scores: Vec<f64> = evals.iter().map(|e| e.score).collect();
        let fights: u64 = if self_play {
            evals[0].fights
        } else {
            evals.iter().map(|e| e.fights).sum()
        };
        let (next, summary) = match (state, &ctx.config.method) {
            (State::Spsa(s), Method::Spsa(c)) => {
                let mut s = s.clone();
                let step = s.tell(c, &played[0], &played[1], scores[0], scores[1]);
                let summary = serde_json::to_value(&step).map_err(json_error)?;
                (State::Spsa(s), summary)
            }
            (State::Cem(s), Method::Cem(c)) => {
                let mut s = s.clone();
                let step = s.tell(c, &played, &scores);
                let summary = serde_json::to_value(&step).map_err(json_error)?;
                (State::Cem(s), summary)
            }
            _ => unreachable!("checked above"),
        };
        let candidates: Vec<TuneCandidate> = cands
            .iter()
            .zip(&evals)
            .enumerate()
            .map(|(i, (ai, e))| TuneCandidate {
                idx: i as i32,
                label: labels[i].clone(),
                ai_id: ai.record.id,
                point: json!(played[i]),
                values: ctx.tunables.values_json(&values[i]),
                match_ids: e.match_ids.clone(),
                pairs: i32::try_from(e.pairs).unwrap_or(i32::MAX),
                score: e.score,
            })
            .collect();
        self.arena.ledger().add_tune_iteration(
            ctx.run_id,
            &TuneIteration {
                iteration: i32::try_from(k).unwrap_or(i32::MAX),
                first_pair: i32::try_from(first_pair).unwrap_or(i32::MAX),
                state: serde_json::to_value(&next).map_err(json_error)?,
                fights: i32::try_from(fights).unwrap_or(i32::MAX),
                summary,
            },
            &candidates,
        )?;
        Ok(Some((next, scores)))
    }
}

/// What every iteration of a run shares.
struct Ctx<'c> {
    run_id: i64,
    config: &'c TuneConfig,
    tunables: &'c Tunables,
    base_bundle: &'c AiBundle,
    base: &'c LoadedAi,
    suite_rec: &'c SuiteRecord,
    suite: &'c Suite,
    opponents: &'c [LoadedAi],
}

fn json_error(e: serde_json::Error) -> Error {
    Error::Invalid(format!("stored run: {e}"))
}

/// The ledger name of a tuned AI: the tuned AI's label with `-tune<run>`, every character the
/// ledger refuses in names (`@` of versioned refs such as `sprout@cad3b50`, `:` and `/` of
/// `git:` refs) replaced by `-`.
fn tuned_name(ai_label: &str, run_id: i64) -> String {
    let base: String = ai_label
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let base = base.trim_start_matches(['-', '_', '.']);
    let base = if base.is_empty() { "ai" } else { base };
    format!("{base}-tune{run_id}")
}

#[cfg(test)]
mod name_tests {
    use super::tuned_name;

    #[test]
    fn tuned_names_are_valid_ledger_names() {
        assert_eq!(tuned_name("sprout", 4), "sprout-tune4");
        assert_eq!(tuned_name("sprout@cad3b50", 4), "sprout-cad3b50-tune4");
        assert_eq!(
            tuned_name("git:../verdant@HEAD~2", 7),
            "git-..-verdant-HEAD-2-tune7"
        );
        assert_eq!(tuned_name("@", 1), "ai-tune1");
    }
}
