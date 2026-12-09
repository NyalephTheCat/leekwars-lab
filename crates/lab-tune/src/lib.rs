//! Automatic tuning of a Leek Wars AI's numeric constants (unofficial).
//!
//! - [`params`]: constants marked `// @tune MIN MAX …` in the AI's files (the grammar is
//!   documented there and in `docs/tuning.md`), and their substitution into new
//!   content-addressed bundles (only the literals' bytes change);
//! - [`spsa`] and [`cem`]: the optimisers, pure and deterministic (ask / tell over
//!   `[0, 1]^n`), testable without fights;
//! - [`tuner`]: the loop — every candidate is a bundle in the ledger, every evaluation a
//!   match on a suite (paired fights, common seeds within an iteration, fresh pairs at each
//!   iteration), every iteration stored with the optimiser's state so a run resumes where it
//!   stopped; then a **confirmation**: the tuned bundle against the original in a sequential
//!   match on held-out pairs.
//!
//! Tuning reads frozen bundles from the ledger, never live files (B-003). Algorithms,
//! hyper-parameters and the statistics of the confirmation: `docs/tuning.md`.

pub mod cem;
pub mod params;
pub mod rng;
pub mod spsa;
pub mod tuner;

pub use cem::{CemConfig, CemState};
pub use params::{Kind, Param, Scale, Tunables};
pub use spsa::{SpsaConfig, SpsaState};
pub use tuner::{
    Confirm, HOLDOUT_FIRST_PAIR, Method, TuneConfig, TuneEvent, TuneOutcome, TuneSetup, Tuner,
};

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The ledger failed or refused.
    #[error(transparent)]
    Ledger(#[from] lab_ledger::Error),
    /// Fights could not be played.
    #[error(transparent)]
    Arena(#[from] lab_arena::Error),
    /// A `@tune` annotation is malformed, unattached or unknown.
    #[error("@tune: {0}")]
    Annotation(String),
    /// A request or a stored run is invalid.
    #[error("{0}")]
    Invalid(String),
}
