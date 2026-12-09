//! Loadouts of real leeks: fight records (`fight/get`, the `data.leeks` entries with their
//! `equipment`), the site's `leek/get` shape, and the official loadout format.
//!
//! Records give **final** characteristics, not capital. The capital spent on each
//! characteristic is inferred: final − base of the level − components (template bonuses plus
//! the instance deltas the record lists), priced with the tiers of
//! [`leekwars_data::rules`]. When that difference is not a number of points purchases can
//! land on (or is negative), the import keeps the closest loadout below it and reports the
//! difference as a [`Imported::residual`]: something the rules as modelled do not explain.

use std::collections::BTreeMap;
use std::path::Path;

use leekwars_data::{Stat, Stats};
use serde_json::Value;

use crate::Error;
use crate::items::{ItemRef, Items, Kind};
use crate::loadout::{ComponentFile, ComponentSlot, Loadout, LoadoutFile};
use crate::rules;

/// A loadout read from a real leek.
#[derive(Clone, Debug, PartialEq)]
pub struct Imported {
    /// Where it comes from (`fight 123 entity 4`, `leek 5678`).
    pub source: String,
    /// The inferred loadout.
    pub loadout: Loadout,
    /// The real final characteristics.
    pub real: Stats,
    /// Real − the loadout's characteristics: zero when the rules explain the leek exactly.
    pub residual: Stats,
}

impl Imported {
    /// Whether the loadout reproduces the real characteristics exactly.
    pub fn exact(&self) -> bool {
        self.residual == Stats::ZERO
    }
}

fn int(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
}

/// Item ids of a list of items: plain ids, or objects with a `template` (or `id`).
fn ids(list: Option<&Value>) -> Vec<i32> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            int(v)
                .or_else(|| v.get("template").and_then(int))
                .or_else(|| v.get("id").and_then(int))
        })
        .filter_map(|v| i32::try_from(v).ok())
        .collect()
}

/// A component instance's alteration deltas (`{"wisdom": 4, …}`), zeros dropped.
fn delta(stats: Option<&Value>) -> BTreeMap<Stat, i32> {
    stats
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, x)| Some((k.parse().ok()?, i32::try_from(int(x)?).ok()?)))
        .filter(|&(_, x)| x != 0)
        .collect()
}

fn components(list: Option<&Value>) -> Vec<ComponentSlot> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let item = int(v).or_else(|| v.get("template").and_then(int))?;
            Some(ComponentSlot {
                item: i32::try_from(item).ok()?,
                delta: delta(v.get("stats")),
            })
        })
        .collect()
}

/// Whether a JSON value is a fight record (has `data.leeks`).
pub fn is_fight_record(v: &Value) -> bool {
    v.pointer("/data/leeks").is_some_and(Value::is_array)
}

/// Whether a JSON value is in the official loadout format.
pub fn is_official(v: &Value) -> bool {
    v.get("type").and_then(Value::as_str) == Some("leek-wars-loadout")
}

/// Whether a fight record entry is a leek with its equipment (not a summon, a turret or a
/// chest, and not an old record without equipment).
pub fn is_equipped_leek(entry: &Value) -> bool {
    let summon = entry
        .get("summon")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let leek = entry.get("type").and_then(int).unwrap_or(0) == 0;
    !summon && leek && entry.get("equipment").is_some() && entry.get("level").is_some()
}

/// Imports one leek: a fight record entry (`equipment` object) or a `leek/get` response
/// (`weapons`/`chips`/`components` at the top, `total_<stat>` preferred to `<stat>` when
/// present).
pub fn from_leek(entry: &Value, items: &Items, source: &str) -> Result<Imported, Error> {
    let level = entry
        .get("level")
        .and_then(int)
        .and_then(|l| u16::try_from(l).ok())
        .ok_or_else(|| Error::Import(format!("{source}: no level")))?;
    let equipment = entry.get("equipment").unwrap_or(entry);
    let mut real = Stats::ZERO;
    for stat in Stat::ALL {
        let total = entry.get(format!("total_{}", stat.api_name()));
        let value = total
            .or_else(|| entry.get(stat.api_name()))
            .and_then(int)
            .ok_or_else(|| Error::Import(format!("{source}: no {stat}")))?;
        real[stat] = i32::try_from(value).unwrap_or(0);
    }
    let mut loadout = Loadout {
        name: source.replace(' ', "-"),
        level,
        capital: BTreeMap::new(),
        weapons: ids(equipment.get("weapons")),
        chips: ids(equipment.get("chips")),
        components: components(equipment.get("components")),
    };
    let base = rules::base_stats(level.clamp(1, rules::MAX_LEVEL)).unwrap_or_default();
    let from_components = loadout.component_bonuses(items);
    for stat in Stat::ALL {
        let bought =
            i64::from(real[stat]) - i64::from(base[stat]) - i64::from(from_components[stat]);
        let (capital, _) = rules::capital_for_at_most(stat, bought);
        if capital > 0 {
            loadout.capital.insert(stat, capital);
        }
    }
    let got = loadout.stats(items);
    let mut residual = Stats::ZERO;
    for stat in Stat::ALL {
        residual[stat] = real[stat] - got[stat];
    }
    Ok(Imported {
        source: source.to_owned(),
        loadout,
        real,
        residual,
    })
}

