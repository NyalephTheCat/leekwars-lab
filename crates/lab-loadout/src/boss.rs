//! Boss fights: a party of builds, one AI driving every leek, against a boss's mobs
//! (`leekwars-boss`, through the scenario's `boss` field); the win rate over seeds, and a
//! local search of the party's items under the account's means.
//!
//! A boss fight has one side only, so there are no pairs: the estimate is a plain win rate
//! (Wilson interval). Candidates are compared on the same seeds (common random numbers), and a
//! neighbour must also beat the incumbent on fresh seeds before it replaces it.

use std::path::PathBuf;

use lab_arena::suite::Build;
use lab_arena::{LoadedAi, Mode};
use leekwars_batch::{AiMode, Batch, Cancel, Control, Outcome, Progress};
use leekwars_engine::catalog::Catalog;
use leekwars_scenario::{Ai, Code, Entity, Scenario, Team};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::generate::Rng;
use crate::items::Items;
use crate::loadout::Loadout;
use crate::plan::{Freedom, neighbour};

/// The boss fight of `builds` (slots in order) driven by `ai`, on `seed`.
pub fn scenario(boss: &str, builds: &[Build], ai: &Ai, seed: i32, max_turns: i32) -> Scenario {
    let entities = builds
        .iter()
        .enumerate()
        .map(|(k, b)| Entity {
            kind: None,
            chest: None,
            loot: None,
            id: Some(k as i64 + 1),
            name: Some(if b.name.is_empty() {
                format!("L{}", k + 1)
            } else {
                b.name.clone()
            }),
            farmer: Some(1),
            level: b.level,
            life: b.life,
            tp: b.tp,
            mp: b.mp,
            strength: b.strength,
            wisdom: b.wisdom,
            agility: b.agility,
            resistance: b.resistance,
            science: b.science,
            magic: b.magic,
            frequency: b.frequency,
            cores: b.cores,
            ram: b.ram,
            weapons: b.weapons.clone(),
            chips: b.chips.clone(),
            cell: None,
            ai: Some(ai.clone()),
            registers: None,
        })
        .collect();
    Scenario {
        id: serde_json::Value::from(format!("boss/{boss}/{seed}")),
        context: Code::Name("garden".into()),
        seed,
        max_turns,
        teams: vec![Team {
            id: 0,
            name: None,
            entities,
        }],
        boss: Some(Code::Name(boss.to_owned())),
        ..Scenario::default()
    }
}

/// Results of a party against a boss.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BossScore {
    /// Fights played.
    pub fights: u64,
    /// Fights won (every mob dead).
    pub wins: u64,
    /// Sum of the turns of the won fights.
    pub win_turns: u64,
    /// Sum of the leeks alive at the end (all fights).
    pub survivors: u64,
    /// Sum of the turns of the lost fights (how long the party held).
    #[serde(default)]
    pub loss_turns: u64,
}

impl BossScore {
    /// Win rate.
    pub fn rate(&self) -> f64 {
        self.wins as f64 / self.fights.max(1) as f64
    }

    /// Wilson 95 % interval of the win rate.
    pub fn interval(&self) -> (f64, f64) {
        let n = self.fights as f64;
        if n == 0.0 {
            return (0.0, 1.0);
        }
        let z = 1.96f64;
        let p = self.rate();
        let d = 1.0 + z * z / n;
        let c = (p + z * z / (2.0 * n)) / d;
        let h = z * ((p * (1.0 - p) + z * z / (4.0 * n)) / n).sqrt() / d;
        ((c - h).max(0.0), (c + h).min(1.0))
    }

    /// Mean turns of the won fights.
    pub fn mean_win_turns(&self) -> f64 {
        self.win_turns as f64 / self.wins.max(1) as f64
    }

    /// Adds another score.
    pub fn merge(&mut self, o: &BossScore) {
        self.fights += o.fights;
        self.wins += o.wins;
        self.win_turns += o.win_turns;
        self.survivors += o.survivors;
        self.loss_turns += o.loss_turns;
    }

    /// Mean turns of the lost fights.
    pub fn mean_loss_turns(&self) -> f64 {
        self.loss_turns as f64 / (self.fights - self.wins).max(1) as f64
    }

