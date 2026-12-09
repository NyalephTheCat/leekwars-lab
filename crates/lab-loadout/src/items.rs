//! The equipment catalogue a loadout draws from: weapons, chips and components of a game data
//! snapshot, by item id, with their level requirements and whether players can obtain them.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::Path;

use leekwars_data::{Chip, Component, GameData, Id, Item, Stat, Weapon};
use serde::{Deserialize, Serialize};

use crate::Error;

/// What kind of equipment an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A weapon (item id, what LeekScript's `WEAPON_*` constants hold).
    Weapon,
    /// A chip (chip id = item id).
    Chip,
    /// A component (item id, the fight records' `template`).
    Component,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Weapon => "weapon",
            Kind::Chip => "chip",
            Kind::Component => "component",
        })
    }
}

/// An item named in a loadout file: its item id, or a name (`"m_laser"`, `"weapon_m_laser"`,
/// `"chip_plasma"`, `"core3"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ItemRef {
    /// Item id.
    Id(i32),
    /// Weapon, chip, component or item name.
    Name(String),
}

impl From<i32> for ItemRef {
    fn from(id: i32) -> Self {
        ItemRef::Id(id)
    }
}

/// Components taking three slots instead of one (client `leek.vue`, generator
/// `LoadoutClass.java`: templates 406 and 407).
const THREE_SLOT_COMPONENTS: [&str; 2] = ["recovery_core", "recovery_ram"];

/// The equipment of a game data snapshot.
#[derive(Clone, Debug)]
pub struct Items {
    data: GameData,
    component_by_item: HashMap<u16, Id<Component>>,
    crafted: HashSet<u16>,
}

fn raw(id: i32) -> Option<u16> {
    u16::try_from(id).ok()
}

impl Items {
    /// The catalogue of a parsed snapshot.
    pub fn new(data: GameData) -> Self {
        let component_by_item = data
            .components
            .iter()
            .map(|c| (c.item.raw(), c.id))
            .collect();
        let crafted = data.schemes.iter().map(|s| s.result.raw()).collect();
        Items {
            data,
            component_by_item,
            crafted,
        }
    }

    /// Parses a `data/get-all` response.
    pub fn from_json(bytes: &[u8]) -> Result<Self, Error> {
        GameData::from_json(bytes)
            .map(Self::new)
            .map_err(|e| Error::Data(e.to_string()))
    }

    /// Loads a snapshot directory (one holding `snapshot.toml`), the latest snapshot of a
    /// directory of snapshots, or a plain `data/get-all` JSON file: the same inputs as the
    /// arena's game data.
    pub fn load(path: &Path) -> Result<Self, Error> {
        use leekwars_data::snapshot::SnapshotDir;
        let err = |e: &dyn fmt::Display| Error::Data(format!("{}: {e}", path.display()));
        if path.is_file() {
            let bytes = std::fs::read(path).map_err(|e| err(&e))?;
            return Self::from_json(&bytes);
        }
        let dir = if path.join("snapshot.toml").is_file() {
            SnapshotDir::open(path).map_err(|e| err(&e))?
        } else {
            SnapshotDir::latest(path)
                .map_err(|e| err(&e))?
                .ok_or_else(|| Error::Data(format!("no snapshot under {}", path.display())))?
        };
        Ok(Self::new(dir.game_data().map_err(|e| err(&e))?))
    }

    /// The game data.
    pub fn data(&self) -> &GameData {
        &self.data
    }

    /// The data's `master_version`.
    pub fn master_version(&self) -> &str {
        &self.data.version.master_version
    }

    /// The weapon with this item id.
    pub fn weapon(&self, item: i32) -> Option<&Weapon> {
        self.data.weapon_by_item(Id::new(raw(item)?))
    }

    /// The chip with this id.
    pub fn chip(&self, id: i32) -> Option<&Chip> {
        self.data.chips.get(Id::new(raw(id)?))
    }

    /// The component with this item id.
    pub fn component(&self, item: i32) -> Option<&Component> {
        let id = self.component_by_item.get(&raw(item)?)?;
        self.data.components.get(*id)
    }

    /// The catalogue entry of an item.
    pub fn item(&self, id: i32) -> Option<&Item> {
        self.data.items.get(Id::new(raw(id)?))
    }

    /// Whether the item exists as this kind.
    pub fn exists(&self, kind: Kind, id: i32) -> bool {
        match kind {
            Kind::Weapon => self.weapon(id).is_some(),
            Kind::Chip => self.chip(id).is_some(),
            Kind::Component => self.component(id).is_some(),
        }
    }

