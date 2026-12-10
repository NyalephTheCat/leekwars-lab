//! Operation profiles of an AI over a suite's fights (`lab profile`): which functions and
//! source lines spend its operations, per run and per turn.
//!
//! The suite's pairs are played as in a match (pair `k`: the AI on side 1, then on side 2), the
//! AI's leeks profiled by the interpreter (`leekwars_ls::run_fight_profiled`; the opponent runs
//! in the arena's mode). Profiling changes nothing in the fights. Totals cover every run of the
//! AI objects (turns, summons' turns, plant awakenings, hooks); per-turn figures cover the
//! leeks' own turns, the runs the operation budget applies to.

use std::collections::BTreeMap;

use leekwars_batch::{Control, Outcome};
use leekwars_ls::profile::{FunctionKind, Profile};
use leekwars_ls::{AiProfile, RunKind};
use leekwars_scenario::Scenario;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::runner::{Arena, LoadedAi};
use crate::suite::Suite;

/// Which of the AI's leeks are profiled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityChoice {
    /// All of them.
    Mine,
    /// The k-th leek of its side (0-based), when the side has one.
    Nth(usize),
}

/// What `lab profile` plays and reports.
#[derive(Clone, Debug)]
pub struct ProfileOptions {
    /// Fights played (pairs in order, both sides of each).
    pub fights: u32,
    /// The leeks profiled.
    pub entity: EntityChoice,
    /// Phase functions (exact names); empty: every function named `phase_*` (methods
    /// included).
    pub phases: Vec<String>,
}

/// Operations per turn of the profiled leeks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TurnDistribution {
    /// Own turns profiled.
    pub turns: u64,
    /// Mean operations.
    pub mean: f64,
    /// Median.
    pub p50: i64,
    /// 95th percentile.
    pub p95: i64,
    /// Maximum.
    pub max: i64,
    /// Mean operation budget (cores × 1,000,000).
    pub budget: f64,
    /// Mean share of the budget used.
    pub mean_share: f64,
    /// 95th percentile of the share of the budget used.
    pub p95_share: f64,
    /// Maximum share of the budget used.
    pub max_share: f64,
    /// Turns that used their whole budget (stopped by "too many operations").
    pub exhausted: u64,
}

/// Runs of one kind.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunTotals {
    /// Runs.
    pub runs: u64,
    /// Their operations.
    pub ops: i64,
}

/// A function over every profiled run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FunctionRow {
    /// Qualified name (`f`, `Class.method`, `lambda@file:line`, `<main>`, `<run>`).
    pub name: String,
    /// `run`, `main`, `function`, `method` or `lambda`.
    pub kind: String,
    /// File of its first statement (lambdas: where created).
    pub file: String,
    /// Its line (0: unknown).
    pub line: u32,
    /// Calls.
    pub calls: u64,
    /// Self operations.
    pub self_ops: i64,
    /// Share of all operations.
    pub self_share: f64,
    /// Inclusive operations.
    pub inclusive_ops: i64,
    /// Share of all operations.
    pub inclusive_share: f64,
    /// Mean self operations per own turn.
    pub self_per_turn: f64,
    /// Mean inclusive operations per own turn.
    pub inclusive_per_turn: f64,
    /// 95th percentile of the inclusive operations of an own turn.
    pub inclusive_p95_turn: i64,
    /// Maximum inclusive operations of an own turn.
    pub inclusive_max_turn: i64,
    /// Mean calls per own turn.
    pub calls_per_turn: f64,
}

/// A source line over every profiled run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LineRow {
    /// File.
    pub file: String,
    /// Line (0: before the function's first statement).
    pub line: u32,
    /// The function it belongs to.
    pub function: String,
    /// Statements started on it.
    pub hits: u64,
    /// Self operations.
    pub self_ops: i64,
    /// Share of all operations.
    pub self_share: f64,
    /// Inclusive operations.
    pub inclusive_ops: i64,
    /// The source line (trimmed), when the file is in the bundle.
    pub source: Option<String>,
}

/// A phase function per own turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhaseRow {
    /// Function.
    pub name: String,
    /// Own turns it ran in.
    pub turns: u64,
    /// Mean inclusive operations per own turn (turns it did not run in count 0).
    pub mean: f64,
    /// 95th percentile.
    pub p95: i64,
    /// Maximum.
    pub max: i64,
    /// Share of the own turns' operations.
    pub share: f64,
}