    /// The search's objective: the win rate, ties broken toward faster wins and longer
    /// losses (a party that never wins, as 4 leeks against the Evil Pumpkin, still has a
    /// direction: holding longer). The tie terms stay below one win in 40 fights.
    pub fn fitness(&self) -> f64 {
        let rate = self.rate();
        rate - 0.0005 * self.mean_win_turns() * rate
            + 0.0002 * self.mean_loss_turns().min(64.0) * (1.0 - rate)
    }
}

/// Plays boss fights with one AI.
pub struct BossEval<'a> {
    batch: Batch,
    catalog: &'a Catalog,
    ai: LoadedAi,
    mode: AiMode,
    cancel: Cancel,
    progress: Option<Box<dyn Fn(Progress) + Sync + Send + 'a>>,
    /// Turn limit.
    pub max_turns: i32,
    fights: u64,
}

impl std::fmt::Debug for BossEval<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BossEval")
            .field("ai", &self.ai.label())
            .field("fights", &self.fights)
            .finish_non_exhaustive()
    }
}

impl<'a> BossEval<'a> {
    /// An evaluator on `threads` workers (0: all CPUs); native plugins are compiled into
    /// `mode`'s cache when needed.
    pub fn new(
        catalog: &'a Catalog,
        ai: LoadedAi,
        mode: &Mode,
        threads: usize,
        cancel: Cancel,
    ) -> Result<Self, Error> {
        let batch = Batch::new(threads).map_err(|e| Error::Run(e.to_string()))?;
        let mode = match mode {
            Mode::Interpreter => AiMode::Interpreter,
            Mode::Jit => AiMode::Jit,
            Mode::Plugin { cache } => {
                let dir: PathBuf = cache.join(lab_arena::engine_version().key());
                let plugins = batch
                    .compile_plugins(std::slice::from_ref(&ai.source), &dir)
                    .map_err(|e| Error::Run(format!("{}: {}", e.entry, e.message)))?;
                AiMode::Plugins(plugins)
            }
        };
        Ok(BossEval {
            batch,
            catalog,
            ai,
            mode,
            cancel,
            progress: None,
            max_turns: 64,
            fights: 0,
        })
    }

    /// Called from the workers after each fight.
    pub fn set_progress(&mut self, f: impl Fn(Progress) + Sync + Send + 'a) {
        self.progress = Some(Box::new(f));
    }

    /// The AI.
    pub fn ai(&self) -> &LoadedAi {
        &self.ai
    }

    /// Fights played so far.
    pub fn fights(&self) -> u64 {
        self.fights
    }

    /// Plays `parties` × `seeds`: one score per party. `None` when cancelled.
    pub fn play(
        &mut self,
        boss: &str,
        parties: &[Vec<Build>],
        seeds: &[i32],
    ) -> Result<Option<Vec<BossScore>>, Error> {
        let scenarios: Vec<Scenario> = parties
            .iter()
            .flat_map(|p| {
                seeds
                    .iter()
                    .map(|&s| scenario(boss, p, &self.ai.ai, s, self.max_turns))
            })
            .collect();
        let control = Control {
            progress: self.progress.as_deref().map(|f| f as _),
            cancel: Some(&self.cancel),
        };
        let outcomes = self
            .batch
            .run(&scenarios, self.catalog, &self.mode, &control);
        let mut scores = vec![BossScore::default(); parties.len()];
        for (k, o) in outcomes.iter().enumerate() {
            let score = &mut scores[k / seeds.len().max(1)];
            match o {
                Outcome::Done(s) => {
                    self.fights += 1;
                    score.fights += 1;
                    if s.winner == 0 {
                        score.wins += 1;
                        score.win_turns += u64::try_from(s.turns).unwrap_or(0);
                    } else {
                        score.loss_turns += u64::try_from(s.turns).unwrap_or(0);
                    }
                    score.survivors += s
                        .entities
                        .iter()
                        .filter(|e| e.team == 0 && e.life > 0)
                        .count() as u64;
                }
                Outcome::Failed(e) => return Err(Error::Run(format!("boss fight failed: {e}"))),
                Outcome::Cancelled => return Ok(None),
            }
        }
        Ok(Some(scores))
    }

