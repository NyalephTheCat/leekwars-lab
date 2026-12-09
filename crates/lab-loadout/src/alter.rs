//! Component alterations (`docs/plan.md`): alteration items (vitamins, alloys, boosters) add
//! characteristics to one component instance.
//!
//! The rules come from the game data's `alterations` table and its rules
//! (`alteration_rules`: `component_families`, `efficiency`, `gains`, `weights`, `max_items`)
//! and the components' `capacity`; their meaning is read from the official client's forge
//! (facts only):
//!
//! - an alteration adds `gains[stat][tier]` points of its stat, the tier given by the
//!   efficiency of the alteration's family on the component's family (×1 → tier 0, ×0.2 →
//!   tier 1, ×0.04 → tier 2); TP, MP, cores and RAM ("indivisible") only on the matching
//!   family (the server refuses them elsewhere);
//! - a leek may have each stat its components' templates lack (an "exception" stat) created
//!   by one of its components only (`duplicate_exception_stat`);
//! - the **charge** of an instance is Σ delta × weight (a negative delta counts a quarter): it
//!   can never exceed the component's capacity;
//! - an attempt puts up to `max_items` alterations on one instance; the items and the habs
//!   (round(L² × (1 + 2 × charge-after / capacity)), L the component's item level) are spent
//!   whatever the outcome; each attempt **succeeds, fails or breaks** (the break removes
//!   points) with a probability only the server knows (`component/alteration-preview`).
//!
//! [`plan_alterations`] spends an account's alteration items on a leek's components assuming
//! every attempt succeeds: an upper bound on what they give, to evaluate in fights before
//! trying.

use std::collections::BTreeMap;

use leekwars_data::Stat;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::items::Items;
use crate::loadout::Loadout;

/// Share of a negative delta's weight counted in the charge.
const DEFICIT_REFUND: f64 = 0.25;

/// Stats an alteration can only add on its own family.
const INDIVISIBLE: [Stat; 4] = [Stat::Tp, Stat::Mp, Stat::Cores, Stat::Ram];

/// The alteration rules of a game data snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    /// Points per alteration by stat and tier.
    pub gains: BTreeMap<Stat, [i32; 3]>,
    /// Charge per point by stat.
    pub weights: BTreeMap<Stat, f64>,
    /// Efficiency by (alteration family, component family).
    pub efficiency: BTreeMap<(u8, u8), f64>,
    /// Family of each component (by component id).
    pub families: BTreeMap<i32, u8>,
    /// Alterations per attempt.
    pub max_items: u32,
}

fn stat_named(name: &str) -> Option<Stat> {
    Stat::ALL.into_iter().find(|s| s.api_name() == name)
}

impl Rules {
    /// The rules of the loaded game data (`None` when it has none).
    pub fn of(items: &Items) -> Option<Rules> {
        let r = items.data().other.get("alteration_rules")?;
        let num = |v: &Value| v.as_f64();
        let mut gains = BTreeMap::new();
        for (k, v) in r.get("gains")?.as_object()? {
            let a: Vec<i32> = v
                .as_array()?
                .iter()
                .filter_map(|x| x.as_i64().and_then(|x| i32::try_from(x).ok()))
                .collect();
            if let (Some(s), [a, b, c]) = (stat_named(k), a.as_slice()) {
                gains.insert(s, [*a, *b, *c]);
            }
        }
        let mut weights = BTreeMap::new();
        for (k, v) in r.get("weights")?.as_object()? {
            if let (Some(s), Some(w)) = (stat_named(k), num(v)) {
                weights.insert(s, w);
            }
        }
        let mut efficiency = BTreeMap::new();
        for (a, row) in r.get("efficiency")?.as_object()? {
            for (c, v) in row.as_object()? {
                if let (Ok(a), Ok(c), Some(e)) = (a.parse(), c.parse(), num(v)) {
                    efficiency.insert((a, c), e);
                }
            }
        }
        let mut families = BTreeMap::new();
        for (k, v) in r.get("component_families")?.as_object()? {
            if let (Ok(k), Some(f)) = (k.parse(), v.as_u64().and_then(|f| u8::try_from(f).ok())) {
                families.insert(k, f);
            }
        }
        Some(Rules {
            gains,
            weights,
            efficiency,
            families,
            max_items: r
                .get("max_items")?
                .as_u64()
                .and_then(|m| u32::try_from(m).ok())?,
        })
    }

    /// Points one alteration of `family` adding `stat` gives on a component of
    /// `component_family` (`None`: refused).
    pub fn points(&self, stat: Stat, family: u8, component_family: u8) -> Option<i32> {
        let e = self.efficiency.get(&(family, component_family)).copied()?;
        if INDIVISIBLE.contains(&stat) && e < 1.0 {
            return None;
        }
        let tier = if e >= 1.0 {
            0
        } else if e >= 0.2 {
            1
        } else {
            2
        };
        self.gains.get(&stat).map(|g| g[tier])
    }

    /// Charge of an instance's delta.
    pub fn charge(&self, delta: &BTreeMap<Stat, i32>) -> f64 {
        delta
            .iter()
            .map(|(s, &v)| {
                let p = f64::from(v) * self.weights.get(s).copied().unwrap_or(0.0);
                if v >= 0 { p } else { p * DEFICIT_REFUND }
            })
            .sum()
    }
}

