//! Monte-Carlo search across turns (`docs/search.md`).
//!
//! The candidate moves of the root are whole turn plans: the best distinct plans of a beam
//! search of the turn ([`crate::beam::search`]). Each iteration picks a plan by UCB1, plays it
//! on a copy of the fight with fresh random draws, ends the turn, then lets the cheap scripted
//! policy ([`Rush`]) play every entity — the opponents and our own later turns — for
//! `horizon` rounds through the step API ([`Fight::advance`]), and scores the state reached
//! (the evaluation squashed into (0, 1)). The plan with the best mean is played; if reality
//! leaves it (a refusal, a death), the rest of the turn is played by beam search.

use std::time::{Duration, Instant};

use leekwars_engine::fight::Fight;
use leekwars_engine::map::EntityId;
use leekwars_engine::step::Action;
use leekwars_engine::turn::Controller;

use crate::beam::{self, Limits};
use crate::eval::{Evaluator, Weights};
use crate::sim::{Executed, Rush, execute, reseed, seed_of};

/// Parameters of the Monte-Carlo search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    /// Rollouts per turn.
    pub iters: usize,
    /// Candidate plans.
    pub plans: usize,
    /// Beam width of the plan search.
    pub width: usize,
    /// States evaluated by the plan search.
    pub nodes: usize,
    /// Rounds simulated after our turn.
    pub horizon: i32,
    /// UCB exploration constant.
    pub explore: f64,
    /// Time cap per turn (`None`: iterations only, deterministic).
    pub time: Option<Duration>,
}

/// Statistics of a root plan.
#[derive(Clone, Copy, Debug, Default)]
struct Arm {
    visits: u32,
    total: f64,
}

impl Arm {
    fn mean(&self) -> f64 {
        if self.visits == 0 {
            0.0
        } else {
            self.total / f64::from(self.visits)
        }
    }
}

/// Picks the plan to play: UCB1 over `plans` with rollouts; returns its index and the arms'
/// visits.
pub fn choose(
    fight: &Fight<'_>,
    me: EntityId,
    eval: &Evaluator,
    plans: &[beam::Plan],
    params: &Params,
    seed: u64,
    deadline: Option<Instant>,
) -> (usize, Vec<u32>) {
    if plans.len() <= 1 {
        return (0, vec![0; plans.len()]);
    }
    let root = fight.snapshot();
    let mut sim = root.snapshot();
    let mut arms = vec![Arm::default(); plans.len()];
    // Life scale of the squashing: half the leeks' max life.
    let scale = (root
        .entities
        .iter()
        .filter(|e| !e.summon)
        .map(|e| f64::from(e.max_life))
        .sum::<f64>()
        / 2.0)
        .max(100.0);
    let last_turn = root.order.turn() + params.horizon;
    for i in 0..params.iters {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            break;
        }
        let total = arms.iter().map(|a| a.visits).sum::<u32>().max(1);
        let arm = match arms.iter().position(|a| a.visits == 0) {
            Some(fresh) => fresh,
            None => {
                let ln = f64::from(total).ln();
                let ucb = |a: &Arm| a.mean() + params.explore * (ln / f64::from(a.visits)).sqrt();
                (0..arms.len())
                    .max_by(|&x, &y| ucb(&arms[x]).total_cmp(&ucb(&arms[y])).then(y.cmp(&x)))
                    .unwrap_or(0)
            }
        };
        sim.copy_from(&root);
        reseed(&mut sim, seed_of(&[seed, i as u64]));
        for a in &plans[arm].actions {
            sim.apply(me, a, &mut Rush);
        }
        sim.apply(me, &Action::EndTurn, &mut Rush);
        sim.advance(&mut Rush, &mut |f, _| f.order.turn() > last_turn);
        let v = eval.eval(&sim);
        let value = 1.0 / (1.0 + (-v / scale).exp());
        arms[arm].visits += 1;
        arms[arm].total += value;
    }
    let best = (0..arms.len())
        .filter(|&i| arms[i].visits > 0)
        .max_by(|&x, &y| arms[x].mean().total_cmp(&arms[y].mean()).then(y.cmp(&x)))
        .unwrap_or(0);
    (best, arms.iter().map(|a| a.visits).collect())
}

/// The Monte-Carlo AI.
#[derive(Debug)]
pub struct Mcts {
    seed: u64,
    params: Params,
    weights: Weights,
}

impl Mcts {
    /// A Monte-Carlo AI.
    pub fn new(seed: u64, params: Params, weights: Weights) -> Self {
        Mcts {
            seed,
            params,
            weights,
        }
    }
}

impl Controller for Mcts {
    fn play_turn(&mut self, fight: &mut Fight<'_>, me: EntityId) {
        let start = Instant::now();
        let deadline = self.params.time.map(|t| start + t);
        let eval = Evaluator {
            team: fight.entity(me).team,
            weights: self.weights,
        };
        let turn_seed = seed_of(&[self.seed, fight.order.turn() as u64, u64::from(me.0)]);
        let limits = Limits {
            width: self.params.width,
            depth: 12,
            nodes: self.params.nodes,
            deadline,
        };
        let mut plans = beam::search(fight, me, &eval, limits, turn_seed);
        plans.truncate(self.params.plans);
        let (best, _) = choose(
            fight,
            me,
            &eval,
            &plans,
            &self.params,
            turn_seed ^ 1,
            deadline,
        );
        let Some(plan) = plans.get(best) else { return };
        if execute(fight, me, &plan.actions, self) != Executed::Deviated {
            return;
        }
        let (width, nodes) = (self.params.width, self.params.nodes);
        beam::play(
            fight,
            me,
            &eval,
            move || Limits {
                width,
                depth: 12,
                nodes,
                deadline: None,
            },
            turn_seed ^ 2,
            self,
        );
    }
}