    /// One party's score.
    pub fn score(
        &mut self,
        boss: &str,
        party: &[Build],
        seeds: &[i32],
    ) -> Result<Option<BossScore>, Error> {
        Ok(self
            .play(boss, &[party.to_vec()], seeds)?
            .map(|mut v| v.remove(0)))
    }
}

/// Seeds `0..n` of a run, derived from `seed` and `stream`.
pub fn seeds(seed: u64, stream: u64, n: usize) -> Vec<i32> {
    let mut rng = Rng::derive(seed, &[0xb055, stream]);
    (0..n)
        .map(|_| 1 + rng.below(i32::MAX as usize - 1) as i32)
        .collect()
}

/// Parameters of [`search`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchParams {
    /// Rounds.
    pub rounds: u32,
    /// Neighbours per round (one leek's items changed each).
    pub neighbours: usize,
    /// Seeds per screening.
    pub seeds: usize,
    /// Seeds of the re-match of the best neighbour against the incumbent.
    pub rematch: usize,
    /// Run seed.
    pub seed: u64,
}

/// A round of [`search`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchRound {
    /// Round number.
    pub round: u32,
    /// The incumbent's screening win rate.
    pub incumbent: f64,
    /// The best neighbour's screening win rate.
    pub best: f64,
    /// Re-match win rates (neighbour, incumbent).
    pub rematch: Option<(f64, f64)>,
    /// Whether it was accepted.
    pub accepted: bool,
    /// The leek changed.
    pub leek: Option<String>,
}

/// What [`search`] found: the best party and its rounds.
pub type Searched = (Vec<Loadout>, Vec<SearchRound>);

/// Local search over the party's items: each round draws neighbours (one leek's loadout
/// changed within what the account can give it, `freedom(leek, party)`), screens them on
/// the same seeds as the incumbent, and re-matches the best on fresh seeds. `None` when
/// cancelled.
pub fn search(
    eval: &mut BossEval<'_>,
    items: &Items,
    boss: &str,
    start: &[Loadout],
    mut freedom: impl FnMut(usize, &[Loadout]) -> Freedom,
    params: &SearchParams,
    mut on_round: impl FnMut(&SearchRound),
) -> Result<Option<Searched>, Error> {
    let builds = |p: &[Loadout]| -> Vec<Build> {
        p.iter()
            .map(|l| {
                let mut b = l.to_build(items);
                b.name = l.name.clone();
                b
            })
            .collect()
    };
    let mut best = start.to_vec();
    let mut rounds = Vec::new();
    for round in 0..params.rounds {
        let mut rng = Rng::derive(params.seed, &[2, u64::from(round)]);
        let screen = seeds(params.seed, 2 * u64::from(round) + 1, params.seeds);
        let mut parties = vec![builds(&best)];
        let mut changed = Vec::new();
        let freedoms: Vec<Freedom> = (0..best.len()).map(|i| freedom(i, &best)).collect();
        for _ in 0..params.neighbours * 4 {
            if changed.len() >= params.neighbours {
                break;
            }
            let i = rng.below(best.len());
            if let Some(n) = neighbour(&best[i], items, &freedoms[i], &mut rng) {
                let mut party = best.clone();
                party[i] = n;
                parties.push(builds(&party));
                changed.push((i, party));
            }
        }
        if changed.is_empty() {
            break;
        }
        let Some(scores) = eval.play(boss, &parties, &screen)? else {
            return Ok(None);
        };
        let (k, top) = scores[1..]
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.fitness().total_cmp(&b.1.fitness()))
            .map(|(k, s)| (k, *s))
            .unwrap_or_default();
        let mut r = SearchRound {
            round,
            incumbent: scores[0].rate(),
            best: top.rate(),
            rematch: None,
            accepted: false,
            leek: Some(best[changed[k].0].name.clone()),
        };
        if top.fitness() > scores[0].fitness() {
            let fresh = seeds(params.seed, 2 * u64::from(round) + 2, params.rematch);
            let Some(re) = eval.play(boss, &[builds(&changed[k].1), parties[0].clone()], &fresh)?
            else {
                return Ok(None);
            };
            r.rematch = Some((re[0].rate(), re[1].rate()));
            if re[0].fitness() >= re[1].fitness() {
                best = changed[k].1.clone();
                r.accepted = true;
            }
        }
        on_round(&r);
        rounds.push(r);
    }
    Ok(Some((best, rounds)))
}
