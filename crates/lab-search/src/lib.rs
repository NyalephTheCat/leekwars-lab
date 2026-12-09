//! Native Leek Wars AIs over the fight engine's step API (unofficial): they implement the
//! engine's [`Controller`] and play against LeekScript AIs in the lab (`docs/search.md`).
//!
//! - [`sim::Rush`] (`rush`): a scripted rusher — heal when low, attack the nearest enemy with
//!   the best item that reaches it, walk once toward a cell that reaches it. No search: the
//!   opponent model and rollout policy of the searches.
//! - [`greedy::Greedy`] (`greedy`): one action at a time, the cast with the best immediate
//!   value; a walk toward the enemy when nothing gains.
//! - [`beam::Beam`] (`beam`): beam search over the turn's action sequences with the
//!   hand-written evaluation of [`eval`].
//! - [`mcts::Mcts`] (`mcts`): UCB1 over the beam's best turn plans, each scored by rollouts
//!   across turns (opponents and our later turns played by `rush`).
//!
//! Every AI is named by a [`Spec`] (`beam:width=8`, `mcts:iters=2000`) and built by
//! [`build`]. Searches run on snapshots of the fight with their own random draws (they never
//! read the real fight's generator) and are deterministic given their `seed`, unless a time
//! cap (`ms`) is set.
//!
//! [`Controller`]: leekwars_engine::turn::Controller

pub mod beam;
pub mod eval;
pub mod greedy;
pub mod mcts;
pub mod sim;
pub mod spec;

pub use spec::{Kind, Spec, SpecError};

use leekwars_engine::turn::Controller;

/// A hash of this crate's sources: results of a native AI are versioned by it.
pub const SOURCE: &str = env!("LAB_SEARCH_SOURCE");

/// Builds the AI a specification names.
pub fn build(spec: &Spec) -> Box<dyn Controller> {
    let seed = spec.get("seed") as u64;
    let weights = eval::Weights {
        danger: spec.get("danger") as f64 / 100.0,
        threat: spec.get("threat") as f64 / 100.0,
    };
    let ms = spec.get("ms") as u64;
    match spec.kind {
        Kind::Rush => Box::new(sim::Rush),
        Kind::Greedy => Box::new(greedy::Greedy::new(seed, weights)),
        Kind::Beam => Box::new(beam::Beam::new(
            seed,
            spec.count("width"),
            spec.count("depth"),
            spec.count("nodes"),
            ms,
            weights,
        )),
        Kind::Mcts => Box::new(mcts::Mcts::new(
            seed,
            mcts::Params {
                iters: spec.count("iters"),
                plans: spec.count("plans"),
                width: spec.count("width"),
                nodes: spec.count("nodes"),
                horizon: spec.get("horizon") as i32,
                explore: spec.get("explore") as f64 / 100.0,
                time: (ms > 0).then(|| std::time::Duration::from_millis(ms)),
            },
            weights,
        )),
    }
}
