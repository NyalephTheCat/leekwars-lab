//! Running matches: paired fights over a [`Batch`], stored in the ledger as they finish.

use std::path::PathBuf;
use std::time::Instant;

use lab_ledger::{
    AiRecord, ChestOutcome, EngineVersion, FightRow, Ledger, MatchKind, MatchStatus, NewMatch,
    SuiteRecord,
};
use leekwars_batch::{AiMode, Batch, Cancel, Control, FightSummary, Outcome, Progress};
use leekwars_ls::{AiPlugins, AiSource};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::data::GameData;
use crate::remote::{PairsRequest, RemotePairs};
use crate::stats::{Estimate, Pentanomial, ScoreSample, SequentialTest, TestParams, Verdict};
use crate::suite::{Cores, PairSpec, Suite};

/// An AI of the ledger, ready to play.
#[derive(Clone, Debug)]
pub struct LoadedAi {
    /// Its ledger row.
    pub record: AiRecord,
    /// As a scenario AI.
    pub ai: leekwars_scenario::Ai,
    /// As the controller compiles it.
    pub source: AiSource,
}

impl LoadedAi {
    /// Its display name.
    pub fn label(&self) -> String {
        self.record.label()
    }
}

/// How the AIs run (identical results; speed differs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The interpreter.
    Interpreter,
    /// The Cranelift JIT.
    Jit,
    /// Native plugins compiled ahead of time, cached in a folder.
    Plugin {
        /// The plugin cache.
        cache: PathBuf,
    },
}

impl Mode {
    /// Its name in the ledger.
    pub fn name(&self) -> &'static str {
        match self {
            Mode::Interpreter => "interpreter",
            Mode::Jit => "jit",
            Mode::Plugin { .. } => "plugin",
        }
    }
}

/// How long a match runs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchOptions {
    /// Sequential test (stop when decided); `None`: a fixed number of pairs.
    pub test: Option<TestParams>,
    /// At most this many pairs (two fights each).
    pub max_pairs: u32,
    /// Pairs run per round between two looks at the test. The verdict does not depend on it:
    /// pairs are fed to the test in order and the match is cut at the deciding pair.
    pub round: u32,
    /// Cores of A's and B's leeks instead of the builds' (recorded with the match's
    /// parameters; ledger-wide aggregates skip such matches).
    #[serde(default, skip_serializing_if = "Cores::is_none")]
    pub cores: Cores,
    /// Stop with [`Verdict::Identical`] once this many pairs are played and every one of them
    /// was a perfect mirror ([`mirrored`]): A and B played the same fights, so no number of
    /// pairs can tell them apart. A single pair that is not a mirror turns the check off for
    /// the rest of the match (which then runs as without it). `None` (or 0): never.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub same_after: Option<u32>,
}

/// Where a running match stands (after each round).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchProgress {
    /// Pairs stored.
    pub pairs: u64,
    /// A's estimate.
    pub estimate: Estimate,
    /// Log-likelihood ratios (A better; mirror) when sequential.
    pub llr: Option<(f64, Option<f64>)>,
    /// Test bounds when sequential.
    pub bounds: Option<(f64, f64)>,
    /// Fights per second so far.
    pub fights_per_s: f64,
}

