//! MAP-Elites over loadouts (`docs/loadout.md`).
//!
//! The archive keeps the best loadout found in each behaviour cell ([`describe`]). Each
//! generation draws its opponents from the pool and its fight seeds from the run seed and the
//! generation number, so every loadout scored in a generation faces exactly the same fights
//! (common random numbers). Generation 0 is the starting build and random builds of every
//! archetype; later generations are mutants and crossovers of elites drawn uniformly from
//! the archive. A candidate takes a cell when it beats the cell's elite **on the same
//! generation's fights** (the incumbent is re-scored there); an incumbent that holds keeps
//! accumulating its scores. Fitness is the mean score against the pool (one AI driving both
//! sides). The state after each generation goes to the ledger, so a search can be resumed.

use std::collections::BTreeMap;

use lab_arena::stats::{SequentialTest, TestParams, Verdict};
use lab_arena::suite::Build;
use lab_ledger::Ledger;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Error;
use crate::descriptor::{Descriptor, describe};
use crate::eval::{Evaluator, Pair, Score};
use crate::generate::{Archetype, ItemPolicy, Rng, crossover, mutate, random};
use crate::items::Items;
use crate::loadout::Loadout;
use crate::store::{self, EliteRow, ScoreRow};

/// Search parameters (stored with the run).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SearchParams {
    /// Level of the loadouts.
    pub level: u16,
    /// Run seed: every random choice and fight seed derives from it.
    pub seed: u64,
    /// Random builds of generation 0.
    pub initial: usize,
    /// Offspring per later generation.
    pub batch: usize,
    /// Opponents drawn from the pool per generation (0: the whole near-level pool).
    pub opponents: usize,
    /// Fight seeds per (candidate, opponent) per generation: pairs, two fights each.
    pub seeds: usize,
    /// Probability that an offspring is a crossover (then mutated).
    pub crossover: f64,
    /// Pool builds within this many levels of `level` are opponents (the nearest otherwise).
    pub level_gap: i32,
    /// Archetypes of the random builds of generation 0 (in turn).
    pub archetypes: Vec<Archetype>,
    /// Items generators may use.
    pub policy: ItemPolicy,
    /// Stop once this many fights are played (0: no limit).
    pub budget: u64,
    /// Stop after this many generations.
    pub generations: u32,
}

impl Default for SearchParams {
    fn default() -> Self {
        SearchParams {
            level: 301,
            seed: 1,
            initial: 24,
            batch: 16,
            opponents: 8,
            seeds: 2,
            crossover: 0.25,
            level_gap: 20,
            archetypes: Archetype::ALL.to_vec(),
            policy: ItemPolicy::default(),
            budget: 0,
            generations: 20,
        }
    }
}

/// An archive cell's elite.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Elite {
    /// The loadout.
    pub loadout: Loadout,
    /// Its descriptor.
    pub descriptor: Descriptor,
    /// Every score it got since it entered the cell.
    pub score: Score,
    /// Generation it entered the cell.
    pub generation: u32,
}

impl Elite {
    fn row(&self, cell: &str) -> EliteRow {
        EliteRow {
            cell: cell.to_owned(),
            loadout: self.loadout.clone(),
            descriptor: serde_json::to_value(self.descriptor).unwrap_or(Value::Null),
            points: self.score.points(),
            pairs: i32::try_from(self.score.pairs()).unwrap_or(i32::MAX),
            score: self.score,
            generation: i32::try_from(self.generation).unwrap_or(i32::MAX),
        }
    }
}

/// Where a search stands (stored after each generation).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// Next generation to play.
    pub generation: u32,
    /// Fights played so far.
    pub fights: u64,
}

/// What a generation did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenerationReport {
    /// Generation number.
    pub generation: u32,
    /// Candidates scored.
    pub candidates: usize,
    /// Incumbents re-scored on the generation's fights.
    pub incumbents: usize,
    /// Cells filled for the first time.
    pub new_cells: usize,
    /// Cells whose elite was replaced.
    pub replaced: usize,
    /// Cells of the archive.
    pub cells: usize,
    /// The best cell and its fitness (accumulated mean score).
    pub best: Option<(String, f64)>,
    /// Fights played in total.
    pub fights: u64,
}

/// A generation played: its report, the archive cells that changed and the evaluations
/// (what [`store::save_generation`] stores).
#[derive(Clone, Debug, PartialEq)]
pub struct Generation {
    /// The report.
    pub report: GenerationReport,
    /// Archive cells that changed.
    pub elites: Vec<EliteRow>,
    /// Every evaluation.
    pub scores: Vec<ScoreRow>,
}