/// The profile of an AI over a suite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProfileReport {
    /// The AI profiled.
    pub ai: String,
    /// Its opponent.
    pub opponent: String,
    /// Suite.
    pub suite: String,
    /// Fight type.
    pub fight_type: String,
    /// Fights played.
    pub fights: u32,
    /// Fights that failed (not counted).
    pub failed: u32,
    /// Leeks profiled, over all fights.
    pub leeks: u64,
    /// Operations of every profiled run.
    pub total_ops: i64,
    /// Own turns.
    pub turn_runs: RunTotals,
    /// The own turns' operations as the fights recorded them: the profiled ones plus the
    /// farmer-log charges of fatal errors (billed after a run) and a `beforeFight` hook's
    /// operations (turn 1 continues its counter).
    pub recorded_turn_ops: i64,
    /// Summons' turns.
    pub summon_runs: RunTotals,
    /// Plant awakenings outside the leek's own runs.
    pub awakening_runs: RunTotals,
    /// `beforeFight` / `afterFight` hooks.
    pub hook_runs: RunTotals,
    /// Operations per own turn.
    pub per_turn: TurnDistribution,
    /// Every function, by self operations (most first).
    pub functions: Vec<FunctionRow>,
    /// Phase functions (`phase_*` or as asked), in order of first appearance.
    pub phases: Vec<PhaseRow>,
    /// Every line, by self operations (most first).
    pub lines: Vec<LineRow>,
    /// Wall time.
    pub elapsed_s: f64,
}

/// A fight to play: its scenario, the leeks profiled and their budgets.
struct Job {
    scenario: Scenario,
    fids: Vec<usize>,
    budgets: Vec<i64>,
}

/// The fids of `side`'s leeks in a scenario of `suite`, with their operation budgets.
fn side_leeks(suite: &Suite, scenario: &Scenario, side: usize) -> Vec<(usize, i64)> {
    let mut fid = 0;
    let mut out = Vec::new();
    for (t, team) in scenario.teams.iter().enumerate() {
        let mine = if suite.fight_type.is_royale() {
            t % 2 == side
        } else {
            t == side
        };
        for e in &team.entities {
            if mine {
                let budget = (i64::from(e.cores) * 1_000_000).min(i64::from(i32::MAX));
                out.push((fid, budget));
            }
            fid += 1;
        }
    }
    out
}

/// The value at quantile `q` of `n` samples: `values` (sorted, ascending) and `n − len`
/// zeros.
fn quantile(values: &[i64], n: u64, q: f64) -> i64 {
    if n == 0 {
        return 0;
    }
    let rank = ((q * n as f64).ceil() as u64).clamp(1, n) - 1;
    let zeros = n - values.len() as u64;
    if rank < zeros {
        0
    } else {
        values[(rank - zeros) as usize]
    }
}

fn share(part: i64, total: i64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 / total as f64
    }
}

fn kind_name(k: FunctionKind) -> &'static str {
    match k {
        FunctionKind::Run => "run",
        FunctionKind::Main => "main",
        FunctionKind::Function => "function",
        FunctionKind::Method => "method",
        FunctionKind::Lambda => "lambda",
    }
}

/// The text of line `line` of `file` in the AI's files (exact name, else the file whose name
/// ends with it).
fn source_line(ai: &LoadedAi, file: &str, line: u32) -> Option<String> {
    let files = &ai.source.files;
    let text = files.get(file).or_else(|| {
        files
            .iter()
            .find(|(k, _)| k.ends_with(file) || file.ends_with(k.as_str()))
            .map(|(_, v)| v)
    })?;
    let l = text
        .lines()
        .nth(usize::try_from(line).ok()?.checked_sub(1)?)?;
    Some(l.trim().to_owned())
}

/// Profiles accumulated over fights.
#[derive(Default)]
struct Totals {
    profile: Profile,
    /// Own-turn samples by merged function index: inclusive operations (non-zero ones),
    /// self operations and calls summed.
    turn_inclusive: Vec<Vec<i64>>,
    turn_self: Vec<i64>,
    turn_calls: Vec<u64>,
    /// Own turns: operations and budget.
    turns: Vec<(i64, i64)>,
    runs: BTreeMap<&'static str, RunTotals>,
    leeks: u64,
    recorded: i64,
}

