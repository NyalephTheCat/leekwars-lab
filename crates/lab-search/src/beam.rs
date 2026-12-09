//! Beam search over the action sequences of one turn (`docs/search.md`).
//!
//! From the turn's state, each depth expands every kept state by its legal actions (casts
//! that change nothing pruned; a weapon change only together with a shot of that weapon),
//! evaluates the children ([`Evaluator`]), drops states already seen (same signature) and
//! keeps the `width` best, plus the best walks up to a quarter of the width so that walking
//! before attacking survives a depth where attacks look better. Ending the turn is possible in
//! every state: the plan is the best state met. The search runs on a copy of the fight with
//! its own random draws ([`reseed`]).

use std::collections::HashSet;
use std::time::Instant;

use leekwars_engine::fight::Fight;
use leekwars_engine::map::EntityId;
use leekwars_engine::step::{Action, Legal};
use leekwars_engine::turn::Controller;
use smallvec::SmallVec;

use crate::eval::{Evaluator, Weights};
use crate::sim::{Executed, Rush, execute, reseed, seed_of, signature};

/// Limits of a beam search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// States kept per depth.
    pub width: usize,
    /// Actions per plan at most.
    pub depth: usize,
    /// Children evaluated at most.
    pub nodes: usize,
    /// Stop expanding after this instant.
    pub deadline: Option<Instant>,
}

/// A turn plan: actions from the searched state, and the value of the state they lead to.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The actions (no [`Action::EndTurn`]).
    pub actions: Vec<Action>,
    /// The evaluation of the end state.
    pub value: f64,
}

/// One step of a plan: an action, or a weapon change with its shot.
type Edge = SmallVec<[Action; 2]>;

struct Child {
    value: f64,
    parent: usize,
    edge: Edge,
    walk: bool,
}

/// Searches `me`'s turn on a copy of `fight` (random draws from `seed`). Returns the plans of
/// the distinct states met, best first (the empty plan included).
pub fn search(
    fight: &Fight<'_>,
    me: EntityId,
    eval: &Evaluator,
    limits: Limits,
    seed: u64,
) -> Vec<Plan> {
    let mut root = fight.snapshot();
    reseed(&mut root, seed);
    let mut plans = vec![Plan {
        actions: Vec::new(),
        value: eval.eval(&root),
    }];
    let mut seen: HashSet<u64> = HashSet::new();
    seen.insert(signature(&root));
    let mut beam: Vec<(Fight<'_>, Vec<Action>)> = vec![(root, Vec::new())];
    let mut pool: Vec<Fight<'_>> = Vec::new();
    let mut scratch = beam[0].0.snapshot();
    let mut inner = beam[0].0.snapshot();
    let (mut actions, mut follow) = (Vec::new(), Vec::new());
    let mut evaluated = 0usize;
    let out_of_budget =
        |n: usize| n >= limits.nodes || limits.deadline.is_some_and(|d| Instant::now() >= d);
    'depths: for _ in 0..limits.depth {
        let mut children: Vec<Child> = Vec::new();
        for (parent, (state, _)) in beam.iter().enumerate() {
            actions.clear();
            state.legal_actions_with(me, Legal::PRUNED, &mut actions);
            for a in actions.iter().filter(|a| **a != Action::EndTurn) {
                if out_of_budget(evaluated) {
                    break 'depths;
                }
                scratch.copy_from(state);
                if !scratch.apply(me, a, &mut Rush).is_done() {
                    continue;
                }
                if let Action::SetWeapon { .. } = a {
                    follow.clear();
                    scratch.legal_actions_with(me, Legal::PRUNED, &mut follow);
                    for b in follow
                        .iter()
                        .filter(|b| matches!(b, Action::UseWeapon { .. }))
                    {
                        inner.copy_from(&scratch);
                        if !inner.apply(me, b, &mut Rush).is_done() {
                            continue;
                        }
                        evaluated += 1;
                        if seen.insert(signature(&inner)) {
                            children.push(Child {
                                value: eval.eval(&inner),
                                parent,
                                edge: SmallVec::from_buf([a.clone(), b.clone()]),
                                walk: false,
                            });
                        }
                    }
                    continue;
                }
                evaluated += 1;
                if seen.insert(signature(&scratch)) {
                    children.push(Child {
                        value: eval.eval(&scratch),
                        parent,
                        edge: smallvec::smallvec![a.clone()],
                        walk: matches!(a, Action::Move { .. }),
                    });
                }
            }
        }
        if children.is_empty() {
            break;
        }
        // Best first; ties keep generation order (deterministic).
        let mut order: Vec<usize> = (0..children.len()).collect();
        order.sort_by(|&x, &y| {
            children[y]
                .value
                .total_cmp(&children[x].value)
                .then(x.cmp(&y))
        });
        let mut keep: Vec<usize> = order.iter().copied().take(limits.width).collect();
        let extra_walks = limits.width.div_ceil(4);
        keep.extend(
            order
                .iter()
                .copied()
                .skip(limits.width)
                .filter(|&i| children[i].walk)
                .take(extra_walks),
        );
        let mut next = Vec::with_capacity(keep.len());
        for &i in &keep {
            let child = &children[i];
            let (parent_state, parent_plan) = &beam[child.parent];
            let mut state = match pool.pop() {
                Some(mut s) => {
                    s.copy_from(parent_state);
                    s
                }
                None => parent_state.snapshot(),
            };
            for a in &child.edge {
                state.apply(me, a, &mut Rush);
            }
            let mut plan = parent_plan.clone();
            plan.extend(child.edge.iter().cloned());
            plans.push(Plan {
                actions: plan.clone(),
                value: child.value,
            });
            next.push((state, plan));
        }
        pool.extend(beam.drain(..).map(|(s, _)| s));
        beam = next;
    }
    plans.sort_by(|a, b| {
        b.value
            .total_cmp(&a.value)
            .then(a.actions.len().cmp(&b.actions.len()))
    });
    plans
}

