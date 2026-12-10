//! Leek Wars leek loadouts (unofficial): what a leek equips, whether the game allows it, and
//! which loadouts are strong.
//!
//! - [`loadout`]: the model (level, capital per characteristic, weapons, chips, components
//!   with their alteration deltas) and its TOML/JSON file format; conversion to the arena's
//!   suite builds and to the official loadout format;
//! - [`validate`](mod@validate): the game rules (capital by level and price tiers, item
//!   levels, weapon, chip and component slots, duplicates, forgotten weapons, obtainable
//!   items) with precise messages; [`rules`] holds the slot rules, [`items`] the equipment catalogue;
//! - [`import`]: loadouts of real leeks (fight records, `leek/get`, official format), the
//!   capital inferred from final characteristics;
//! - [`generate`]: random valid builds by archetype, mutation and crossover that stay valid;
//! - [`eval`]: paired fights of builds against builds, one AI driving both sides;
//! - [`search`]: MAP-Elites over behaviour descriptors ([`descriptor`]), resumable, with a
//!   sequential confirmation of the top builds against the starting build;
//! - [`counter`]: counter-picking — which of my loadouts against which opponent archetype;
//! - [`alter`]: component alterations (vitamins, alloys, boosters): rules and an upper bound;
//! - [`forge`]: alteration attempts, their odds (server previews, fitted model) and expected
//!   value, and a sequenced plan;
//! - [`avail`]: what an account can equip and at what cost (inventory, stock, crafting,
//!   purchases, restat potions), checked for all its leeks at once;
//! - [`plan`]: a leek's changes under its account's means: a constrained local search and the
//!   paired test of a candidate against the worn loadout on a pool;
//! - [`reoptimize`]: one leek's changes after a level-up, by tier (spend the new capital and
//!   re-equip owned items; purchases, restat, forge as options), played in each fight type;
//! - [`store`]: runs, archives and evaluations in the ledger.
//!
//! Design and reasons: `docs/loadout.md`.

pub mod alter;
pub mod avail;
pub mod boss;
pub mod counter;
pub mod descriptor;
pub mod eval;
pub mod forge;
pub mod generate;
pub mod import;
pub mod items;
pub mod loadout;
pub mod plan;
pub mod reoptimize;
pub mod rules;
pub mod search;
pub mod store;
pub mod validate;

pub use descriptor::{Descriptor, describe};
pub use eval::{Evaluator, Score, SidePair};
pub use generate::{Archetype, ItemPolicy, Rng};
pub use items::{ItemRef, Items, Kind};
pub use loadout::{ComponentSlot, Loadout, LoadoutFile};
pub use validate::{Issue, Policy, Severity, Validation, validate};

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The ledger failed or refused.
    #[error(transparent)]
    Ledger(#[from] lab_ledger::Error),
    /// The arena refused (suite, data).
    #[error(transparent)]
    Arena(#[from] lab_arena::Error),
    /// Game data could not be loaded.
    #[error("game data: {0}")]
    Data(String),
    /// A loadout file is invalid.
    #[error("loadout: {0}")]
    Loadout(String),
    /// A real leek could not be imported.
    #[error("import: {0}")]
    Import(String),
    /// Fights could not be run.
    #[error("run: {0}")]
    Run(String),
    /// A search or counter-pick cannot run.
    #[error("{0}")]
    Search(String),
}