impl Totals {
    fn add(&mut self, p: &AiProfile, budget: i64) {
        self.leeks += 1;
        let map = self.profile.merge(&p.profile);
        let n = self.profile.functions.len();
        self.turn_inclusive.resize_with(n, Vec::new);
        self.turn_self.resize(n, 0);
        self.turn_calls.resize(n, 0);
        for run in &p.runs {
            let kind = match run.kind {
                RunKind::Turn => "turn",
                RunKind::Summon => "summon",
                RunKind::Awakening => "awakening",
                RunKind::BeforeFight | RunKind::AfterFight => "hook",
            };
            let t = self.runs.entry(kind).or_default();
            t.runs += 1;
            t.ops += run.ops;
            if run.kind != RunKind::Turn {
                continue;
            }
            self.turns.push((run.ops, budget));
            for s in &run.functions {
                let i = map[s.function];
                if s.inclusive_ops != 0 {
                    self.turn_inclusive[i].push(s.inclusive_ops);
                }
                self.turn_self[i] += s.self_ops;
                self.turn_calls[i] += s.calls;
            }
        }
    }
}

impl Arena<'_> {
    /// Plays `options.fights` fights of `a` against `b` on `suite` (pairs in order, `a` on
    /// side 1 then side 2) profiling `a`'s leeks, and aggregates the profiles.
    pub fn profile(
        &mut self,
        a: &LoadedAi,
        b: &LoadedAi,
        suite: &Suite,
        options: &ProfileOptions,
    ) -> Result<ProfileReport, Error> {
        if crate::native::spec_of(a).is_some() {
            return Err(Error::Ai("a native AI has no LeekScript to profile".into()));
        }
        if crate::native::spec_of(b).is_some() {
            return Err(Error::Ai(
                "profiling plays LeekScript opponents only (not native AIs)".into(),
            ));
        }
        let started = std::time::Instant::now();
        let mode = self.ai_mode([a, b])?;
        let mut jobs = Vec::new();
        'pairs: for k in 0..options.fights.div_ceil(2) {
            let pair = suite.pair(k);
            for side in 0..2 {
                if jobs.len() >= options.fights as usize {
                    break 'pairs;
                }
                let ais = if side == 0 {
                    [&a.ai, &b.ai]
                } else {
                    [&b.ai, &a.ai]
                };
                let scenario = suite.scenario(&pair, ais);
                let mut leeks = side_leeks(suite, &scenario, side);
                if let EntityChoice::Nth(n) = options.entity {
                    leeks = leeks.into_iter().skip(n).take(1).collect();
                }
                let (fids, budgets) = leeks.into_iter().unzip();
                jobs.push(Job {
                    scenario,
                    fids,
                    budgets,
                });
            }
        }
        let control = Control {
            progress: self.progress.as_deref().map(|f| f as _),
            cancel: Some(&self.cancel),
        };
        let catalog = &self.data.catalog;
        let played = self.batch.map(&jobs, &control, |j| {
            leekwars_batch::run_one_profiled(&j.scenario, catalog, &mode, &j.fids)
        });
        let mut totals = Totals::default();
        let mut failed = 0;
        let mut fights = 0;
        for (job, result) in jobs.iter().zip(played) {
            let Some((outcome, profiles)) = result else {
                continue;
            };
            fights += 1;
            let Outcome::Done(summary) = outcome else {
                failed += 1;
                continue;
            };
            totals.recorded += job
                .fids
                .iter()
                .filter_map(|&f| summary.entities.get(f))
                .map(|e| e.ops)
                .sum::<i64>();
            for p in &profiles {
                let budget = job
                    .fids
                    .iter()
                    .position(|&f| f == p.fid)
                    .map_or(0, |i| job.budgets[i]);
                totals.add(p, budget);
            }
        }
        Ok(report(
            a, b, suite, options, totals, fights, failed, started,
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    a: &LoadedAi,
    b: &LoadedAi,
    suite: &Suite,
    options: &ProfileOptions,
    mut t: Totals,
    fights: u32,
    failed: u32,
    started: std::time::Instant,
) -> ProfileReport {
    let total = t.profile.total;
    let turns = t.turns.len() as u64;
    let per_turn = |x: f64| if turns == 0 { 0.0 } else { x / turns as f64 };
    for v in &mut t.turn_inclusive {
        v.sort_unstable();
    }
    let mut functions: Vec<FunctionRow> = t
        .profile
        .functions
        .iter()
        .enumerate()
        .map(|(i, f)| FunctionRow {
            name: f.name.clone(),
            kind: kind_name(f.kind).to_owned(),
            file: f.file.clone(),
            line: f.line,
            calls: f.calls,
            self_ops: f.self_ops,
            self_share: share(f.self_ops, total),
            inclusive_ops: f.inclusive_ops,
            inclusive_share: share(f.inclusive_ops, total),
            self_per_turn: per_turn(t.turn_self[i] as f64),
            inclusive_per_turn: per_turn(t.turn_inclusive[i].iter().sum::<i64>() as f64),
            inclusive_p95_turn: quantile(&t.turn_inclusive[i], turns, 0.95),
            inclusive_max_turn: t.turn_inclusive[i].last().copied().unwrap_or(0),
            calls_per_turn: per_turn(t.turn_calls[i] as f64),
        })
        .collect();
    functions.sort_by(|x, y| y.self_ops.cmp(&x.self_ops).then(x.name.cmp(&y.name)));

    let turn_ops: i64 = t.turns.iter().map(|x| x.0).sum();
    let is_phase = |name: &str| {
        if options.phases.is_empty() {
            name.rsplit('.')
                .next()
                .is_some_and(|n| n.starts_with("phase_"))
        } else {
            options.phases.iter().any(|p| p == name)
        }
    };
    let phases = t
        .profile
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| is_phase(&f.name))
        .map(|(i, f)| {
            let v = &t.turn_inclusive[i];
            let sum: i64 = v.iter().sum();
            PhaseRow {
                name: f.name.clone(),
                turns: v.len() as u64,
                mean: per_turn(sum as f64),
                p95: quantile(v, turns, 0.95),
                max: v.last().copied().unwrap_or(0),
                share: share(sum, turn_ops),
            }
        })
        .collect();

    let mut lines: Vec<LineRow> = t
        .profile
        .lines
        .iter()
        .map(|l| {
            let file = t.profile.files.get(l.file).cloned().unwrap_or_default();
            LineRow {
                source: source_line(a, &file, l.line),
                file,
                line: l.line,
                function: t.profile.functions[l.function].name.clone(),
                hits: l.hits,
                self_ops: l.self_ops,
                self_share: share(l.self_ops, total),
                inclusive_ops: l.inclusive_ops,
            }
        })
        .collect();
    lines.sort_by(|x, y| {
        y.self_ops
            .cmp(&x.self_ops)
            .then(x.file.cmp(&y.file))
            .then(x.line.cmp(&y.line))
    });

    let mut ops: Vec<i64> = t.turns.iter().map(|x| x.0).collect();
    ops.sort_unstable();
    let mut shares: Vec<f64> = t
        .turns
        .iter()
        .map(|&(o, b)| if b > 0 { o as f64 / b as f64 } else { 0.0 })
        .collect();
    shares.sort_by(f64::total_cmp);
    let q_share = |q: f64| {
        if shares.is_empty() {
            0.0
        } else {
            let rank = ((q * shares.len() as f64).ceil() as usize).clamp(1, shares.len()) - 1;
            shares[rank]
        }
    };
    let per_turn_dist = TurnDistribution {
        turns,
        mean: per_turn(turn_ops as f64),
        p50: quantile(&ops, turns, 0.5),
        p95: quantile(&ops, turns, 0.95),
        max: ops.last().copied().unwrap_or(0),
        budget: per_turn(t.turns.iter().map(|x| x.1 as f64).sum()),
        mean_share: per_turn(shares.iter().sum()),
        p95_share: q_share(0.95),
        max_share: shares.last().copied().unwrap_or(0.0),
        exhausted: t.turns.iter().filter(|&&(o, b)| b > 0 && o >= b).count() as u64,
    };
    let run = |k: &str| t.runs.get(k).cloned().unwrap_or_default();
    ProfileReport {
        ai: a.label(),
        opponent: b.label(),
        suite: suite.name.clone(),
        fight_type: suite.fight_type.name().to_owned(),
        fights,
        failed,
        leeks: t.leeks,
        total_ops: total,
        turn_runs: run("turn"),
        recorded_turn_ops: t.recorded,
        summon_runs: run("summon"),
        awakening_runs: run("awakening"),
        hook_runs: run("hook"),
        per_turn: per_turn_dist,
        functions,
        phases,
        lines,
        elapsed_s: started.elapsed().as_secs_f64(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quantiles_with_zeros() {
        // 10 samples: six zeros, then 1, 2, 3, 4.
        let v = [1, 2, 3, 4];
        assert_eq!(quantile(&v, 10, 0.5), 0);
        assert_eq!(quantile(&v, 10, 0.7), 1);
        assert_eq!(quantile(&v, 10, 0.95), 4);
        assert_eq!(quantile(&v, 10, 1.0), 4);
        assert_eq!(quantile(&[], 0, 0.95), 0);
        assert_eq!(quantile(&[5], 1, 0.5), 5);
    }
}