/// Plays a turn by beam search: search, play the best plan, search again from where reality
/// left the plan (a refusal or a death), at most eight times.
pub fn play(
    fight: &mut Fight<'_>,
    me: EntityId,
    eval: &Evaluator,
    limits: impl Fn() -> Limits,
    seed: u64,
    ctl: &mut dyn Controller,
) {
    for replan in 0..8u64 {
        if !fight.entity(me).is_alive() {
            return;
        }
        let s = seed_of(&[seed, fight.order.turn() as u64, u64::from(me.0), replan]);
        let plans = search(fight, me, eval, limits(), s);
        let Some(best) = plans.first() else { return };
        if best.actions.is_empty() {
            return;
        }
        if execute(fight, me, &best.actions, ctl) != Executed::Deviated {
            return;
        }
    }
}

/// The beam-search AI.
#[derive(Debug)]
pub struct Beam {
    seed: u64,
    width: usize,
    depth: usize,
    nodes: usize,
    ms: u64,
    weights: Weights,
}

impl Beam {
    /// A beam-search AI (`ms`: time cap per search, 0 for none).
    pub fn new(
        seed: u64,
        width: usize,
        depth: usize,
        nodes: usize,
        ms: u64,
        weights: Weights,
    ) -> Self {
        Beam {
            seed,
            width,
            depth,
            nodes,
            ms,
            weights,
        }
    }
}

impl Controller for Beam {
    fn play_turn(&mut self, fight: &mut Fight<'_>, me: EntityId) {
        let eval = Evaluator {
            team: fight.entity(me).team,
            weights: self.weights,
        };
        let (width, depth, nodes, ms) = (self.width, self.depth, self.nodes, self.ms);
        let limits = move || Limits {
            width,
            depth,
            nodes,
            deadline: (ms > 0).then(|| Instant::now() + std::time::Duration::from_millis(ms)),
        };
        play(fight, me, &eval, limits, self.seed, self);
    }
}