    /// Level required to equip the item (weapons and chips carry it; components take their
    /// item's). `None` when unknown.
    pub fn level(&self, kind: Kind, id: i32) -> Option<u16> {
        match kind {
            Kind::Weapon => self.weapon(id).map(|w| w.level),
            Kind::Chip => self.chip(id).map(|c| c.level),
            Kind::Component => self.item(id).map(|i| i.level),
        }
    }

    /// The item's name (`"m_laser"`, `"plasma"`, `"core3"`), or `#id` when unknown.
    pub fn name(&self, kind: Kind, id: i32) -> String {
        let name = match kind {
            Kind::Weapon => self.weapon(id).map(|w| w.name.clone()),
            Kind::Chip => self.chip(id).map(|c| c.name.clone()),
            Kind::Component => self.component(id).map(|c| c.name.clone()),
        };
        name.unwrap_or_else(|| format!("#{id}"))
    }

    /// Whether players can own the item: buyable with habs or crystals, sold on the market,
    /// or produced by a crafting scheme. Boss and event items (`apocalypse`, …) are not.
    /// Items absent from the catalogue (trimmed data) count as obtainable.
    pub fn obtainable(&self, id: i32) -> bool {
        match self.item(id) {
            Some(item) => {
                item.buyable
                    || item.buyable_crystals
                    || item.market
                    || raw(id).is_some_and(|r| self.crafted.contains(&r))
            }
            None => true,
        }
    }

    /// Whether the weapon is a forgotten one (at most one per leek).
    pub fn forgotten(&self, item: i32) -> bool {
        self.weapon(item).is_some_and(|w| w.forgotten)
    }

    /// Component slots the component takes (1, or 3 for `recovery_core` and
    /// `recovery_ram`).
    pub fn component_slots(&self, item: i32) -> u32 {
        match self.component(item) {
            Some(c) if THREE_SLOT_COMPONENTS.contains(&c.name.as_str()) => 3,
            _ => 1,
        }
    }

    /// Characteristic bonuses of a component's template.
    pub fn component_stats(&self, item: i32) -> &[(Stat, i32)] {
        self.component(item).map_or(&[], |c| c.stats.as_slice())
    }

    /// Item ids of every item of a kind, in id order.
    pub fn all(&self, kind: Kind) -> Vec<i32> {
        match kind {
            Kind::Weapon => self
                .data
                .weapons
                .iter()
                .map(|w| i32::from(w.item.raw()))
                .collect(),
            Kind::Chip => self
                .data
                .chips
                .iter()
                .map(|c| i32::from(c.id.raw()))
                .collect(),
            Kind::Component => {
                let mut ids: Vec<i32> = self
                    .data
                    .components
                    .iter()
                    .map(|c| i32::from(c.item.raw()))
                    .collect();
                ids.sort_unstable();
                ids
            }
        }
    }

    /// Items of a kind a leek of `level` can equip (level requirement met, level known), and
    /// only obtainable ones when `obtainable_only`.
    pub fn available(&self, kind: Kind, level: u16, obtainable_only: bool) -> Vec<i32> {
        self.all(kind)
            .into_iter()
            .filter(|&id| self.level(kind, id).is_some_and(|l| l <= level))
            .filter(|&id| !obtainable_only || self.obtainable(id))
            .collect()
    }

    /// Resolves a reference to an item id of `kind`: ids are checked, names are looked up as
    /// the kind's own name (`m_laser`) or as an item name (`weapon_m_laser`).
    pub fn resolve(&self, kind: Kind, r: &ItemRef) -> Result<i32, String> {
        match r {
            ItemRef::Id(id) => {
                if self.exists(kind, *id) {
                    Ok(*id)
                } else {
                    Err(format!("no {kind} with item id {id}"))
                }
            }
            ItemRef::Name(name) => {
                let own = match kind {
                    Kind::Weapon => self
                        .data
                        .weapons
                        .by_name(name)
                        .map(|w| i32::from(w.item.raw())),
                    Kind::Chip => self.data.chips.by_name(name).map(|c| i32::from(c.id.raw())),
                    Kind::Component => self
                        .data
                        .components
                        .by_name(name)
                        .map(|c| i32::from(c.item.raw())),
                };
                own.or_else(|| {
                    self.data
                        .items
                        .by_name(name)
                        .map(|i| i32::from(i.id.raw()))
                        .filter(|&id| self.exists(kind, id))
                })
                .ok_or_else(|| format!("no {kind} named `{name}`"))
            }
        }
    }
}