/// Pool builds within `gap` levels of `level`, or those at the nearest level.
pub fn near_level(pool: &[Build], level: u16, gap: i32) -> Vec<Build> {
    let level = i32::from(level);
    let near: Vec<Build> = pool
        .iter()
        .filter(|b| (b.level - level).abs() <= gap)
        .cloned()
        .collect();
    if !near.is_empty() || pool.is_empty() {
        return near;
    }
    let best = pool
        .iter()
        .map(|b| (b.level - level).abs())
        .min()
        .unwrap_or(0);
    pool.iter()
        .filter(|b| (b.level - level).abs() == best)
        .cloned()
        .collect()
}

/// A MAP-Elites search in progress.
pub struct Search<'e, 'a> {
    /// Parameters.
    pub params: SearchParams,
    /// The archive, by cell.
    pub archive: BTreeMap<String, Elite>,
    /// Progress.
    pub state: State,
    /// The starting build, if any (in generation 0, and the reference of confirmations).
    pub start: Option<Loadout>,
    eval: &'e mut Evaluator<'a>,
    items: &'e Items,
    pool: Vec<Build>,
}

impl std::fmt::Debug for Search<'_, '_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Search")
            .field("params", &self.params)
            .field("cells", &self.archive.len())
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl<'e, 'a> Search<'e, 'a> {
    /// A search against `pool` (filtered to near-level builds), with an empty archive.
    pub fn new(
        params: SearchParams,
        eval: &'e mut Evaluator<'a>,
        items: &'e Items,
        pool: &[Build],
        start: Option<Loadout>,
    ) -> Result<Self, Error> {
        let pool = near_level(pool, params.level, params.level_gap);
        if pool.is_empty() {
            return Err(Error::Search("the opponent pool is empty".into()));
        }
        Ok(Search {
            params,
            archive: BTreeMap::new(),
            state: State::default(),
            start,
            eval,
            items,
            pool,
        })
    }

    /// The opponents a search plays against (near-level pool).
    pub fn pool(&self) -> &[Build] {
        &self.pool
    }

    /// The evaluator.
    pub fn evaluator(&mut self) -> &mut Evaluator<'a> {
        self.eval
    }

    /// Whether the budget or the generation limit is reached.
    pub fn done(&self) -> bool {
        self.state.generation >= self.params.generations
            || (self.params.budget > 0 && self.state.fights >= self.params.budget)
    }

    /// The generation's fight seeds and opponents.
    fn fights_of(&self, generation: u32) -> (Vec<i32>, Vec<Build>) {
        let g = u64::from(generation);
        let mut rng = Rng::derive(self.params.seed, &[1, g]);
        let seeds = (0..self.params.seeds.max(1))
            .map(|_| rng.fight_seed())
            .collect();
        let mut opponents = self.pool.clone();
        if self.params.opponents > 0 && opponents.len() > self.params.opponents {
            let mut rng = Rng::derive(self.params.seed, &[2, g]);
            rng.shuffle(&mut opponents);
            opponents.truncate(self.params.opponents);
        }
        (seeds, opponents)
    }

    /// The generation's candidates.
    fn candidates(&self, generation: u32) -> Vec<Loadout> {
        let mut rng = Rng::derive(self.params.seed, &[3, u64::from(generation)]);
        let p = &self.params;
        let mut known: Vec<String> = self.archive.values().map(|e| e.loadout.hash()).collect();
        let mut out = Vec::new();
        let mut push = |l: Loadout, out: &mut Vec<Loadout>| {
            let h = l.hash();
            if !known.contains(&h) {
                known.push(h);
                out.push(l);
            }
        };
        if generation == 0 || self.archive.is_empty() {
            if let Some(s) = &self.start {
                push(s.clone(), &mut out);
            }
            let archetypes = if p.archetypes.is_empty() {
                Archetype::ALL.to_vec()
            } else {
                p.archetypes.clone()
            };
            for i in 0..p.initial {
                let arch = archetypes[i % archetypes.len()];
                let mut l = random(p.level, Some(arch), self.items, &p.policy, &mut rng);
                l.name = format!("g{generation}-{i}-{arch}");
                push(l, &mut out);
            }
            return out;
        }
        let elites: Vec<&Elite> = self.archive.values().collect();
        let mut attempts = 0;
        while out.len() < p.batch && attempts < p.batch * 5 {
            attempts += 1;
            let a = elites[rng.below(elites.len())];
            let child = if elites.len() > 1 && rng.chance(p.crossover) {
                let b = elites[rng.below(elites.len())];
                let c = crossover(&a.loadout, &b.loadout, self.items, &p.policy, &mut rng);
                mutate(&c, self.items, &p.policy, &mut rng)
            } else {
                mutate(&a.loadout, self.items, &p.policy, &mut rng)
            };
            let mut child = child;
            child.name = format!("g{generation}-{}", out.len());
            push(child, &mut out);
        }
        out
    }

    /// Plays one generation and updates the archive; `None` when cancelled (the archive is
    /// then left as it was).
    pub fn step(&mut self) -> Result<Option<Generation>, Error> {
        let generation = self.state.generation;
        let (seeds, opponents) = self.fights_of(generation);
        let candidates = self.candidates(generation);
        let described: Vec<Descriptor> =
            candidates.iter().map(|l| describe(l, self.items)).collect();
        // Incumbents of the cells the candidates aim at, re-scored on the same fights.
        let mut incumbent_cells: Vec<String> = described
            .iter()
            .map(Descriptor::cell)
            .filter(|c| self.archive.contains_key(c))
            .collect();
        incumbent_cells.sort();
        incumbent_cells.dedup();
        let mut builds: Vec<Build> = candidates.iter().map(|l| l.to_build(self.items)).collect();
        builds.extend(
            incumbent_cells
                .iter()
                .map(|c| self.archive[c].loadout.to_build(self.items)),
        );
        let Some(scores) = self.eval.score(&builds, &opponents, &seeds)? else {
            return Ok(None);
        };
        let fights = 2 * (builds.len() * opponents.len() * seeds.len()) as u64;
        let mut holder: BTreeMap<String, Score> = incumbent_cells
            .iter()
            .zip(&scores[candidates.len()..])
            .map(|(c, s)| (c.clone(), *s))
            .collect();
        let mut rows = Vec::new();
        for (c, s) in incumbent_cells.iter().zip(&scores[candidates.len()..]) {
            rows.push(ScoreRow {
                generation: i32::try_from(generation).unwrap_or(i32::MAX),
                loadout: self.archive[c].loadout.clone(),
                opponent: None,
                score: *s,
            });
        }
        let mut changed: Vec<String> = Vec::new();
        let (mut new_cells, mut replaced) = (0, 0);
        for ((l, d), s) in candidates.iter().zip(&described).zip(&scores) {
            rows.push(ScoreRow {
                generation: i32::try_from(generation).unwrap_or(i32::MAX),
                loadout: l.clone(),
                opponent: None,
                score: *s,
            });
            let cell = d.cell();
            let take = match holder.get(&cell) {
                None => {
                    new_cells += 1;
                    true
                }
                Some(inc) if s.fitness() > inc.fitness() => {
                    replaced += 1;
                    true
                }
                Some(_) => false,
            };
            if take {
                holder.insert(cell.clone(), *s);
                self.archive.insert(
                    cell.clone(),
                    Elite {
                        loadout: l.clone(),
                        descriptor: *d,
                        score: *s,
                        generation,
                    },
                );
                changed.push(cell);
            }
        }
        // Incumbents that held their cell add this generation's score to theirs.
        for (c, s) in incumbent_cells.iter().zip(&scores[candidates.len()..]) {
            if !changed.contains(c)
                && let Some(e) = self.archive.get_mut(c)
            {
                e.score.merge(s);
                changed.push(c.clone());
            }
        }
        changed.sort();
        changed.dedup();
        self.state = State {
            generation: generation + 1,
            fights: self.state.fights + fights,
        };
        let report = GenerationReport {
            generation,
            candidates: candidates.len(),
            incumbents: incumbent_cells.len(),
            new_cells,
            replaced,
            cells: self.archive.len(),
            best: self.best().map(|(c, e)| (c.to_owned(), e.score.fitness())),
            fights: self.state.fights,
        };
        let elites = changed.iter().map(|c| self.archive[c].row(c)).collect();
        Ok(Some(Generation {
            report,
            elites,
            scores: rows,
        }))
    }

    /// The best elite (accumulated mean score; ties: the cell name).
    pub fn best(&self) -> Option<(&str, &Elite)> {
        self.top(1).into_iter().next()
    }

    /// The `k` best elites.
    pub fn top(&self, k: usize) -> Vec<(&str, &Elite)> {
        let mut all: Vec<(&str, &Elite)> =
            self.archive.iter().map(|(c, e)| (c.as_str(), e)).collect();
        all.sort_by(|a, b| {
            b.1.score
                .fitness()
                .total_cmp(&a.1.score.fitness())
                .then(a.0.cmp(b.0))
        });
        all.truncate(k);
        all
    }

    /// Loads an archive and state stored in the ledger (resuming a run).
    pub fn restore(&mut self, rows: &[EliteRow], state: State) -> Result<(), Error> {
        self.archive.clear();
        for r in rows {
            let descriptor: Descriptor = serde_json::from_value(r.descriptor.clone())
                .map_err(|e| Error::Search(format!("cell {}: {e}", r.cell)))?;
            self.archive.insert(
                r.cell.clone(),
                Elite {
                    loadout: r.loadout.clone(),
                    descriptor,
                    score: r.score,
                    generation: u32::try_from(r.generation).unwrap_or(0),
                },
            );
        }
        self.state = state;
        Ok(())
    }
}