/// A match's result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchReport {
    /// Ledger id.
    pub match_id: i64,
    /// AI A.
    pub a: String,
    /// AI A's bundle hash.
    pub a_hash: String,
    /// AI B.
    pub b: String,
    /// AI B's bundle hash.
    pub b_hash: String,
    /// Suite name.
    pub suite: String,
    /// Suite hash.
    pub suite_hash: String,
    /// Fight type.
    pub fight_type: String,
    /// `sprt` or `fixed`.
    pub kind: MatchKind,
    /// Cores overrides of A's and B's leeks.
    #[serde(default, skip_serializing_if = "Cores::is_none")]
    pub cores: Cores,
    /// Final state.
    pub status: MatchStatus,
    /// Verdict of a decided sequential match.
    pub verdict: Option<Verdict>,
    /// The verdict in words.
    pub verdict_text: Option<String>,
    /// Test parameters (sequential).
    pub test: Option<TestParams>,
    /// Pairs played.
    pub pairs: u64,
    /// Fights played.
    pub fights: u64,
    /// A's wins.
    pub wins: u64,
    /// Draws.
    pub draws: u64,
    /// A's losses.
    pub losses: u64,
    /// Pair outcomes (battle royales: pair scores rounded to the nearest half point).
    pub pentanomial: Pentanomial,
    /// Battle royales: the exact pair scores (the test and the estimate use them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<ScoreSample>,
    /// Battle royales: finishing ranks of each AI's leeks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub royale: Option<RoyaleStats>,
    /// Suites with chests: the chests of the fights played here and who killed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chests: Option<ChestStats>,
    /// A's score and Elo difference.
    pub estimate: Estimate,
    /// Final log-likelihood ratios (sequential).
    pub llr: Option<(f64, Option<f64>)>,
    /// Test bounds (sequential).
    pub bounds: Option<(f64, f64)>,
    /// Mean turns per fight.
    pub avg_turns: f64,
    /// A's mean operations per AI run.
    pub a_ops_per_turn: f64,
    /// B's mean operations per AI run.
    pub b_ops_per_turn: f64,
    /// A's most operations in one AI run.
    #[serde(default)]
    pub a_max_ops: i64,
    /// B's most operations in one AI run.
    #[serde(default)]
    pub b_max_ops: i64,
    /// System errors of A's leeks.
    pub a_errors: u64,
    /// System errors of B's leeks.
    pub b_errors: u64,
    /// Wall time.
    pub elapsed_s: f64,
    /// Throughput.
    pub fights_per_s: f64,
    /// Worker threads.
    pub threads: usize,
    /// AI mode.
    pub ai_mode: String,
    /// Data version key.
    pub data_version: String,
    /// Engine version key.
    pub engine_version: String,
}

/// How each AI's leeks finished in the battle royales of a match.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RoyaleStats {
    /// Leeks per fight.
    pub players: usize,
    /// Mean finishing rank of A's leeks (1 = best).
    pub a_mean_rank: f64,
    /// Mean finishing rank of B's leeks.
    pub b_mean_rank: f64,
    /// Fights won by one of A's leeks (the last one standing).
    pub a_won: u64,
    /// Fights won by one of B's leeks.
    pub b_won: u64,
}

/// The chests of a match's fights (those played locally: distributed workers do not report
/// them) and who killed them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChestStats {
    /// Fights with at least one chest.
    pub fights: u64,
    /// Chests.
    pub chests: u64,
    /// Chests killed by A's leeks (and their summons).
    pub a_killed: u64,
    /// Chests killed by B's leeks.
    pub b_killed: u64,
    /// A's leeks killed by a chest.
    #[serde(default)]
    pub a_victims: u64,
    /// B's leeks killed by a chest.
    #[serde(default)]
    pub b_victims: u64,
}

/// Runs matches and stores them.
pub struct Arena<'a> {
    ledger: &'a mut Ledger,
    pub(crate) batch: Batch,
    pub(crate) data: &'a GameData,
    data_version_id: i32,
    engine_version_id: i32,
    engine: EngineVersion,
    mode: Mode,
    plugins: AiPlugins,
    pub(crate) cancel: Cancel,
    pub(crate) progress: Option<Box<dyn Fn(Progress) + Sync + Send + 'a>>,
    remote: Option<Box<dyn RemotePairs + 'a>>,
}

impl std::fmt::Debug for Arena<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Arena")
            .field("threads", &self.batch.threads())
            .field("mode", &self.mode)
            .finish_non_exhaustive()
    }
}

/// Totals of a match in progress.
#[derive(Default)]
struct Tally {
    test_counts: Pentanomial,
    /// Battle royales: exact pair scores.
    scores: Option<ScoreSample>,
    /// Battle royales: rank sums and leeks of A and B, royales won by each.
    ranks: [(u64, u64); 2],
    royale_wins: [u64; 2],
    players: usize,
    wins: u64,
    draws: u64,
    losses: u64,
    turns: u64,
    ops: [i64; 2],
    runs: [i64; 2],
    max_ops: [i64; 2],
    errors: [u64; 2],
    chests: ChestStats,
}

