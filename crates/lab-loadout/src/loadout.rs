//! The loadout model and its file format (`docs/loadout.md`).
//!
//! A [`Loadout`] is what a leek brings to a fight: its level, the capital it spent on each
//! characteristic, its weapons, chips and components (with their per-instance alteration
//! deltas). Hats, skins and the farmer have no effect on fights and are not modelled; the AI
//! is chosen separately.
//!
//! Files are TOML or JSON. Items are item ids or names:
//!
//! ```toml
//! name = "strength"
//! level = 301
//! weapons = ["m_laser", 47, "weapon_rifle"]
//! chips = ["plasma", "chip_shock", 8]
//!
//! [capital]          # capital spent per characteristic (not characteristic values)
//! life = 250
//! strength = 700
//! tp = 525
//! mp = 120
//!
//! [[components]]
//! item = "core3"
//! delta = { wisdom = 4 }   # optional alteration of this instance
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use lab_arena::suite::Build;
use leekwars_data::rules::Allocation;
use leekwars_data::{Stat, Stats};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Error;
use crate::items::{ItemRef, Items, Kind};
use crate::rules;

/// A component in a slot: its item id and the alteration delta of this instance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentSlot {
    /// Item id (the fight records' `template`).
    pub item: i32,
    /// Alteration delta of this instance, added to the template's bonuses.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub delta: BTreeMap<Stat, i32>,
}

/// What a leek equips. Item ids throughout (weapons: item ids; chips: chip ids, equal to
/// their item ids; components: item ids).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loadout {
    /// A label.
    #[serde(default)]
    pub name: String,
    /// Leek level (1 to 301).
    pub level: u16,
    /// Capital spent per characteristic (not characteristic values).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub capital: BTreeMap<Stat, u32>,
    /// Weapons, in the order the AI sees them.
    #[serde(default)]
    pub weapons: Vec<i32>,
    /// Chips.
    #[serde(default)]
    pub chips: Vec<i32>,
    /// Components.
    #[serde(default)]
    pub components: Vec<ComponentSlot>,
}

/// A component as written in a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentFile {
    /// Item id or name.
    pub item: ItemRef,
    /// Alteration delta.
    #[serde(default)]
    pub delta: BTreeMap<Stat, i32>,
}

/// A loadout as written in a file: items by id or name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoadoutFile {
    /// A label.
    #[serde(default)]
    pub name: String,
    /// Leek level.
    pub level: u16,
    /// Capital spent per characteristic.
    #[serde(default)]
    pub capital: BTreeMap<Stat, u32>,
    /// Weapons.
    #[serde(default)]
    pub weapons: Vec<ItemRef>,
    /// Chips.
    #[serde(default)]
    pub chips: Vec<ItemRef>,
    /// Components.
    #[serde(default)]
    pub components: Vec<ComponentFile>,
}

impl LoadoutFile {
    /// Parses TOML, or JSON when the text starts with `{`.
    pub fn parse(text: &str) -> Result<Self, Error> {
        if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|e| Error::Loadout(e.to_string()))
        } else {
            toml::from_str(text).map_err(|e| Error::Loadout(e.to_string()))
        }
    }

    /// Resolves item names; every unknown item is reported.
    pub fn resolve(&self, items: &Items) -> Result<Loadout, Error> {
        let mut errors = Vec::new();
        let mut ids = |kind: Kind, refs: &[ItemRef]| -> Vec<i32> {
            refs.iter()
                .filter_map(|r| items.resolve(kind, r).map_err(|e| errors.push(e)).ok())
                .collect()
        };
        let weapons = ids(Kind::Weapon, &self.weapons);
        let chips = ids(Kind::Chip, &self.chips);
        let components = self
            .components
            .iter()
            .filter_map(|c| {
                items
                    .resolve(Kind::Component, &c.item)
                    .map(|item| ComponentSlot {
                        item,
                        delta: c.delta.clone(),
                    })
                    .map_err(|e| errors.push(e))
                    .ok()
            })
            .collect();
        if !errors.is_empty() {
            return Err(Error::Loadout(errors.join("; ")));
        }
        Ok(Loadout {
            name: self.name.clone(),
            level: self.level,
            capital: self.capital.clone(),
            weapons,
            chips,
            components,
        })
    }
}

