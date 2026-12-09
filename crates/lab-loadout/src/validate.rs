//! Checking a loadout against the game rules, with precise messages.

use std::collections::BTreeSet;
use std::fmt;

use leekwars_data::rules;
use leekwars_data::{Stat, Stats};
use serde::{Deserialize, Serialize};

use crate::items::{Items, Kind};
use crate::loadout::Loadout;
use crate::rules::{COMPONENT_SLOTS, MAX_FORGOTTEN, MAX_LEVEL, next_purchase, weapon_slots};

/// How strict validation is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Items players cannot obtain (boss and event items) are errors rather than warnings.
    pub obtainable_only: bool,
}

/// Whether an issue makes the loadout impossible in the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Allowed, but probably not intended.
    Warning,
    /// The game refuses it.
    Error,
}

/// A problem found in a loadout.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "issue", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Issue {
    /// The level is outside 1 to 301.
    Level {
        /// The level.
        level: u16,
    },
    /// More capital assigned than the level has.
    OverCapital {
        /// Leek level.
        level: u16,
        /// Capital of the level.
        available: u32,
        /// Capital assigned.
        assigned: u32,
    },
    /// Capital assigned to a characteristic that buys nothing (below the next purchase).
    WastedCapital {
        /// The characteristic.
        stat: Stat,
        /// Capital assigned.
        assigned: u32,
        /// Capital actually spent.
        spent: u32,
        /// Price of the next purchase.
        next: u32,
    },
    /// Capital left unspent.
    UnspentCapital {
        /// Capital left.
        left: u32,
    },
    /// The item does not exist as this kind in the game data.
    UnknownItem {
        /// Kind.
        kind: Kind,
        /// Item id.
        id: i32,
    },
    /// The item needs a higher level.
    ItemLevel {
        /// Kind.
        kind: Kind,
        /// Item id.
        id: i32,
        /// Item name.
        name: String,
        /// Level required.
        required: u16,
        /// Leek level.
        level: u16,
    },
    /// The level of a component is not in the game data (trimmed snapshot).
    UnknownItemLevel {
        /// Kind.
        kind: Kind,
        /// Item id.
        id: i32,
        /// Item name.
        name: String,
    },
    /// The same item twice.
    Duplicate {
        /// Kind.
        kind: Kind,
        /// Item id.
        id: i32,
        /// Item name.
        name: String,
    },
    /// More weapons than slots.
    WeaponSlots {
        /// Weapons.
        count: usize,
        /// Slots at this level.
        slots: usize,
        /// Leek level.
        level: u16,
    },
    /// More than one forgotten weapon.
    Forgotten {
        /// Their names.
        names: Vec<String>,
    },
    /// More chips than RAM.
    ChipSlots {
        /// Chips.
        count: usize,
        /// Total RAM (base, capital and components).
        ram: i32,
    },
    /// Components need more than the 8 slots (those past the slots give nothing).
    ComponentSlots {
        /// Slots taken.
        used: u32,
        /// Components that give nothing (past the slots, in slot order).
        #[serde(default)]
        dead: Vec<String>,
    },
    /// Two components create the same stat (a stat their template does not have, added by
    /// an alteration): the server refuses it (`duplicate_exception_stat`).
    DuplicateExceptionStat {
        /// The stat.
        stat: Stat,
        /// The components creating it.
        components: Vec<String>,
    },
    /// An item players cannot own (not buyable, not on the market, not craftable).
    NotObtainable {
        /// Kind.
        kind: Kind,
        /// Item id.
        id: i32,
        /// Item name.
        name: String,
        /// Whether the policy makes it an error.
        error: bool,
    },
    /// A final characteristic the engine cannot play with (life below 1).
    Life {
        /// Final life.
        life: i32,
    },
}