/// Every equipped leek of a fight record, named `fight <id> entity <id>`.
pub fn from_record(record: &Value, items: &Items) -> Vec<Result<Imported, Error>> {
    let fight = record.get("id").and_then(int).unwrap_or(0);
    record
        .pointer("/data/leeks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|e| is_equipped_leek(e))
        .map(|e| {
            let entity = e.get("id").and_then(int).unwrap_or(0);
            from_leek(e, items, &format!("fight {fight} entity {entity}"))
        })
        .collect()
}

/// A loadout in the official format (`leek-wars-loadout`, version 1), which has no level.
pub fn from_official(v: &Value, level: u16, items: &Items) -> Result<Loadout, Error> {
    let refs = |key: &str| -> Vec<ItemRef> {
        v.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|x| match x {
                Value::String(s) => Some(ItemRef::Name(s.clone())),
                x => int(x).and_then(|i| i32::try_from(i).ok()).map(ItemRef::Id),
            })
            .collect()
    };
    let mut weapons = refs("weapons");
    weapons.extend(refs("forgotten_weapons"));
    let components = v
        .get("components")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let item = match c.get("item")? {
                Value::String(s) => ItemRef::Name(s.clone()),
                x => ItemRef::Id(i32::try_from(int(x)?).ok()?),
            };
            Some(ComponentFile {
                item,
                delta: delta(c.get("stats")),
            })
        })
        .collect();
    let capital = v
        .get("stats")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(k, x)| Some((k.parse().ok()?, u32::try_from(int(x)?).ok()?)))
        .filter(|&(_, c)| c > 0)
        .collect();
    LoadoutFile {
        name: v
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        level,
        capital,
        weapons,
        chips: refs("chips"),
        components,
    }
    .resolve(items)
}

/// Distinct equipped leeks of a fight corpus (`leekwars-fightlog` monthly files), in corpus
/// order: the same level, characteristics and equipment count once.
pub fn from_corpus(dir: &Path, items: &Items) -> Result<Vec<Imported>, Error> {
    let corpus = leekwars_fightlog::corpus::Corpus::new(dir);
    let records = corpus
        .raw_records()
        .map_err(|e| Error::Import(format!("corpus {}: {e}", dir.display())))?;
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for record in records {
        let record = record.map_err(|e| Error::Import(format!("corpus {}: {e}", dir.display())))?;
        let fight = record.get("id").and_then(int).unwrap_or(0);
        for e in record
            .pointer("/data/leeks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|e| is_equipped_leek(e))
        {
            let mut key = Vec::new();
            for stat in Stat::ALL {
                key.push(e.get(stat.api_name()).cloned().unwrap_or(Value::Null));
            }
            key.push(e.get("level").cloned().unwrap_or(Value::Null));
            key.push(e.get("equipment").cloned().unwrap_or(Value::Null));
            if !seen.insert(Value::Array(key).to_string()) {
                continue;
            }
            let entity = e.get("id").and_then(int).unwrap_or(0);
            out.push(from_leek(
                e,
                items,
                &format!("fight {fight} entity {entity}"),
            )?);
        }
    }
    Ok(out)
}

/// Explains a residual in words (`life +2, agility +1`).
pub fn describe_residual(residual: &Stats) -> String {
    residual
        .iter()
        .filter(|&(_, v)| v != 0)
        .map(|(s, v)| format!("{s} {v:+}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which kinds of items a loadout lists that the data does not know (import of records made
/// with newer game data).
pub fn unknown_items(l: &Loadout, items: &Items) -> Vec<(Kind, i32)> {
    let mut out: Vec<(Kind, i32)> = l
        .weapons
        .iter()
        .filter(|&&w| !items.exists(Kind::Weapon, w))
        .map(|&w| (Kind::Weapon, w))
        .collect();
    out.extend(
        l.chips
            .iter()
            .filter(|&&c| !items.exists(Kind::Chip, c))
            .map(|&c| (Kind::Chip, c)),
    );
    out.extend(
        l.components
            .iter()
            .filter(|c| !items.exists(Kind::Component, c.item))
            .map(|c| (Kind::Component, c.item)),
    );
    out
}