impl Tally {
    fn add(&mut self, pair: &[FightRow; 2]) {
        let mut points = 0.0;
        for f in pair {
            let p = a_points(f);
            points += p;
            match outcome(p) {
                std::cmp::Ordering::Greater => self.wins += 1,
                std::cmp::Ordering::Less => self.losses += 1,
                std::cmp::Ordering::Equal => self.draws += 1,
            }
            self.turns += f.turns.max(0) as u64;
            // A's side: 1 normally, 2 when swapped.
            let (a, b) = if f.swapped { (1, 0) } else { (0, 1) };
            if let Some(ranks) = &f.ranks {
                self.players = ranks.len();
                for (k, side) in [a, b].into_iter().enumerate() {
                    let r = f.side_ranks(side);
                    self.ranks[k].0 += r.iter().map(|&x| x.max(0) as u64).sum::<u64>();
                    self.ranks[k].1 += r.len() as u64;
                }
                let winner = usize::try_from(f.winner - 1).ok();
                if winner == Some(a) {
                    self.royale_wins[0] += 1;
                } else if winner == Some(b) {
                    self.royale_wins[1] += 1;
                }
            }
            self.ops[0] += f.ops[a];
            self.ops[1] += f.ops[b];
            self.runs[0] += i64::from(f.runs[a]);
            self.runs[1] += i64::from(f.runs[b]);
            self.max_ops[0] = self.max_ops[0].max(f.max_ops[a]);
            self.max_ops[1] = self.max_ops[1].max(f.max_ops[b]);
            self.errors[0] += f.errors[a].max(0) as u64;
            self.errors[1] += f.errors[b].max(0) as u64;
            if let Some(c) = &f.chests {
                self.chests.fights += 1;
                self.chests.chests += u64::from(c.count);
                self.chests.a_killed += u64::from(c.killed[a]);
                self.chests.b_killed += u64::from(c.killed[b]);
                self.chests.a_victims += u64::from(c.victims[a]);
                self.chests.b_victims += u64::from(c.victims[b]);
            }
        }
        self.test_counts.add(points);
        if let Some(s) = &mut self.scores {
            s.add(points / 2.0);
        }
    }

    fn estimate(&self) -> Estimate {
        match &self.scores {
            Some(s) => s.estimate(),
            None => self.test_counts.estimate(),
        }
    }

    fn royale(&self) -> Option<RoyaleStats> {
        let mean = |(sum, n): (u64, u64)| if n == 0 { 0.0 } else { sum as f64 / n as f64 };
        self.scores.as_ref().map(|_| RoyaleStats {
            players: self.players,
            a_mean_rank: mean(self.ranks[0]),
            b_mean_rank: mean(self.ranks[1]),
            a_won: self.royale_wins[0],
            b_won: self.royale_wins[1],
        })
    }
}

/// Whether a fight's points are a win (`Greater`), a draw or a loss: above, at or below ½
/// (battle royales score fights anywhere in [0, 1]).
pub fn outcome(points: f64) -> std::cmp::Ordering {
    if points > 0.5 + 1e-9 {
        std::cmp::Ordering::Greater
    } else if points < 0.5 - 1e-9 {
        std::cmp::Ordering::Less
    } else {
        std::cmp::Ordering::Equal
    }
}

/// A's points in a fight of a match (A plays side 1 unless swapped): 1, ½ or 0; in a battle
/// royale, A's score from the finishing ranks ([`lab_ledger::royale_score`]).
pub fn a_points(f: &FightRow) -> f64 {
    f.side_points(usize::from(f.swapped))
}

/// Whether the two fights of a pair are one fight played twice: A and B swapped sides between
/// them, and side by side they have the same winner, turns, operations, AI runs, most
/// expensive run, errors and (battle royales) finishing ranks. Since a pair's fights differ
/// only by which AI controls which side, that is what AIs making the same moves produce;
/// AIs that differ anywhere in the fight (even by a few operations) do not.
pub fn mirrored(pair: &[FightRow; 2]) -> bool {
    let [x, y] = pair;
    x.swapped != y.swapped
        && (x.ai_side1, x.ai_side2) == (y.ai_side2, y.ai_side1)
        && (x.pair_index, x.seed) == (y.pair_index, y.seed)
        && x.winner == y.winner
        && x.turns == y.turns
        && x.ops == y.ops
        && x.runs == y.runs
        && x.max_ops == y.max_ops
        && x.errors == y.errors
        && x.ranks == y.ranks
}

fn ratio(a: i64, b: i64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 / b as f64 }
}

