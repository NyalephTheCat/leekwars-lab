//! Scoring builds against builds: paired fights with one fixed AI driving both sides.
//!
//! A pair is two fights on the same seed with the builds swapped between the sides (the AI is
//! the same on both), which cancels side and start-order effects (the lab's B-006, with
//! builds in place of AIs). Scenarios come from the pool suite's settings (context, turn
//! limit) through [`Suite::scenario`], so leek names and ids depend on the slot only.

use std::path::PathBuf;

use lab_arena::stats::{Estimate, Pentanomial};
use lab_arena::suite::{Build, FightKind, PairSpec, Pairing, Suite};
use lab_arena::{LoadedAi, Mode};
use lab_ledger::Ledger;
use leekwars_batch::{AiMode, Batch, Cancel, Control, Outcome, Progress};
use leekwars_engine::catalog::Catalog;
use serde::{Deserialize, Serialize};

use crate::Error;

/// Loads an AI of the ledger and checks that it compiles.
pub fn load_ai(ledger: &mut Ledger, reference: &str) -> Result<LoadedAi, Error> {
    let record = ledger.ai(reference)?;
    let bundle = ledger.ai_bundle(record.id)?;
    let ai = leekwars_scenario::Ai {
        entry: Some(bundle.entry.clone()),
        files: bundle.files,
        code: None,
        version: bundle.version,
        strict: bundle.strict,
    };
    let source = ai.source().map_err(|e| Error::Run(e.to_string()))?;
    if let Some(e) = leekwars_ls::compile(&source).error {
        return Err(Error::Run(format!(
            "AI `{}` does not compile: {e}",
            record.label()
        )));
    }
    Ok(LoadedAi { record, ai, source })
}

/// An AI from its source files, without a ledger (screening-only use, e.g. the manager's
/// re-optimisation after a level-up): it is checked to compile and gets a ledger-like record
/// (id 0, the bundle hash, `name`).
pub fn ai_from_source(
    name: &str,
    files: std::collections::BTreeMap<String, String>,
    entry: &str,
    version: u8,
    strict: bool,
) -> Result<LoadedAi, Error> {
    let bundle = lab_ledger::AiBundle {
        files: files.clone(),
        entry: entry.to_owned(),
        version,
        strict,
    };
    let ai = leekwars_scenario::Ai {
        entry: Some(entry.to_owned()),
        files,
        code: None,
        version,
        strict,
    };
    let source = ai.source().map_err(|e| Error::Run(e.to_string()))?;
    if let Some(e) = leekwars_ls::compile(&source).error {
        return Err(Error::Run(format!("AI `{name}` does not compile: {e}")));
    }
    let size = bundle.files.values().map(String::len).sum::<usize>();
    let record = lab_ledger::AiRecord {
        id: 0,
        hash: bundle.hash(),
        entry: entry.to_owned(),
        version,
        strict,
        names: vec![name.to_owned()],
        files: i64::try_from(bundle.files.len()).unwrap_or(i64::MAX),
        size: i64::try_from(size).unwrap_or(i64::MAX),
        created_at: String::new(),
        source: None,
    };
    Ok(LoadedAi { record, ai, source })
}

/// The fight settings (context, turn limit) of a suite-less evaluation: garden, 64 turns.
pub fn default_settings() -> Suite {
    Suite {
        format: lab_arena::suite::FORMAT,
        name: "evaluation".into(),
        description: String::new(),
        fight_type: FightKind::Solo,
        context: "garden".into(),
        team_size: 1,
        players: None,
        max_turns: 64,
        seed: 0,
        pairing: Pairing::Mirror,
        level_gap: 0,
        data: None,
        builds: Vec::new(),
        provenance: None,
        compositions: Vec::new(),
        chests: None,
    }
}

/// One pair to play: build `a` against build `b` (indices into the builds given), on `seed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    /// The build scored.
    pub a: usize,
    /// Its opponent.
    pub b: usize,
    /// Engine seed of both fights.
    pub seed: i32,
}

/// One pair between two sides of several leeks (farmer and team fights): `a` (the side
/// scored) against `b`, indices into the builds given, on `seed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidePair {
    /// The side scored.
    pub a: Vec<usize>,
    /// Its opponents.
    pub b: Vec<usize>,
    /// Engine seed of both fights.
    pub seed: i32,
}

/// Results of a build over pairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    /// Pair outcomes (A's points per pair, 0 to 2).
    pub pentanomial: Pentanomial,
    /// Fights won.
    pub wins: u64,
    /// Fights drawn.
    pub draws: u64,
    /// Fights lost.
    pub losses: u64,
}

impl Score {
    /// Adds a pair: A's points in each fight.
    pub fn add(&mut self, fights: [f64; 2]) {
        for p in fights {
            if p > 0.75 {
                self.wins += 1;
            } else if p < 0.25 {
                self.losses += 1;
            } else {
                self.draws += 1;
            }
        }
        self.pentanomial.add(fights[0] + fights[1]);
    }

