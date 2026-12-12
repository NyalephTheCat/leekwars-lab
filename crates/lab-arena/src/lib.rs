//! Evaluation of Leek Wars AIs (unofficial): which of two AIs is stronger, by how much, and
//! how an AI does per fight type.
//!
//! - [`suite`]: suites (fight type, team size, leek builds listed or drawn from real fights,
//!   pairing, seeds), resolved into immutable, content-addressed versions;
//! - [`runner`]: matches of paired fights (same seed and builds, sides swapped) over a
//!   `leekwars-batch` pool, stored round by round in the ledger, sequential (stop when the
//!   test decides) or fixed;
//! - [`stats`]: Elo, the pentanomial GSPRT, Bradley–Terry ratings, confidence intervals;
//! - [`report`]: scorecards per fight type and opponent, win-rate matrices;
//! - [`data`]: game data snapshots and the engine version results are tagged with;
//! - [`native`]: native AIs (`lab-search`, `native:<spec>`) as ledger pseudo-bundles, and
//!   their fights;
//! - [`gate`]: regression gates, a new version of an AI against its last accepted one on
//!   several suites (B-030);
//! - [`remote`]: the hook through which pairs are played by distributed workers (`lab-jobs`);
//! - [`royale`]: battle royales, their play and the finishing ranks of their leeks (B-032);
//! - [`profile`]: operation profiles of an AI over a suite's fights (functions, lines, turns).
//!
//! The statistics and the reasons behind them: `docs/statistics.md`.

pub mod data;
pub mod gate;
pub mod native;
pub mod profile;
pub mod remote;
pub mod report;
pub mod royale;
pub mod runner;
pub mod stats;
pub mod suite;

pub use data::{GameData, engine_version};
pub use gate::{GateParams, GateReport, SuiteOutcome, SuiteResult};
pub use profile::{EntityChoice, ProfileOptions, ProfileReport};
pub use remote::{PairsRequest, RemotePairs};
pub use report::{Matrix, Scorecard, ScorecardRow, matrix, scorecard};
pub use runner::{
    Arena, ChestStats, LoadedAi, MatchOptions, MatchProgress, MatchReport, Mode, RoyaleStats,
};
pub use stats::{Estimate, Pentanomial, ScoreSample, Sprt, TestParams, Verdict};
pub use suite::{ChestRule, Cores, Suite, SuiteFile};

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The ledger failed or refused.
    #[error(transparent)]
    Ledger(#[from] lab_ledger::Error),
    /// A suite is invalid.
    #[error("suite: {0}")]
    Suite(String),
    /// Game data could not be loaded or does not fit.
    #[error("game data: {0}")]
    Data(String),
    /// An AI cannot play.
    #[error("{0}")]
    Ai(String),
    /// Fights could not be run.
    #[error("run: {0}")]
    Run(String),
}