/// Plays generations until the search is done or cancelled, storing each one. Returns the
/// final status (`done` or `cancelled`).
pub fn run(
    ledger: &mut Ledger,
    run_id: i64,
    search: &mut Search<'_, '_>,
    observer: &mut dyn FnMut(&GenerationReport),
) -> Result<&'static str, Error> {
    while !search.done() {
        match search.step()? {
            None => return Ok("cancelled"),
            Some(g) => {
                let state = serde_json::to_value(search.state).unwrap_or(Value::Null);
                store::save_generation(ledger, run_id, &state, &g.elites, &g.scores)?;
                observer(&g.report);
            }
        }
    }
    Ok("done")
}

/// How top builds are confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ConfirmParams {
    /// The sequential test (default: two-sided, Elo 0 against 20, 5 % errors).
    pub test: TestParams,
    /// At most this many head-to-head pairs.
    pub max_pairs: u32,
    /// Pairs per round between two looks at the test.
    pub round: u32,
    /// Fresh seeds per pool opponent for the pool scores of both builds.
    pub pool_seeds: usize,
    /// Seed of the confirmation's fights (independent of the search's).
    pub seed: u64,
}

impl Default for ConfirmParams {
    fn default() -> Self {
        ConfirmParams {
            test: TestParams::default(),
            max_pairs: 1000,
            round: 64,
            pool_seeds: 4,
            seed: 7,
        }
    }
}