    /// Adds another score.
    pub fn merge(&mut self, other: &Score) {
        for k in 0..5 {
            self.pentanomial.0[k] += other.pentanomial.0[k];
        }
        self.wins += other.wins;
        self.draws += other.draws;
        self.losses += other.losses;
    }

    /// Pairs.
    pub fn pairs(&self) -> u64 {
        self.pentanomial.pairs()
    }

    /// Points.
    pub fn points(&self) -> f64 {
        self.pentanomial.points()
    }

    /// Mean score per fight (0.5 without pairs).
    pub fn fitness(&self) -> f64 {
        let n = self.pairs();
        if n == 0 {
            0.5
        } else {
            self.points() / (2 * n) as f64
        }
    }

    /// Score with its 95 % interval.
    pub fn estimate(&self) -> Estimate {
        self.pentanomial.estimate()
    }
}

/// Plays builds against builds with one AI on both sides.
pub struct Evaluator<'a> {
    batch: Batch,
    catalog: &'a Catalog,
    ai: LoadedAi,
    opponent: Option<LoadedAi>,
    mode: AiMode,
    settings: Suite,
    cancel: Cancel,
    progress: Option<Box<dyn Fn(Progress) + Sync + Send + 'a>>,
    fights: u64,
}

impl std::fmt::Debug for Evaluator<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Evaluator")
            .field("ai", &self.ai.label())
            .field("opponent", &self.opponent.as_ref().map(LoadedAi::label))
            .field("threads", &self.batch.threads())
            .field("fights", &self.fights)
            .finish_non_exhaustive()
    }
}

impl<'a> Evaluator<'a> {
    /// An evaluator on `threads` workers (0: all CPUs). `settings` gives the fight context and
    /// turn limit (usually the pool suite); fights are solo whatever its type. Native plugins
    /// are compiled into `mode`'s cache when needed.
    pub fn new(
        catalog: &'a Catalog,
        ai: LoadedAi,
        mode: &Mode,
        threads: usize,
        settings: &Suite,
        cancel: Cancel,
    ) -> Result<Self, Error> {
        Self::with_opponent(catalog, ai, None, mode, threads, settings, cancel)
    }

    /// An evaluator where the scored build (`a` of each [`Pair`]) is driven by `ai` and its
    /// opponent by `opponent` (`None`: `ai` too) — e.g. our leek's AI against the AI real
    /// opponents are modelled with.
    pub fn with_opponent(
        catalog: &'a Catalog,
        ai: LoadedAi,
        opponent: Option<LoadedAi>,
        mode: &Mode,
        threads: usize,
        settings: &Suite,
        cancel: Cancel,
    ) -> Result<Self, Error> {
        let batch = Batch::new(threads).map_err(|e| Error::Run(e.to_string()))?;
        let mode = match mode {
            Mode::Interpreter => AiMode::Interpreter,
            Mode::Jit => AiMode::Jit,
            Mode::Plugin { cache } => {
                let dir: PathBuf = cache.join(lab_arena::engine_version().key());
                let mut sources = vec![ai.source.clone()];
                sources.extend(opponent.iter().map(|o| o.source.clone()));
                let plugins = batch
                    .compile_plugins(&sources, &dir)
                    .map_err(|e| Error::Run(format!("{}: {}", e.entry, e.message)))?;
                AiMode::Plugins(plugins)
            }
        };
        let settings = Suite {
            fight_type: FightKind::Solo,
            team_size: 1,
            pairing: Pairing::Mirror,
            builds: Vec::new(),
            provenance: None,
            compositions: Vec::new(),
            ..settings.clone()
        };
        Ok(Evaluator {
            batch,
            catalog,
            ai,
            opponent,
            mode,
            settings,
            cancel,
            progress: None,
            fights: 0,
        })
    }

    /// Called from the workers after each fight.
    pub fn set_progress(&mut self, f: impl Fn(Progress) + Sync + Send + 'a) {
        self.progress = Some(Box::new(f));
    }

    /// The AI driving both sides.
    pub fn ai(&self) -> &LoadedAi {
        &self.ai
    }

    /// Worker threads.
    pub fn threads(&self) -> usize {
        self.batch.threads()
    }

    /// Fights played so far.
    pub fn fights(&self) -> u64 {
        self.fights
    }

    /// Whether a cancellation was requested.
    pub fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    /// Plays pairs: for each, `a`'s points in the fight where it plays side 1 and in the one
    /// where it plays side 2. `None` for pairs not completed (cancelled).
    pub fn play(
        &mut self,
        builds: &[Build],
        pairs: &[Pair],
    ) -> Result<Vec<Option<[f64; 2]>>, Error> {
        let sides: Vec<SidePair> = pairs
            .iter()
            .map(|p| SidePair {
                a: vec![p.a],
                b: vec![p.b],
                seed: p.seed,
            })
            .collect();
        self.play_sides(FightKind::Solo, builds, &sides)
    }

