//! Counter-picking: which of my loadouts to wear against which opponent.
//!
//! Every candidate plays every opponent of the pool (near-level) on common seeds, one AI on
//! both sides: a score matrix. The seeds are split in two halves: the **selection** half
//! picks, for each opponent archetype (the opponent's largest main characteristic), the
//! candidate to wear; the **holdout** half measures that choice against wearing the best
//! single candidate everywhere and against the base loadout, so the recommendation is not
//! judged on the fights that chose it.
//!
//! By default only items change (in the game, switching items is free; moving capital costs
//! a restat potion): each candidate's weapons, chips and components go on the base loadout's
//! capital. With capital changes allowed, candidates play as they are and those whose capital
//! differs are flagged.

use std::collections::BTreeMap;

use lab_arena::suite::Build;
use leekwars_data::{Stat, Stats};
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::eval::{Evaluator, Score};
use crate::generate::{Archetype, ItemPolicy, Rng, archetype_of_stats, repair};
use crate::items::Items;
use crate::loadout::Loadout;
use crate::search::near_level;

/// Counter-pick parameters.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CounterParams {
    /// Fight seeds per (candidate, opponent): half select, half judge (at least 2).
    pub seeds: usize,
    /// Candidates keep their own capital (each change costs a restat in the game).
    pub with_capital: bool,
    /// Seed of the fights.
    pub seed: u64,
    /// Pool builds within this many levels of the base are opponents.
    pub level_gap: i32,
}

impl Default for CounterParams {
    fn default() -> Self {
        CounterParams {
            seeds: 8,
            with_capital: false,
            seed: 11,
            level_gap: 20,
        }
    }
}

/// A candidate as played.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Its name.
    pub name: String,
    /// The loadout played (base capital and the candidate's items, unless capital changes
    /// are allowed).
    pub loadout: Loadout,
    /// Wearing it needs a restat (its capital differs from the base's).
    pub restat: bool,
    /// What had to change for it to be valid on the base's capital.
    pub notes: Vec<String>,
}

/// An opponent of the pool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Opponent {
    /// Its name in the suite.
    pub name: String,
    /// Level.
    pub level: i32,
    /// Its archetype (largest main characteristic).
    pub archetype: Archetype,
}

/// The pick for one archetype of opponents.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArchetypePick {
    /// The archetype.
    pub archetype: Archetype,
    /// Opponents of that archetype.
    pub opponents: usize,
    /// The candidate chosen on the selection half.
    pub pick: usize,
    /// Its holdout score against these opponents.
    pub holdout: f64,
    /// The base loadout's holdout score against them.
    pub base_holdout: f64,
}

/// The result of a counter-pick.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CounterReport {
    /// Candidates, the base first.
    pub candidates: Vec<Candidate>,
    /// Opponents.
    pub opponents: Vec<Opponent>,
    /// `matrix[i][j]`: candidate `i` against opponent `j`, every seed.
    pub matrix: Vec<Vec<Score>>,
    /// Best candidate against each opponent (every seed).
    pub best_per_opponent: Vec<usize>,
    /// The pick per opponent archetype.
    pub per_archetype: Vec<ArchetypePick>,
    /// The best single candidate (selection half, every opponent).
    pub best_single: usize,
    /// Holdout score of wearing the pick of each opponent's archetype.
    pub holdout_policy: f64,
    /// Holdout score of wearing the best single candidate everywhere.
    pub holdout_single: f64,
    /// Holdout score of the base loadout.
    pub holdout_base: f64,
}

fn stats_of(b: &Build) -> Stats {
    let mut s = Stats::ZERO;
    s[Stat::Strength] = b.strength;
    s[Stat::Magic] = b.magic;
    s[Stat::Science] = b.science;
    s[Stat::Agility] = b.agility;
    s[Stat::Wisdom] = b.wisdom;
    s[Stat::Resistance] = b.resistance;
    s
}