/// A top build checked against the starting build.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Confirmation {
    /// The elite's cell.
    pub cell: String,
    /// The elite.
    pub loadout: Loadout,
    /// Verdict of the head-to-head SPRT (elite = A, start = B); `None` if undecided.
    pub verdict: Option<Verdict>,
    /// The elite's head-to-head score against the start.
    pub head_to_head: Score,
    /// The elite's score against the pool on fresh seeds.
    pub pool: Score,
    /// The start's score against the pool on the same fresh seeds.
    pub start_pool: Score,
}

/// Confirms an elite against the starting build: a sequential head-to-head match (pairs cut
/// at the deciding one, B-008) and both builds' scores against the pool on fresh seeds.
/// `None` when cancelled.
pub fn confirm(
    eval: &mut Evaluator<'_>,
    items: &Items,
    cell: &str,
    elite: &Loadout,
    start: &Loadout,
    pool: &[Build],
    params: &ConfirmParams,
) -> Result<Option<Confirmation>, Error> {
    let builds = [elite.to_build(items), start.to_build(items)];
    let mut test = SequentialTest::new(params.test);
    let mut h2h = Score::default();
    let mut next = 0u32;
    let mut verdict = None;
    while next < params.max_pairs && verdict.is_none() {
        let count = params.round.max(1).min(params.max_pairs - next);
        let pairs: Vec<Pair> = (next..next + count)
            .map(|k| Pair {
                a: 0,
                b: 1,
                seed: Rng::derive(params.seed, &[4, u64::from(k)]).fight_seed(),
            })
            .collect();
        let results = eval.play(&builds, &pairs)?;
        for r in results {
            let Some(r) = r else {
                return Ok(None);
            };
            h2h.add(r);
            next += 1;
            if let Some(v) = test.push(r[0] + r[1]) {
                verdict = Some(v);
                break;
            }
        }
    }
    let mut rng = Rng::derive(params.seed, &[5]);
    let seeds: Vec<i32> = (0..params.pool_seeds.max(1))
        .map(|_| rng.fight_seed())
        .collect();
    let Some(scores) = eval.score(&builds, pool, &seeds)? else {
        return Ok(None);
    };
    Ok(Some(Confirmation {
        cell: cell.to_owned(),
        loadout: elite.clone(),
        verdict,
        head_to_head: h2h,
        pool: scores[0],
        start_pool: scores[1],
    }))
}

/// The summary stored with a finished search.
pub fn summary(search: &Search<'_, '_>, confirmations: &[Confirmation]) -> Value {
    json!({
        "generations": search.state.generation,
        "fights": search.state.fights,
        "cells": search.archive.len(),
        "best": search.top(5).iter().map(|(c, e)| json!({
            "cell": c, "fitness": e.score.fitness(), "pairs": e.score.pairs(),
            "loadout": e.loadout.hash(),
        })).collect::<Vec<_>>(),
        "confirmations": confirmations.iter().map(|c| json!({
            "cell": c.cell,
            "loadout": c.loadout.hash(),
            "verdict": c.verdict,
            "head_to_head": c.head_to_head.estimate(),
            "pool": c.pool.estimate(),
            "start_pool": c.start_pool.estimate(),
        })).collect::<Vec<_>>(),
    })
}