impl Issue {
    /// Error or warning.
    pub fn severity(&self) -> Severity {
        match self {
            Issue::WastedCapital { .. } | Issue::UnspentCapital { .. } => Severity::Warning,
            Issue::NotObtainable { error: false, .. } => Severity::Warning,
            _ => Severity::Error,
        }
    }
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Issue::Level { level } => write!(f, "level {level} is outside 1–{MAX_LEVEL}"),
            Issue::OverCapital {
                level,
                available,
                assigned,
            } => write!(
                f,
                "capital: {assigned} assigned but a level-{level} leek has {available} \
                 ({} over)",
                assigned - available
            ),
            Issue::WastedCapital {
                stat,
                assigned,
                spent,
                next,
            } => write!(
                f,
                "{stat}: {assigned} capital assigned but only {spent} buys points (the next \
                 purchase costs {next}); {} wasted",
                assigned - spent
            ),
            Issue::UnspentCapital { left } => write!(f, "{left} capital left unspent"),
            Issue::UnknownItem { kind, id } => {
                write!(f, "{kind} #{id} does not exist in the game data")
            }
            Issue::ItemLevel {
                kind,
                id,
                name,
                required,
                level,
            } => write!(
                f,
                "{kind} `{name}` (#{id}) requires level {required}, the leek is level {level}"
            ),
            Issue::UnknownItemLevel { kind, id, name } => write!(
                f,
                "{kind} `{name}` (#{id}): its level is not in the game data (trimmed snapshot?)"
            ),
            Issue::Duplicate { kind, id, name } => {
                write!(f, "{kind} `{name}` (#{id}) is equipped more than once")
            }
            Issue::WeaponSlots {
                count,
                slots,
                level,
            } => write!(
                f,
                "{count} weapons but a level-{level} leek has {slots} weapon slots \
                 (2 below level 100, 3 below 200, 4 from 200)"
            ),
            Issue::Forgotten { names } => write!(
                f,
                "{} forgotten weapons ({}): at most {MAX_FORGOTTEN} per leek",
                names.len(),
                names.join(", ")
            ),
            Issue::ChipSlots { count, ram } => write!(
                f,
                "{count} chips but total RAM is {ram} (one chip per RAM point: base 6, \
                 capital and components)"
            ),
            Issue::ComponentSlots { used, dead } => write!(
                f,
                "components take {used} slots, a leek has {COMPONENT_SLOTS} \
                 (recovery_core and recovery_ram take 3 each); past them, giving nothing: {}",
                if dead.is_empty() {
                    "the last ones".to_owned()
                } else {
                    dead.join(", ")
                }
            ),
            Issue::DuplicateExceptionStat { stat, components } => write!(
                f,
                "{stat} is created by {} (an alteration adding a stat the component does not \
                 have): one component per leek may create a stat (duplicate_exception_stat)",
                components.join(" and ")
            ),
            Issue::NotObtainable { kind, id, name, .. } => write!(
                f,
                "{kind} `{name}` (#{id}) cannot be bought, crafted or traded (boss or event item)"
            ),
            Issue::Life { life } => write!(f, "final life {life}: a leek needs at least 1"),
        }
    }
}

/// The result of [`validate`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Validation {
    /// Problems found, errors first.
    pub issues: Vec<Issue>,
    /// Final characteristics.
    #[serde(with = "stats_map")]
    pub stats: Stats,
    /// Capital of the level.
    pub capital_available: u32,
    /// Capital assigned.
    pub capital_assigned: u32,
    /// Component slots taken.
    pub component_slots: u32,
}

mod stats_map {
    use std::collections::BTreeMap;

    use leekwars_data::{Stat, Stats};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(stats: &Stats, s: S) -> Result<S::Ok, S::Error> {
        stats.iter().collect::<BTreeMap<Stat, i32>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Stats, D::Error> {
        let map = BTreeMap::<Stat, i32>::deserialize(d)?;
        let mut stats = Stats::ZERO;
        for (k, v) in map {
            stats[k] = v;
        }
        Ok(stats)
    }
}

impl Validation {
    /// No error (warnings allowed).
    pub fn is_valid(&self) -> bool {
        self.errors().next().is_none()
    }

    /// The errors.
    pub fn errors(&self) -> impl Iterator<Item = &Issue> + '_ {
        self.issues
            .iter()
            .filter(|i| i.severity() == Severity::Error)
    }

    /// The warnings.
    pub fn warnings(&self) -> impl Iterator<Item = &Issue> + '_ {
        self.issues
            .iter()
            .filter(|i| i.severity() == Severity::Warning)
    }
}

