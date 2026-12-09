//! Behaviour descriptors of loadouts: the axes of the MAP-Elites archive.
//!
//! Three coarse, cheap features of a loadout, computed from its final characteristics and its
//! items: the **main characteristic** (the largest of strength, magic, science, agility,
//! wisdom, resistance — six families), the **range profile** (mean maximum range of its
//! weapons, or of its damaging chips without weapons) and the **pace** (movement points per
//! turn point). 6 × 3 × 3 = 54 cells.

use std::fmt;

use leekwars_data::{EffectType, Stat};
use serde::{Deserialize, Serialize};

use crate::generate::{Archetype, archetype_of_stats};
use crate::items::Items;
use crate::loadout::Loadout;

/// Range profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    /// Mean maximum range below 6 cells.
    Short,
    /// 6 to 8 cells.
    Mid,
    /// Above 8 cells.
    Long,
}

/// Movement against action.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pace {
    /// MP/TP below 0.24.
    Static,
    /// MP/TP from 0.24 to 0.30.
    Even,
    /// MP/TP above 0.30.
    Mobile,
}

/// Where a loadout sits in the archive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Descriptor {
    /// Main characteristic family.
    pub main: Archetype,
    /// Range profile.
    pub reach: Reach,
    /// Pace.
    pub pace: Pace,
}

impl Descriptor {
    /// The archive cell (`strength/mid/even`).
    pub fn cell(&self) -> String {
        self.to_string()
    }
}

impl fmt::Display for Descriptor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reach = match self.reach {
            Reach::Short => "short",
            Reach::Mid => "mid",
            Reach::Long => "long",
        };
        let pace = match self.pace {
            Pace::Static => "static",
            Pace::Even => "even",
            Pace::Mobile => "mobile",
        };
        write!(f, "{}/{reach}/{pace}", self.main)
    }
}

fn damaging(kind: EffectType) -> bool {
    matches!(
        kind,
        EffectType::Damage | EffectType::Poison | EffectType::NovaDamage | EffectType::LifeDamage
    )
}

/// Mean maximum range of a loadout's attacks (weapons, else damaging chips; 0 without any).
pub fn mean_reach(l: &Loadout, items: &Items) -> f64 {
    let weapons: Vec<f64> = l
        .weapons
        .iter()
        .filter_map(|&w| items.weapon(w))
        .map(|w| f64::from(w.range.max))
        .collect();
    let ranges = if weapons.is_empty() {
        l.chips
            .iter()
            .filter_map(|&c| items.chip(c))
            .filter(|c| c.effects.iter().any(|e| damaging(e.kind)))
            .map(|c| f64::from(c.range.max))
            .collect()
    } else {
        weapons
    };
    if ranges.is_empty() {
        0.0
    } else {
        ranges.iter().sum::<f64>() / ranges.len() as f64
    }
}

/// The descriptor of a loadout.
pub fn describe(l: &Loadout, items: &Items) -> Descriptor {
    let stats = l.stats(items);
    let reach = mean_reach(l, items);
    let reach = if reach < 6.0 {
        Reach::Short
    } else if reach <= 8.0 {
        Reach::Mid
    } else {
        Reach::Long
    };
    let ratio = f64::from(stats[Stat::Mp]) / f64::from(stats[Stat::Tp].max(1));
    let pace = if ratio < 0.24 {
        Pace::Static
    } else if ratio <= 0.30 {
        Pace::Even
    } else {
        Pace::Mobile
    };
    Descriptor {
        main: archetype_of_stats(&stats),
        reach,
        pace,
    }
}