impl<'a> Arena<'a> {
    /// An arena on `threads` workers (0: all CPUs), registering the data and engine versions.
    pub fn new(
        ledger: &'a mut Ledger,
        data: &'a GameData,
        threads: usize,
        mode: Mode,
        cancel: Cancel,
    ) -> Result<Self, Error> {
        let engine = crate::data::engine_version();
        let data_version_id = ledger.data_version_id(&data.version)?;
        let engine_version_id = ledger.engine_version_id(&engine)?;
        let batch = Batch::new(threads).map_err(|e| Error::Run(e.to_string()))?;
        Ok(Arena {
            ledger,
            batch,
            data,
            data_version_id,
            engine_version_id,
            engine,
            mode,
            plugins: AiPlugins::new(),
            cancel,
            progress: None,
            remote: None,
        })
    }

    /// Plays pairs through `remote` (distributed workers) instead of this arena's threads.
    /// Matches stay decided here, in pair order: results are the same.
    pub fn set_remote(&mut self, remote: impl RemotePairs + 'a) {
        self.remote = Some(Box::new(remote));
    }

    /// Whether pairs are played through a remote.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Called from the workers after each fight.
    pub fn set_progress(&mut self, f: impl Fn(Progress) + Sync + Send + 'a) {
        self.progress = Some(Box::new(f));
    }

    /// Worker threads.
    pub fn threads(&self) -> usize {
        self.batch.threads()
    }

    /// The ledger.
    pub fn ledger(&mut self) -> &mut Ledger {
        self.ledger
    }

    /// The engine version results are tagged with.
    pub fn engine(&self) -> &EngineVersion {
        &self.engine
    }

    /// How the AIs run.
    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    /// The game data fights are played with.
    pub fn data(&self) -> &GameData {
        self.data
    }

    /// Loads an AI from the ledger and checks that it compiles.
    /// `native:<spec>` names a native AI (`lab-search`), recorded as a pseudo-bundle.
    pub fn load_ai(&mut self, reference: &str) -> Result<LoadedAi, Error> {
        if let Some(spec) = reference.strip_prefix(crate::native::PREFIX) {
            return crate::native::load_reference(self.ledger, &self.engine, spec);
        }
        let record = self.ledger.ai(reference)?;
        let bundle = self.ledger.ai_bundle(record.id)?;
        if crate::native::is_native(&record) {
            return crate::native::load_record(record, bundle, &self.engine);
        }
        let ai = leekwars_scenario::Ai {
            entry: Some(bundle.entry.clone()),
            files: bundle.files,
            code: None,
            version: bundle.version,
            strict: bundle.strict,
        };
        let source = ai.source().map_err(|e| Error::Ai(e.to_string()))?;
        if let Some(e) = leekwars_ls::compile(&source).error {
            return Err(Error::Ai(format!(
                "AI `{}` does not compile: {e}",
                record.label()
            )));
        }
        Ok(LoadedAi { record, ai, source })
    }

    /// Loads a suite from the ledger and checks its data requirement.
    pub fn load_suite(&mut self, reference: &str) -> Result<(SuiteRecord, Suite), Error> {
        let record = self.ledger.suite(reference)?;
        let suite = Suite::from_json(&record.content)?;
        if let Some(required) = &suite.data
            && *required != self.data.version.master_version
        {
            return Err(Error::Data(format!(
                "suite `{}` needs game data {required}, loaded {}",
                suite.name, self.data.version.master_version
            )));
        }
        Ok((record, suite))
    }

