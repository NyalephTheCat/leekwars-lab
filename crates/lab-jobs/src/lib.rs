//! Distributed execution of the Leek Wars lab's fights (unofficial): matches, scorecards and
//! tuning runs use the cores of several machines through the PostgreSQL ledger (D-020,
//! `docs/jobs.md`).
//!
//! - [`Distributed`]: the coordinator side, a [`RemotePairs`](lab_arena::RemotePairs) for an
//!   [`Arena`](lab_arena::Arena): a match's rounds become jobs of a few pairs in the ledger's
//!   queue ([`lab_ledger::jobs`]), the next round is queued ahead, and results come back in
//!   pair order, so the match is decided exactly as it would be locally (B-008, B-020);
//! - [`worker`]: `lab worker`: claims jobs of its own engine build, fetches the AI bundles,
//!   suites and game data from the ledger (cached), compiles plugins locally, plays the fights
//!   on a `leekwars-batch` pool and writes the fight rows back under its lease;
//! - [`data`]: the game data bytes a coordinator uploads and workers load.

pub mod coordinator;
pub mod data;
pub mod worker;

pub use coordinator::{Distributed, DistributedOptions, WaitStatus};
pub use worker::{WorkerEvent, WorkerOptions, WorkerStats};

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The ledger failed or refused.
    #[error(transparent)]
    Ledger(#[from] lab_ledger::Error),
    /// Loading or playing failed.
    #[error(transparent)]
    Arena(#[from] lab_arena::Error),
    /// A file could not be read or written.
    #[error("{path}: {message}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        message: String,
    },
    /// Something is inconsistent.
    #[error("{0}")]
    Invalid(String),
}

impl Error {
    pub(crate) fn io(path: &std::path::Path, e: impl std::fmt::Display) -> Self {
        Error::Io {
            path: path.display().to_string(),
            message: e.to_string(),
        }
    }
}

impl From<Error> for lab_arena::Error {
    fn from(e: Error) -> Self {
        match e {
            Error::Ledger(e) => lab_arena::Error::Ledger(e),
            Error::Arena(e) => e,
            other => lab_arena::Error::Run(other.to_string()),
        }
    }
}