/// Alterations put on one component of a leek.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Application {
    /// Component item id.
    pub component: i32,
    /// Component name.
    pub component_name: String,
    /// Alteration item id.
    pub alteration: i32,
    /// Alteration name.
    pub alteration_name: String,
    /// Items used.
    pub count: u32,
    /// Stat added.
    pub stat: Stat,
    /// Points added (if every attempt succeeds).
    pub points: i32,
}

/// A leek's alteration plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlterationPlan {
    /// The loadout with the alterations applied (every attempt succeeding).
    pub loadout: Loadout,
    /// What goes where.
    pub applications: Vec<Application>,
    /// Attempts (at most `max_items` alterations each, one component each).
    pub attempts: u32,
    /// Habs the attempts cost.
    pub habs: u64,
}

/// Spends the alteration items of `owned` (item id → quantity, decremented) on the
/// components of `l`, greedily by `value(stat)` per point over charge, within each
/// component's capacity. Every attempt is assumed to succeed.
pub fn plan_alterations(
    l: &Loadout,
    items: &Items,
    rules: &Rules,
    owned: &mut BTreeMap<i32, u32>,
    value: impl Fn(Stat) -> f64,
) -> AlterationPlan {
    let data = items.data();
    let mut out = l.clone();
    let mut apps: Vec<Application> = Vec::new();
    let mut habs = 0u64;
    let mut attempts = 0u32;
    let active = l.active_components(items);
    for (si, live) in active.into_iter().enumerate() {
        if !live {
            continue;
        }
        // Stats created (absent from the template) by the leek's other components: this one
        // may not create them too (`duplicate_exception_stat`).
        let blocked = crate::forge::blocked_stats(items, &out.components, si);
        let slot = &mut out.components[si];
        let Some(comp) = items.component(slot.item) else {
            continue;
        };
        let Some(&family) = rules.families.get(&i32::from(comp.id.raw())) else {
            continue;
        };
        let capacity = f64::from(comp.capacity);
        if capacity <= 0.0 {
            continue;
        }
        let mut used = 0u32;
        loop {
            let charge = rules.charge(&slot.delta);
            let best = data
                .alterations
                .iter()
                .filter(|a| owned.get(&i32::from(a.item.raw())).is_some_and(|&q| q > 0))
                .filter(|a| {
                    !blocked.contains(&a.stat) || comp.stats.iter().any(|(t, _)| *t == a.stat)
                })
                .filter_map(|a| {
                    let points = rules.points(a.stat, a.family, family)?;
                    let w = rules.weights.get(&a.stat).copied().unwrap_or(0.0);
                    let cost = f64::from(points) * w;
                    let v = value(a.stat) * f64::from(points);
                    (points > 0 && v > 0.0 && charge + cost <= capacity).then_some((
                        v / cost.max(1e-9),
                        a,
                        points,
                    ))
                })
                .max_by(|x, y| x.0.total_cmp(&y.0));
            let Some((_, a, points)) = best else {
                break;
            };
            let item = i32::from(a.item.raw());
            if let Some(q) = owned.get_mut(&item) {
                *q -= 1;
            }
            *slot.delta.entry(a.stat).or_insert(0) += points;
            used += 1;
            match apps
                .iter_mut()
                .find(|x| x.component == slot.item && x.alteration == item)
            {
                Some(x) => {
                    x.count += 1;
                    x.points += points;
                }
                None => apps.push(Application {
                    component: slot.item,
                    component_name: comp.name.clone(),
                    alteration: item,
                    alteration_name: a.name.clone(),
                    count: 1,
                    stat: a.stat,
                    points,
                }),
            }
        }
        if used > 0 {
            // Attempts of `max_items` each; the price follows the charge after each one
            // (approximated as rising linearly with the items placed).
            let level = f64::from(items.item(slot.item).map_or(1, |i| i.level));
            let n = used.div_ceil(rules.max_items.max(1));
            let final_ratio = rules.charge(&slot.delta) / capacity;
            let start = rules.charge(
                &l.components
                    .iter()
                    .find(|c| c.item == slot.item)
                    .map(|c| c.delta.clone())
                    .unwrap_or_default(),
            ) / capacity;
            for k in 1..=n {
                let ratio = start + (final_ratio - start) * f64::from(k) / f64::from(n);
                habs += (level * level * (1.0 + 2.0 * ratio.max(0.0))).round() as u64;
            }
            attempts += n;
        }
    }
    AlterationPlan {
        loadout: out,
        applications: apps,
        attempts,
        habs,
    }
}

/// What a point of a stat is worth to a leek of `profile` when choosing alterations, in rough
/// capital units (the damage-profile heuristic of `lab plan alter` and `lab plan forge`;
/// damage stats of other profiles count little). Calibrate it in pool Elo with a pool test.
pub fn stat_value(s: Stat, profile: crate::plan::Profile) -> f64 {
    let damage = profile.stats();
    match s {
        Stat::Strength | Stat::Magic | Stat::Science if damage.contains(&s) => 1.0,
        Stat::Strength | Stat::Magic | Stat::Science => 0.05,
        Stat::Life => 0.33,
        Stat::Resistance => 0.8,
        Stat::Wisdom | Stat::Agility | Stat::Frequency => 0.5,
        Stat::Tp => 100.0,
        Stat::Mp => 120.0,
        Stat::Cores => 10.0,
        Stat::Ram => 5.0,
    }
}