    /// Gets AIs ready to play: in plugin mode, compiles the missing plugins in parallel (a
    /// tuner's whole population at once); nothing in the other modes.
    pub fn prepare(&mut self, ais: &[&LoadedAi]) -> Result<(), Error> {
        let Mode::Plugin { cache } = &self.mode else {
            return Ok(());
        };
        if self.remote.is_some() {
            // Workers compile their own plugins.
            return Ok(());
        }
        let mut missing: Vec<AiSource> = Vec::new();
        for a in ais.iter().filter(|a| crate::native::spec_of(a).is_none()) {
            if self.plugins.get(&a.source).is_none() && !missing.contains(&a.source) {
                missing.push(a.source.clone());
            }
        }
        if !missing.is_empty() {
            let dir = cache.join(self.engine.key());
            let built = self
                .batch
                .compile_plugins(&missing, &dir)
                .map_err(|e| Error::Ai(e.to_string()))?;
            for source in &missing {
                if let Some(p) = built.get(source) {
                    self.plugins.insert(source.clone(), p.to_path_buf());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn ai_mode(&mut self, ais: [&LoadedAi; 2]) -> Result<AiMode, Error> {
        self.prepare(&ais)?;
        Ok(match &self.mode {
            Mode::Interpreter => AiMode::Interpreter,
            Mode::Jit => AiMode::Jit,
            Mode::Plugin { .. } => AiMode::Plugins(self.plugins.clone()),
        })
    }

    /// Plays pairs `start..start + count`: both fights of each, A on side 1 then on side 2.
    /// `None` for pairs not completed (cancelled).
    #[allow(clippy::too_many_arguments)]
    fn play_pairs(
        &self,
        a: &LoadedAi,
        b: &LoadedAi,
        suite: &Suite,
        start: u32,
        count: u32,
        cores: Cores,
        mode: &AiMode,
    ) -> Result<Vec<Option<[FightRow; 2]>>, Error> {
        let specs: Vec<PairSpec> = (start..start + count).map(|i| suite.pair(i)).collect();
        let scenarios: Vec<_> = specs
            .iter()
            .flat_map(|p| suite.pair_scenarios(p, &a.ai, &b.ai, cores))
            .collect();
        let control = Control {
            progress: self.progress.as_deref().map(|f| f as _),
            cancel: Some(&self.cancel),
        };
        let natives = [crate::native::spec_of(a), crate::native::spec_of(b)];
        let played: Vec<crate::royale::Played> = if suite.fight_type.is_royale() {
            if natives.iter().any(Option::is_some) {
                return Err(Error::Ai("native AIs do not play battle royales".into()));
            }
            crate::royale::play(&self.batch, &scenarios, &self.data.catalog, mode, &control)
        } else if natives.iter().any(Option::is_some) {
            let [na, nb] = natives;
            let sides: Vec<_> = specs
                .iter()
                .flat_map(|_| [[na.clone(), nb.clone()], [nb.clone(), na.clone()]])
                .collect();
            crate::native::play(
                &self.batch,
                &scenarios,
                &sides,
                &self.data.catalog,
                mode,
                &control,
            )
            .into_iter()
            .map(|outcome| crate::royale::Played {
                outcome,
                ranks: None,
            })
            .collect()
        } else {
            crate::royale::play(&self.batch, &scenarios, &self.data.catalog, mode, &control)
        };
        let mut out = Vec::with_capacity(specs.len());
        for (p, pair) in specs.iter().zip(played.chunks(2)) {
            let mut rows = Vec::with_capacity(2);
            for (swapped, o) in [false, true].into_iter().zip(pair) {
                match &o.outcome {
                    Outcome::Done(s) => rows.push(fight_row(
                        p,
                        swapped,
                        suite,
                        a.record.id,
                        b.record.id,
                        s,
                        o.ranks.clone(),
                    )),
                    Outcome::Failed(e) => {
                        return Err(Error::Run(format!("pair {} fight failed: {e}", p.index)));
                    }
                    Outcome::Cancelled => {}
                }
            }
            out.push(<[FightRow; 2]>::try_from(rows).ok());
        }
        Ok(out)
    }

    /// Plays a match of `a` against `b` on a suite, storing fights round by round.
    pub fn run_match(
        &mut self,
        a: &LoadedAi,
        b: &LoadedAi,
        suite_ref: &SuiteRecord,
        suite: &Suite,
        options: &MatchOptions,
        observer: &mut dyn FnMut(&MatchProgress),
    ) -> Result<MatchReport, Error> {
        self.run_match_from(a, b, suite_ref, suite, options, 0, observer)
    }

    /// [`Arena::run_match`] on the suite's pairs `first_pair`, `first_pair + 1`, … instead of
    /// `0, 1, …`: disjoint pair ranges are independent samples of the same suite (a tuner's
    /// iterations, a held-out confirmation). Fight rows keep the real pair index.
    #[allow(clippy::too_many_arguments)]
    pub fn run_match_from(
        &mut self,
        a: &LoadedAi,
        b: &LoadedAi,
        suite_ref: &SuiteRecord,
        suite: &Suite,
        options: &MatchOptions,
        first_pair: u32,
        observer: &mut dyn FnMut(&MatchProgress),
    ) -> Result<MatchReport, Error> {
        if u64::from(first_pair) + u64::from(options.max_pairs) > i32::MAX as u64 {
            return Err(Error::Run(format!(
                "pairs {first_pair}+{} exceed the ledger's pair index range",
                options.max_pairs
            )));
        }
        if self.remote.is_some()
            && (crate::native::spec_of(a).is_some() || crate::native::spec_of(b).is_some())
        {
            return Err(Error::Ai(
                "native AIs play on the coordinator only (no distributed workers)".into(),
            ));
        }
        if self.remote.is_some() && !options.cores.is_none() {
            return Err(Error::Run(
                "cores overrides play on the coordinator only (no distributed workers)".into(),
            ));
        }
        if let Some(c) = [options.cores.a, options.cores.b]
            .into_iter()
            .flatten()
            .find(|&c| c < 1)
        {
            return Err(Error::Run(format!(
                "cores override {c}: a leek has at least 1 core"
            )));
        }
        let mode = self.ai_mode([a, b])?;
        let kind = if options.test.is_some() {
            MatchKind::Sprt
        } else {
            MatchKind::Fixed
        };
        let match_id = self.ledger.create_match(&NewMatch {
            kind,
            ai_a: a.record.id,
            ai_b: b.record.id,
            suite_id: suite_ref.id,
            data_version_id: self.data_version_id,
            engine_version_id: self.engine_version_id,
            ai_mode: self.mode.name().to_owned(),
            threads: i32::try_from(self.threads_recorded()).unwrap_or(i32::MAX),
            params: {
                let mut params = serde_json::to_value(options).unwrap_or_default();
                if first_pair > 0
                    && let Some(map) = params.as_object_mut()
                {
                    map.insert("first_pair".into(), first_pair.into());
                }
                if self.remote.is_some()
                    && let Some(map) = params.as_object_mut()
                {
                    map.insert("distributed".into(), true.into());
                }
                params
            },
        })?;
        let started = Instant::now();
        let royale = suite.fight_type.is_royale();
        let mut test = options.test.map(if royale {
            SequentialTest::continuous
        } else {
            SequentialTest::new
        });
        let mut tally = Tally {
            scores: royale.then(ScoreSample::default),
            ..Tally::default()
        };
        let mut next = 0u32;
        let mut verdict = None;
        let round = options.round.max(1);
        let same_after = options.same_after.filter(|&k| k > 0);
        // Every pair so far a mirror (while the check is on).
        let mut all_mirrored = same_after.is_some();
        let status = loop {
            if self.cancel.is_cancelled() {
                break MatchStatus::Cancelled;
            }
            let mut count = round.min(options.max_pairs.saturating_sub(next));
            if all_mirrored && let Some(k) = same_after.filter(|&k| next < k) {
                // Look again right at the `same_after`th pair.
                count = count.min(k - next);
            }
            if count == 0 {
                break MatchStatus::Undecided;
            }
            let played = match &mut self.remote {
                Some(remote) => remote.play_pairs(
                    &mut *self.ledger,
                    &PairsRequest {
                        match_id,
                        a,
                        b,
                        suite_id: suite_ref.id,
                        suite,
                        start: first_pair + next,
                        count,
                        end: first_pair + options.max_pairs,
                        mode: &self.mode,
                        data_version_id: self.data_version_id,
                        engine_version_id: self.engine_version_id,
                        cancel: &self.cancel,
                    },
                ),
                None => {
                    self.play_pairs(a, b, suite, first_pair + next, count, options.cores, &mode)
                }
            };
            let pairs = match played {
                Ok(p) => p,
                Err(e) => {
                    let summary = serde_json::json!({ "error": e.to_string() });
                    self.ledger
                        .finish_match(match_id, MatchStatus::Failed, None, &summary)?;
                    if let Some(remote) = &mut self.remote {
                        remote.finish_match(&mut *self.ledger, match_id)?;
                    }
                    return Err(e);
                }
            };
            let mut rows = Vec::new();
            let mut incomplete = false;
            for pair in pairs {
                let Some(pair) = pair else {
                    incomplete = true;
                    break;
                };
                tally.add(&pair);
                rows.extend(pair.iter().cloned());
                next += 1;
                if let Some(t) = &mut test {
                    let points = a_points(&pair[0]) + a_points(&pair[1]);
                    if let Some(v) = t.push(points) {
                        verdict = Some(v);
                        break;
                    }
                }
                if all_mirrored {
                    all_mirrored = mirrored(&pair);
                    if all_mirrored && same_after.is_some_and(|k| next >= k) {
                        verdict = Some(Verdict::Identical);
                        break;
                    }
                }
            }
            self.ledger.add_fights(match_id, &rows)?;
            let elapsed = started.elapsed().as_secs_f64();
            observer(&MatchProgress {
                pairs: tally.test_counts.pairs(),
                estimate: tally.estimate(),
                llr: test.as_ref().map(SequentialTest::llr),
                bounds: test.as_ref().map(|t| t.params.sprt.bounds()),
                fights_per_s: 2.0 * tally.test_counts.pairs() as f64 / elapsed.max(1e-9),
            });
            if verdict.is_some() {
                break MatchStatus::Decided;
            }
            if incomplete {
                break MatchStatus::Cancelled;
            }
        };
        let elapsed = started.elapsed().as_secs_f64();
        let pairs = tally.test_counts.pairs();
        let fights = 2 * pairs;
        let report = MatchReport {
            match_id,
            a: a.label(),
            a_hash: a.record.hash.clone(),
            b: b.label(),
            b_hash: b.record.hash.clone(),
            suite: suite.name.clone(),
            suite_hash: suite_ref.hash.clone(),
            fight_type: suite.fight_type.name().to_owned(),
            kind,
            cores: options.cores,
            status,
            verdict,
            verdict_text: verdict.map(|v| match &options.test {
                Some(t) => v.describe_for(&a.label(), &b.label(), &t.sprt),
                None => v.describe(&a.label(), &b.label()),
            }),
            test: options.test,
            pairs,
            fights,
            wins: tally.wins,
            draws: tally.draws,
            losses: tally.losses,
            pentanomial: tally.test_counts,
            scores: tally.scores.clone(),
            royale: tally.royale(),
            chests: (tally.chests.fights > 0).then_some(tally.chests),
            estimate: tally.estimate(),
            llr: test.as_ref().map(SequentialTest::llr),
            bounds: test.as_ref().map(|t| t.params.sprt.bounds()),
            avg_turns: ratio(tally.turns as i64, fights as i64),
            a_ops_per_turn: ratio(tally.ops[0], tally.runs[0]),
            b_ops_per_turn: ratio(tally.ops[1], tally.runs[1]),
            a_max_ops: tally.max_ops[0],
            b_max_ops: tally.max_ops[1],
            a_errors: tally.errors[0],
            b_errors: tally.errors[1],
            elapsed_s: elapsed,
            fights_per_s: fights as f64 / elapsed.max(1e-9),
            threads: self.threads_recorded(),
            ai_mode: self.mode.name().to_owned(),
            data_version: self.data.version.key(),
            engine_version: self.engine.key(),
        };
        let summary = serde_json::to_value(&report).unwrap_or_default();
        if let Some(remote) = &mut self.remote {
            remote.finish_match(&mut *self.ledger, match_id)?;
        }
        self.ledger
            .finish_match(match_id, status, report.verdict_text.as_deref(), &summary)?;
        Ok(report)
    }

    /// Threads recorded with a match: this arena's, 0 when pairs are played by workers.
    fn threads_recorded(&self) -> usize {
        if self.remote.is_some() {
            0
        } else {
            self.batch.threads()
        }
    }
}

/// The ledger row of a fight of pair `p` of a match of `a` against `b` (`swapped`: B on side
/// 1), from its summary and, for a battle royale, the ranks of its leeks. Workers playing a
/// match's pairs elsewhere build rows with it too.
pub fn fight_row(
    p: &PairSpec,
    swapped: bool,
    suite: &Suite,
    a: i64,
    b: i64,
    s: &FightSummary,
    ranks: Option<Vec<i16>>,
) -> FightRow {
    let (side1, side2) = if swapped { (b, a) } else { (a, b) };
    let royale = suite.fight_type.is_royale();
    let t = if royale {
        // A side is every other slot (each slot its own engine team).
        [0, 1].map(|side| {
            let mut t = leekwars_batch::TeamTotals::default();
            for e in s.entities.iter().filter(|e| !e.chest && e.team % 2 == side) {
                t.ops += e.ops;
                t.ai_runs += e.ai_runs;
                t.max_run_ops = t.max_run_ops.max(e.max_run_ops);
                t.summon_ops += e.summon_ops;
                t.errors += e.errors;
            }
            t
        })
    } else {
        [s.team_totals(0), s.team_totals(1)]
    };
    FightRow {
        pair_index: i32::try_from(p.index).unwrap_or(i32::MAX),
        swapped,
        seed: p.seed,
        fight_type: suite.fight_type.name().to_owned(),
        ai_side1: side1,
        ai_side2: side2,
        winner: match s.winner {
            w if w >= 0 && royale => 1 + (w % 2) as i16,
            0 => 1,
            1 => 2,
            _ => 0,
        },
        turns: s.turns,
        ops: [t[0].ops, t[1].ops],
        runs: [
            i32::try_from(t[0].ai_runs).unwrap_or(i32::MAX),
            i32::try_from(t[1].ai_runs).unwrap_or(i32::MAX),
        ],
        max_ops: [t[0].max_run_ops, t[1].max_run_ops],
        errors: [
            i32::try_from(t[0].errors).unwrap_or(i32::MAX),
            i32::try_from(t[1].errors).unwrap_or(i32::MAX),
        ],
        duration_us: i64::try_from(s.elapsed.as_micros()).unwrap_or(i64::MAX),
        ranks: ranks.filter(|_| royale),
        chests: chest_outcome(s, royale),
    }
}

/// The chests of a fight and the side of their killers (battle royales: side 1 is the even
/// slots, each slot its own engine team); `None` without chests.
fn chest_outcome(s: &FightSummary, royale: bool) -> Option<ChestOutcome> {
    let mut out = ChestOutcome::default();
    for chest in s.entities.iter().filter(|e| e.chest) {
        out.count = out.count.saturating_add(1);
        let killer = chest
            .killer
            .and_then(|k| s.entities.get(k))
            .filter(|k| !k.chest && chest.life <= 0);
        let side = killer.and_then(|k| match k.team {
            t if royale => Some(t % 2),
            t @ (0 | 1) => Some(t),
            _ => None,
        });
        if let Some(side) = side {
            out.killed[side] = out.killed[side].saturating_add(1);
        }
    }
    for leek in s.entities.iter().filter(|e| !e.chest && e.life <= 0) {
        let by_chest = leek
            .killer
            .and_then(|k| s.entities.get(k))
            .is_some_and(|k| k.chest);
        let side = if royale {
            leek.team % 2
        } else {
            leek.team.min(1)
        };
        if by_chest {
            out.victims[side] = out.victims[side].saturating_add(1);
        }
    }
    (out.count > 0).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pair 3's fight with A (id 1) against B (id 2), `swapped` or not.
    fn fight(swapped: bool) -> FightRow {
        FightRow {
            pair_index: 3,
            swapped,
            seed: 77,
            fight_type: "team".into(),
            ai_side1: if swapped { 2 } else { 1 },
            ai_side2: if swapped { 1 } else { 2 },
            winner: 1,
            turns: 17,
            ops: [1_200_000, 950_000],
            runs: [40, 38],
            max_ops: [60_000, 51_000],
            errors: [0, 0],
            duration_us: 1234,
            ranks: None,
            chests: None,
        }
    }

    #[test]
    fn mirrored_pairs() {
        let pair = [fight(false), fight(true)];
        assert!(mirrored(&pair));
        // Wall time is not part of the fight.
        let mut p = pair.clone();
        p[1].duration_us = 999_999;
        assert!(mirrored(&p));
        // Each difference breaks the mirror, however small.
        let changes: [fn(&mut FightRow); 10] = [
            |f| f.winner = 2,
            |f| f.winner = 0,
            |f| f.turns += 1,
            |f| f.ops[0] += 1,
            |f| f.ops[1] -= 1,
            |f| f.runs[1] += 1,
            |f| f.max_ops[0] += 1,
            |f| f.errors[1] = 1,
            |f| f.ranks = Some(vec![1, 2]),
            |f| f.seed += 1,
        ];
        for change in changes {
            let mut p = pair.clone();
            change(&mut p[1]);
            assert!(!mirrored(&p));
        }
        // The same AI on the same side twice is not a pair of a match.
        assert!(!mirrored(&[fight(false), fight(false)]));
        // Same result but the sides' operations exchanged: A did on side 1 what B did on side 2.
        let mut p = pair.clone();
        p[1].ops.swap(0, 1);
        assert!(!mirrored(&p));
        // Battle royales: the same ranks slot by slot.
        let mut p = pair.clone();
        for f in &mut p {
            f.ranks = Some(vec![2, 1, 4, 3]);
        }
        assert!(mirrored(&p));
        p[1].ranks = Some(vec![1, 2, 4, 3]);
        assert!(!mirrored(&p));
    }
}