/// Checks a loadout against the rules: capital (total by level, price tiers), item existence
/// and levels, duplicates, weapon slots by level, forgotten weapons, chips against total RAM,
/// component slots, obtainability.
pub fn validate(l: &Loadout, items: &Items, policy: &Policy) -> Validation {
    let mut issues = Vec::new();
    let level = l.level;
    let valid_level = (1..=MAX_LEVEL).contains(&level);
    if !valid_level {
        issues.push(Issue::Level { level });
    }

    // Capital.
    let available = l.capital_available();
    let assigned = l.capital_assigned();
    if valid_level && assigned > available {
        issues.push(Issue::OverCapital {
            level,
            available,
            assigned,
        });
    }
    for (&stat, &c) in &l.capital {
        let spent = rules::buy(stat, c).spent;
        if spent < c {
            issues.push(Issue::WastedCapital {
                stat,
                assigned: c,
                spent,
                next: next_purchase(stat, c).0,
            });
        }
    }

    // Items: existence, level, duplicates, obtainability.
    let lists: [(Kind, Vec<i32>); 3] = [
        (Kind::Weapon, l.weapons.clone()),
        (Kind::Chip, l.chips.clone()),
        (
            Kind::Component,
            l.components.iter().map(|c| c.item).collect(),
        ),
    ];
    for (kind, ids) in &lists {
        let mut seen = BTreeSet::new();
        let mut reported = BTreeSet::new();
        for &id in ids {
            if !items.exists(*kind, id) {
                issues.push(Issue::UnknownItem { kind: *kind, id });
                continue;
            }
            let name = items.name(*kind, id);
            if !seen.insert(id) && reported.insert(id) {
                issues.push(Issue::Duplicate {
                    kind: *kind,
                    id,
                    name: name.clone(),
                });
            }
            match items.level(*kind, id) {
                Some(required) if valid_level && required > level => {
                    issues.push(Issue::ItemLevel {
                        kind: *kind,
                        id,
                        name: name.clone(),
                        required,
                        level,
                    });
                }
                Some(_) => {}
                None => issues.push(Issue::UnknownItemLevel {
                    kind: *kind,
                    id,
                    name: name.clone(),
                }),
            }
            if !items.obtainable(id) {
                issues.push(Issue::NotObtainable {
                    kind: *kind,
                    id,
                    name,
                    error: policy.obtainable_only,
                });
            }
        }
    }

    // Slots.
    let slots = weapon_slots(level);
    if l.weapons.len() > slots {
        issues.push(Issue::WeaponSlots {
            count: l.weapons.len(),
            slots,
            level,
        });
    }
    let forgotten: Vec<String> = l
        .weapons
        .iter()
        .filter(|&&w| items.forgotten(w))
        .map(|&w| items.name(Kind::Weapon, w))
        .collect();
    if forgotten.len() > MAX_FORGOTTEN {
        issues.push(Issue::Forgotten { names: forgotten });
    }
    let stats = l.stats(items);
    let ram = stats[Stat::Ram];
    if l.chips.len() > usize::try_from(ram.max(0)).unwrap_or(0) {
        issues.push(Issue::ChipSlots {
            count: l.chips.len(),
            ram,
        });
    }
    let used: u32 = l
        .components
        .iter()
        .map(|c| items.component_slots(c.item))
        .sum();
    if used > COMPONENT_SLOTS {
        let dead = l
            .components
            .iter()
            .zip(l.active_components(items))
            .filter(|(_, a)| !*a)
            .map(|(c, _)| items.name(Kind::Component, c.item))
            .collect();
        issues.push(Issue::ComponentSlots { used, dead });
    }
    for (stat, slots) in l.duplicate_exception_stats(items) {
        issues.push(Issue::DuplicateExceptionStat {
            stat,
            components: slots
                .iter()
                .map(|&i| items.name(Kind::Component, l.components[i].item))
                .collect(),
        });
    }
    if stats[Stat::Life] < 1 {
        issues.push(Issue::Life {
            life: stats[Stat::Life],
        });
    }
    if valid_level && assigned < available {
        // Any remainder could still buy something (life costs 1 per purchase).
        issues.push(Issue::UnspentCapital {
            left: available - assigned,
        });
    }
    issues.sort_by_key(|i| std::cmp::Reverse(i.severity()));
    Validation {
        issues,
        stats,
        capital_available: available,
        capital_assigned: assigned,
        component_slots: used,
    }
}
