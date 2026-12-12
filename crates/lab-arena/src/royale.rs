//! Battle royales (B-032): playing them and the finishing ranks of their leeks.
//!
//! A battle royale of a suite puts `players` leeks in one fight, each its own team; AI A
//! controls the even slots and B the odd ones, then the reverse on the same seed and builds
//! (`suite`). Its result is the finishing rank of every leek, from which a fight is scored
//! ([`lab_ledger::royale_score`]): the share of (A leek, B leek) couples where A's leek
//! finished ahead.
//!
//! Ranks: leeks alive at the end share rank 1; the others follow in reverse order of death,
//! leeks dying during the same entity's turn sharing a rank (an area hit, a poison tick). A
//! leek resurrected after dying counts by its last death, or as alive. Summons and chests are
//! not ranked.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use leekwars_batch::{AiMode, Batch, Control, FightSummary, Outcome};
use leekwars_engine::catalog::Catalog;
use leekwars_fightlog::Action;
use leekwars_ls::FightOutput;
use leekwars_scenario::Scenario;

/// A fight played, with the ranks of its leeks when it is a battle royale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Played {
    /// What the batch reports.
    pub outcome: Outcome,
    /// Battle royales: the rank of every starting leek, in fight id (slot) order.
    pub ranks: Option<Vec<i16>>,
}

/// Whether a scenario is a battle royale.
pub fn is_royale(scenario: &Scenario) -> bool {
    match &scenario.fight_type {
        leekwars_scenario::Code::Name(n) => n == "battle_royale",
        leekwars_scenario::Code::Number(n) => *n == 3,
    }
}

/// Finishing ranks of the first `starting` entities of a fight (module documentation).
pub fn ranks(out: &FightOutput, starting: usize) -> Vec<i16> {
    let alive: Vec<bool> = (0..starting)
        .map(|fid| out.entities.get(fid).is_some_and(|e| e.life > 0))
        .collect();
    ranks_from(&out.actions, &alive)
}

/// Ranks from a fight log and which starting entities are alive at the end.
fn ranks_from(actions: &[Action], alive: &[bool]) -> Vec<i16> {
    let starting = alive.len();
    // The "time" of each death: the number of entity turns begun before it.
    let mut clock = 0u32;
    let mut death: Vec<Option<u32>> = vec![None; starting];
    for action in actions {
        match action {
            Action::EntityTurn { .. } | Action::NewTurn { .. } => clock += 1,
            Action::PlayerDead { entity, .. } => {
                if let Some(d) = usize::try_from(*entity)
                    .ok()
                    .and_then(|fid| death.get_mut(fid))
                {
                    *d = Some(clock);
                }
            }
            _ => {}
        }
    }
    let time: Vec<u32> = (0..starting)
        .map(|fid| {
            if alive[fid] {
                u32::MAX
            } else {
                death[fid].unwrap_or(0)
            }
        })
        .collect();
    time.iter()
        .map(|t| {
            let ahead = time.iter().filter(|u| *u > t).count();
            i16::try_from(ahead + 1).unwrap_or(i16::MAX)
        })
        .collect()
}

/// Plays one scenario on the calling thread, as [`leekwars_batch::run_one`], with the ranks
/// of a battle royale.
pub fn play_one(scenario: &Scenario, catalog: &Catalog, mode: &AiMode) -> Played {
    if !is_royale(scenario) {
        return Played {
            outcome: leekwars_batch::run_one(scenario, catalog, mode),
            ranks: None,
        };
    }
    let start = Instant::now();
    let prepared = match scenario.prepare(catalog, matches!(mode, AiMode::Jit)) {
        Ok(p) => p,
        Err(e) => {
            return Played {
                outcome: Outcome::Failed(e.to_string()),
                ranks: None,
            };
        }
    };
    let played = catch_unwind(AssertUnwindSafe(|| match mode {
        AiMode::Plugins(plugins) => leekwars_ls::run_fight_with_plugins(&prepared.setup, plugins),
        AiMode::Interpreter | AiMode::Jit => leekwars_ls::run_fight(&prepared.setup),
    }));
    match played {
        Ok(out) => {
            let mut summary = FightSummary::from_output(scenario, &out);
            summary.elapsed = start.elapsed();
            // The leeks' slots come first; a suite's chests follow, unranked.
            let leeks = summary.entities.iter().filter(|e| !e.chest).count();
            let ranks = ranks(&out, leeks);
            Played {
                outcome: Outcome::Done(summary),
                ranks: Some(ranks),
            }
        }
        Err(_) => Played {
            outcome: Outcome::Failed("battle royale panicked".into()),
            ranks: None,
        },
    }
}

/// [`play_one`] for every scenario over a batch's workers; results in input order.
pub fn play(
    batch: &Batch,
    scenarios: &[Scenario],
    catalog: &Catalog,
    mode: &AiMode,
    control: &Control<'_>,
) -> Vec<Played> {
    batch
        .map(scenarios, control, |s| play_one(s, catalog, mode))
        .into_iter()
        .map(|o| {
            o.unwrap_or(Played {
                outcome: Outcome::Cancelled,
                ranks: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_follow_deaths() {
        let turn = |e| Action::EntityTurn { entity: e };
        let dead = |e| Action::PlayerDead {
            entity: e,
            killer: None,
        };
        // 0 dies first, 2 and 3 in the same turn, 1 and 4 survive.
        let log = [
            Action::NewTurn { turn: 1 },
            turn(1),
            dead(0),
            turn(2),
            dead(2),
            dead(3),
            turn(4),
            dead(7),
        ];
        let alive = [false, true, false, false, true];
        assert_eq!(ranks_from(&log, &alive), vec![5, 1, 3, 3, 1]);
        // Entities past the starting ones (summons) are ignored.
        assert_eq!(ranks_from(&log, &alive[..2]), vec![2, 1]);
        // Nobody alive at the end: the last to die win (a dead leek without a death in the
        // log ranks last).
        assert_eq!(ranks_from(&log, &[false; 4]), vec![3, 4, 1, 1]);
    }
}