/// Prepares the candidates: the base as is, the others with the base's capital (items only)
/// unless `with_capital`.
pub fn candidates(mine: &[Loadout], items: &Items, with_capital: bool) -> Vec<Candidate> {
    let Some(base) = mine.first() else {
        return Vec::new();
    };
    mine.iter()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 || with_capital {
                return Candidate {
                    name: l.name.clone(),
                    loadout: l.clone(),
                    restat: i > 0 && (l.capital != base.capital || l.level != base.level),
                    notes: Vec::new(),
                };
            }
            let mut played = base.with_items_of(l);
            let before = played.clone();
            repair(
                &mut played,
                items,
                &ItemPolicy {
                    obtainable_only: false,
                },
            );
            let mut notes = Vec::new();
            for (what, a, b) in [
                ("weapons", before.weapons.len(), played.weapons.len()),
                ("chips", before.chips.len(), played.chips.len()),
                (
                    "components",
                    before.components.len(),
                    played.components.len(),
                ),
            ] {
                if a != b {
                    notes.push(format!(
                        "{} {what} dropped to fit the base's capital and level",
                        a - b
                    ));
                }
            }
            Candidate {
                name: l.name.clone(),
                loadout: played,
                restat: false,
                notes,
            }
        })
        .collect()
}

fn merged<'s>(scores: impl Iterator<Item = &'s Score>) -> Score {
    let mut s = Score::default();
    for x in scores {
        s.merge(x);
    }
    s
}

/// Plays the counter-pick matrix and derives the recommendation. `None` when cancelled.
pub fn counter_pick(
    eval: &mut Evaluator<'_>,
    items: &Items,
    mine: &[Loadout],
    pool: &[Build],
    params: &CounterParams,
) -> Result<Option<CounterReport>, Error> {
    let candidates = candidates(mine, items, params.with_capital);
    let Some(base) = candidates.first() else {
        return Err(Error::Search("no loadout of mine to compare".into()));
    };
    let pool = near_level(pool, base.loadout.level, params.level_gap);
    if pool.is_empty() {
        return Err(Error::Search("the opponent pool is empty".into()));
    }
    let opponents: Vec<Opponent> = pool
        .iter()
        .map(|b| Opponent {
            name: b.name.clone(),
            level: b.level,
            archetype: archetype_of_stats(&stats_of(b)),
        })
        .collect();
    let builds: Vec<Build> = candidates
        .iter()
        .map(|c| c.loadout.to_build(items))
        .collect();
    let mut rng = Rng::derive(params.seed, &[6]);
    let n = params.seeds.max(2);
    let seeds: Vec<i32> = (0..n).map(|_| rng.fight_seed()).collect();
    let (select_seeds, hold_seeds) = seeds.split_at(n / 2);
    let Some(select) = eval.score_matrix(&builds, &pool, select_seeds)? else {
        return Ok(None);
    };
    let Some(hold) = eval.score_matrix(&builds, &pool, hold_seeds)? else {
        return Ok(None);
    };
    let k = candidates.len();
    let matrix: Vec<Vec<Score>> = (0..k)
        .map(|i| {
            (0..pool.len())
                .map(|j| merged([&select[i][j], &hold[i][j]].into_iter()))
                .collect()
        })
        .collect();
    let argmax = |f: &dyn Fn(usize) -> f64| -> usize {
        (0..k)
            .max_by(|&a, &b| f(a).total_cmp(&f(b)).then(b.cmp(&a)))
            .unwrap_or(0)
    };
    let best_per_opponent = (0..pool.len())
        .map(|j| argmax(&|i| matrix[i][j].fitness()))
        .collect();
    let all: Vec<usize> = (0..pool.len()).collect();
    let over = |m: &[Vec<Score>], i: usize, js: &[usize]| merged(js.iter().map(|&j| &m[i][j]));
    let best_single = argmax(&|i| over(&select, i, &all).fitness());
    let mut groups: BTreeMap<Archetype, Vec<usize>> = BTreeMap::new();
    for (j, o) in opponents.iter().enumerate() {
        groups.entry(o.archetype).or_default().push(j);
    }
    let mut policy = Score::default();
    let per_archetype = groups
        .iter()
        .map(|(&archetype, js)| {
            let pick = argmax(&|i| over(&select, i, js).fitness());
            let h = over(&hold, pick, js);
            policy.merge(&h);
            ArchetypePick {
                archetype,
                opponents: js.len(),
                pick,
                holdout: h.fitness(),
                base_holdout: over(&hold, 0, js).fitness(),
            }
        })
        .collect();
    Ok(Some(CounterReport {
        holdout_single: over(&hold, best_single, &all).fitness(),
        holdout_base: over(&hold, 0, &all).fitness(),
        holdout_policy: policy.fitness(),
        candidates,
        opponents,
        matrix,
        best_per_opponent,
        per_archetype,
        best_single,
    }))
}