    /// Plays pairs of sides in fights of `kind` (solo: one leek per side; farmer: each side
    /// one farmer; team: one farmer per leek): for each, side `a`'s points when it plays side
    /// 1 and when it plays side 2. Our AI drives every leek of `a`, the opponent AI every
    /// leek of `b`. `None` for pairs not completed (cancelled).
    pub fn play_sides(
        &mut self,
        kind: FightKind,
        builds: &[Build],
        pairs: &[SidePair],
    ) -> Result<Vec<Option<[f64; 2]>>, Error> {
        let team_size = pairs
            .iter()
            .map(|p| p.a.len().max(p.b.len()))
            .max()
            .unwrap_or(1)
            .max(1);
        if kind == FightKind::Solo && team_size > 1 {
            return Err(Error::Run("solo fights have one leek per side".into()));
        }
        if kind == FightKind::BattleRoyale {
            return Err(Error::Run(
                "loadout evaluations play two-sided fights, not battle royales".into(),
            ));
        }
        let suite = Suite {
            fight_type: kind,
            team_size,
            builds: builds.to_vec(),
            ..self.settings.clone()
        };
        let ai = &self.ai.ai;
        let opp = self.opponent.as_ref().map_or(ai, |o| &o.ai);
        let scenarios: Vec<_> = pairs
            .iter()
            .enumerate()
            .flat_map(|(k, p)| {
                let index = u32::try_from(k).unwrap_or(u32::MAX);
                [
                    suite.scenario(
                        &PairSpec {
                            index,
                            seed: p.seed,
                            builds: [p.a.clone(), p.b.clone()],
                            chests: Vec::new(),
                        },
                        [ai, opp],
                    ),
                    suite.scenario(
                        &PairSpec {
                            index,
                            seed: p.seed,
                            builds: [p.b.clone(), p.a.clone()],
                            chests: Vec::new(),
                        },
                        [opp, ai],
                    ),
                ]
            })
            .collect();
        let control = Control {
            progress: self.progress.as_deref().map(|f| f as _),
            cancel: Some(&self.cancel),
        };
        let outcomes = self
            .batch
            .run(&scenarios, self.catalog, &self.mode, &control);
        let mut out = Vec::with_capacity(pairs.len());
        for (p, fights) in pairs.iter().zip(outcomes.chunks(2)) {
            let mut points = [0.0; 2];
            let mut complete = true;
            for (side, o) in fights.iter().enumerate() {
                match o {
                    Outcome::Done(s) => {
                        self.fights += 1;
                        // Engine winner: team index 0 or 1, anything else a draw.
                        points[side] = match s.winner {
                            w if usize::try_from(w).ok() == Some(side) => 1.0,
                            0 | 1 => 0.0,
                            _ => 0.5,
                        };
                    }
                    Outcome::Failed(e) => {
                        return Err(Error::Run(format!(
                            "fight of {:?} against {:?} (seed {}) failed: {e}",
                            p.a, p.b, p.seed
                        )));
                    }
                    Outcome::Cancelled => complete = false,
                }
            }
            out.push(complete.then_some(points));
        }
        Ok(out)
    }

    /// Scores every build of `candidates` against every build of `opponents` on every seed:
    /// `scores[i][j]` is candidate `i` against opponent `j`. `None` when cancelled.
    pub fn score_matrix(
        &mut self,
        candidates: &[Build],
        opponents: &[Build],
        seeds: &[i32],
    ) -> Result<Option<Vec<Vec<Score>>>, Error> {
        let mut builds = candidates.to_vec();
        builds.extend(opponents.iter().cloned());
        let n = candidates.len();
        let mut pairs = Vec::new();
        for a in 0..n {
            for b in 0..opponents.len() {
                for &seed in seeds {
                    pairs.push(Pair { a, b: n + b, seed });
                }
            }
        }
        let results = self.play(&builds, &pairs)?;
        let mut scores = vec![vec![Score::default(); opponents.len()]; n];
        for (p, r) in pairs.iter().zip(results) {
            let Some(r) = r else {
                return Ok(None);
            };
            scores[p.a][p.b - n].add(r);
        }
        Ok(Some(scores))
    }

    /// Scores every candidate against the whole opponent list (all opponents and seeds
    /// merged). `None` when cancelled.
    pub fn score(
        &mut self,
        candidates: &[Build],
        opponents: &[Build],
        seeds: &[i32],
    ) -> Result<Option<Vec<Score>>, Error> {
        Ok(self.score_matrix(candidates, opponents, seeds)?.map(|m| {
            m.into_iter()
                .map(|row| {
                    let mut s = Score::default();
                    for x in &row {
                        s.merge(x);
                    }
                    s
                })
                .collect()
        }))
    }
}
