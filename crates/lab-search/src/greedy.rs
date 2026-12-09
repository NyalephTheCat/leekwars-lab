//! The greedy baseline: one action at a time, the cast with the best immediate value (damage,
//! heal, shield…), a weapon change counted with the shot it allows; when no cast gains
//! anything, one walk toward a cell from which the best item reaches the nearest enemy.

use leekwars_engine::fight::Fight;
use leekwars_engine::map::EntityId;
use leekwars_engine::step::{Action, Legal};
use leekwars_engine::turn::Controller;

use crate::eval::Evaluator;
use crate::sim::{Rush, approach, damaging_items, nearest_enemy, reseed, seed_of};

/// The greedy AI.
#[derive(Debug)]
pub struct Greedy {
    seed: u64,
    weights: crate::eval::Weights,
}

impl Greedy {
    /// A greedy AI with these evaluation weights.
    pub fn new(seed: u64, weights: crate::eval::Weights) -> Self {
        Greedy { seed, weights }
    }

    /// The best cast now and its gain, if any gains.
    fn best_cast(
        &self,
        fight: &Fight<'_>,
        me: EntityId,
        eval: &Evaluator,
        step: u64,
    ) -> Option<Vec<Action>> {
        let sim_seed = seed_of(&[self.seed, fight.order.turn() as u64, u64::from(me.0), step]);
        let mut root = fight.snapshot();
        reseed(&mut root, sim_seed);
        let base = eval.eval(&root);
        let mut scratch = root.snapshot();
        let mut inner = root.snapshot();
        let mut actions = Vec::new();
        let mut follow = Vec::new();
        let legal = Legal {
            moves: false,
            prune_casts: true,
        };
        root.legal_actions_with(me, legal, &mut actions);
        let mut best: Option<(f64, Vec<Action>)> = None;
        let mut consider = |value: f64, plan: Vec<Action>| {
            if value > base + 1e-9 && best.as_ref().is_none_or(|(b, _)| value > *b) {
                best = Some((value, plan));
            }
        };
        for a in actions.iter().filter(|a| **a != Action::EndTurn) {
            scratch.copy_from(&root);
            if !scratch.apply(me, a, &mut Rush).is_done() {
                continue;
            }
            if let Action::SetWeapon { .. } = a {
                // A weapon change is worth the best shot it allows.
                follow.clear();
                scratch.legal_actions_with(me, legal, &mut follow);
                for b in follow
                    .iter()
                    .filter(|b| matches!(b, Action::UseWeapon { .. }))
                {
                    inner.copy_from(&scratch);
                    if inner.apply(me, b, &mut Rush).is_done() {
                        consider(eval.eval(&inner), vec![a.clone(), b.clone()]);
                    }
                }
                continue;
            }
            consider(eval.eval(&scratch), vec![a.clone()]);
        }
        best.map(|(_, plan)| plan)
    }
}

impl Controller for Greedy {
    fn play_turn(&mut self, fight: &mut Fight<'_>, me: EntityId) {
        let eval = Evaluator {
            team: fight.entity(me).team,
            weights: self.weights,
        };
        let mut moved = false;
        for step in 0..32 {
            if !fight.entity(me).is_alive() {
                return;
            }
            if let Some(plan) = self.best_cast(fight, me, &eval, step) {
                for a in &plan {
                    if !fight.apply(me, a, self).is_done() {
                        break;
                    }
                }
                continue;
            }
            if moved {
                return;
            }
            moved = true;
            let Some(target) = nearest_enemy(fight, me) else {
                return;
            };
            let items = damaging_items(fight, me);
            if !approach(fight, me, target, &items, self) {
                return;
            }
        }
    }
}