/// Characteristic values as a map without zeros.
pub fn stat_map(stats: &Stats) -> BTreeMap<Stat, i32> {
    stats.iter().filter(|&(_, v)| v != 0).collect()
}

impl Loadout {
    /// Reads a loadout file (TOML or JSON, items by id or name).
    pub fn read(path: &Path, items: &Items) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Loadout(format!("{}: {e}", path.display())))?;
        let file = LoadoutFile::parse(&text)
            .map_err(|e| Error::Loadout(format!("{}: {e}", path.display())))?;
        let mut loadout = file
            .resolve(items)
            .map_err(|e| Error::Loadout(format!("{}: {e}", path.display())))?;
        if loadout.name.is_empty() {
            loadout.name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
        }
        Ok(loadout)
    }

    /// The loadout as TOML.
    pub fn to_toml(&self) -> String {
        // Plain data: serialisation cannot fail.
        toml::to_string(self).unwrap_or_default()
    }

    /// The loadout as JSON.
    pub fn to_json(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Content hash (SHA-256 of the canonical JSON, the label left out).
    pub fn hash(&self) -> String {
        let unnamed = Loadout {
            name: String::new(),
            ..self.clone()
        };
        lab_ledger::sha256_hex(unnamed.to_json().to_string().as_bytes())
    }

    /// The capital allocation.
    pub fn allocation(&self) -> Allocation {
        let mut a = Allocation::default();
        for (&stat, &c) in &self.capital {
            a[stat] = c;
        }
        a
    }

    /// Sets the capital from an allocation (zeros dropped).
    pub fn set_allocation(&mut self, a: &Allocation) {
        self.capital = Stat::ALL
            .into_iter()
            .filter(|&s| a[s] > 0)
            .map(|s| (s, a[s]))
            .collect();
    }

    /// Capital assigned in total.
    pub fn capital_assigned(&self) -> u32 {
        self.capital.values().sum()
    }

    /// Capital of the level (0 for an invalid level).
    pub fn capital_available(&self) -> u32 {
        rules::total_capital(self.level).unwrap_or(0)
    }

    /// Which components count, in slot order: a component whose slots (3 for `recovery_core`
    /// and `recovery_ram`, else 1) no longer fit in the leek's 8 gives nothing (the site's
    /// `total_*` of leeks wearing more than 8 slots, e.g. a ninth component or a recovery
    /// piece past the sixth slot). Components equipped on a leek beyond its slots happen when
    /// a leek keeps pieces across a rebalance; the game shows them but the server ignores
    /// them.
    pub fn active_components(&self, items: &Items) -> Vec<bool> {
        let mut used = 0u32;
        self.components
            .iter()
            .map(|c| {
                let n = items.component_slots(c.item);
                let fits = used + n <= rules::COMPONENT_SLOTS;
                if fits {
                    used += n;
                }
                fits
            })
            .collect()
    }

    /// The loadout without its dead components (those [`Loadout::active_components`] leaves
    /// out): the same final characteristics, within the slots.
    pub fn without_dead_components(&self, items: &Items) -> Loadout {
        let active = self.active_components(items);
        Loadout {
            components: self
                .components
                .iter()
                .zip(active)
                .filter(|(_, a)| *a)
                .map(|(c, _)| c.clone())
                .collect(),
            ..self.clone()
        }
    }

    /// Stats each component instance **creates**: stats of its alteration delta that its
    /// template does not have (the forge's "exception" stats). A leek may have each such stat
    /// created by one component only (`duplicate_exception_stat`, see
    /// [`Loadout::duplicate_exception_stats`]).
    pub fn exception_stats(slot: &ComponentSlot, items: &Items) -> Vec<Stat> {
        let base = items.component_stats(slot.item);
        slot.delta
            .iter()
            .filter(|(s, v)| **v != 0 && !base.iter().any(|(b, _)| b == *s))
            .map(|(s, _)| *s)
            .collect()
    }

    /// Exception stats created by more than one component of the leek, with the slots that
    /// create them. The server refuses to equip such a component (`leek/add-component`), to
    /// alter one into that state (`component/alter`: 409 `duplicate_exception_stat`), and
    /// `loadout/apply` skips it.
    pub fn duplicate_exception_stats(&self, items: &Items) -> BTreeMap<Stat, Vec<usize>> {
        let mut by: BTreeMap<Stat, Vec<usize>> = BTreeMap::new();
        for (i, c) in self.components.iter().enumerate() {
            for s in Self::exception_stats(c, items) {
                by.entry(s).or_default().push(i);
            }
        }
        by.retain(|_, v| v.len() > 1);
        by
    }

    /// Bonuses of the components that count ([`Loadout::active_components`]): templates plus
    /// deltas; unknown components count for nothing.
    pub fn component_bonuses(&self, items: &Items) -> Stats {
        let mut s = Stats::ZERO;
        let active = self.active_components(items);
        for (c, _) in self.components.iter().zip(active).filter(|(_, a)| *a) {
            for &(stat, v) in items.component_stats(c.item) {
                s[stat] += v;
            }
            for (&stat, &v) in &c.delta {
                s[stat] += v;
            }
        }
        s
    }

    /// Final characteristics: the level's base values, what the capital buys and the
    /// components' bonuses (what the engine receives). An invalid level counts as level 1.
    pub fn stats(&self, items: &Items) -> Stats {
        let base = rules::base_stats(self.level.clamp(1, rules::MAX_LEVEL)).unwrap_or_default();
        base + self.allocation().bonuses().stats + self.component_bonuses(items)
    }

    /// The arena's build of this loadout (final characteristics and equipment).
    pub fn to_build(&self, items: &Items) -> Build {
        let s = self.stats(items);
        Build {
            name: self.name.clone(),
            level: i32::from(self.level),
            life: s[Stat::Life],
            tp: s[Stat::Tp],
            mp: s[Stat::Mp],
            strength: s[Stat::Strength],
            wisdom: s[Stat::Wisdom],
            agility: s[Stat::Agility],
            resistance: s[Stat::Resistance],
            science: s[Stat::Science],
            magic: s[Stat::Magic],
            frequency: s[Stat::Frequency],
            cores: s[Stat::Cores],
            ram: s[Stat::Ram],
            weapons: self.weapons.clone(),
            chips: self.chips.clone(),
        }
    }

    /// The same equipment (weapons, chips, components) on another loadout's capital and
    /// level: what changing items without a restat gives.
    pub fn with_items_of(&self, other: &Loadout) -> Loadout {
        Loadout {
            name: other.name.clone(),
            level: self.level,
            capital: self.capital.clone(),
            weapons: other.weapons.clone(),
            chips: other.chips.clone(),
            components: other.components.clone(),
        }
    }

    /// The official import/export format (`leek-wars-loadout`, version 1: items by item
    /// name, capital per characteristic). The level is not part of it.
    pub fn to_official(&self, items: &Items) -> Value {
        let item_name = |id: i32| {
            items
                .item(id)
                .map_or_else(|| Value::from(id), |i| Value::from(i.name.clone()))
        };
        let (forgotten, weapons): (Vec<i32>, Vec<i32>) =
            self.weapons.iter().partition(|&&w| items.forgotten(w));
        json!({
            "type": "leek-wars-loadout",
            "version": 1,
            "name": self.name,
            "weapons": weapons.into_iter().map(item_name).collect::<Vec<_>>(),
            "forgotten_weapons": forgotten.into_iter().map(item_name).collect::<Vec<_>>(),
            "chips": self.chips.iter().map(|&c| item_name(c)).collect::<Vec<_>>(),
            "components": self.components.iter().enumerate().map(|(slot, c)| {
                let mut v = json!({ "slot": slot, "item": item_name(c.item) });
                if !c.delta.is_empty() {
                    v["stats"] = json!(c.delta);
                }
                v
            }).collect::<Vec<_>>(),
            "stats": Stat::ALL.iter().map(|&s| (s.api_name().to_owned(),
                json!(self.capital.get(&s).copied().unwrap_or(0)))).collect::<serde_json::Map<_, _>>(),
        })
    }
}
