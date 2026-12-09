//! Generators of valid loadouts: random builds by archetype, mutation and crossover. Every
//! generated loadout goes through [`repair`] (and [`fill_capital`]), so it validates by
//! construction.

use std::fmt;
use std::str::FromStr;

use leekwars_data::rules::{self as data_rules, Allocation};
use leekwars_data::{EffectType, Stat};
use serde::{Deserialize, Serialize};

use crate::items::{Items, Kind};
use crate::loadout::{ComponentSlot, Loadout};
use crate::rules::{
    COMPONENT_SLOTS, MAX_FORGOTTEN, MAX_LEVEL, capital_for_at_most, next_purchase, normalised,
    weapon_slots,
};

/// SplitMix64: small, fast, and every stream derived from a seed and indices.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rng(u64);

impl Rng {
    /// A generator seeded with `seed`.
    pub fn new(seed: u64) -> Self {
        let mut r = Rng(seed ^ 0x6A09_E667_F3BC_C909);
        r.next_u64();
        r
    }

    /// A generator for stream `parts` of `seed` (a generation, a pair…), independent of the
    /// others.
    pub fn derive(seed: u64, parts: &[u64]) -> Self {
        let mut r = Rng::new(seed);
        for &p in parts {
            r.0 ^= p.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            r.next_u64();
        }
        r
    }

    /// The next 64 bits.
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (0 when `n` is 0).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n.max(1) as u64) as usize
    }

    /// Uniform in `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// True with probability `p`.
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    /// An index drawn with probability proportional to its weight (`None` when every weight
    /// is zero).
    pub fn weighted(&mut self, weights: &[f64]) -> Option<usize> {
        let total: f64 = weights.iter().filter(|w| **w > 0.0).sum();
        if total <= 0.0 {
            return None;
        }
        let mut x = self.unit() * total;
        for (i, &w) in weights.iter().enumerate() {
            if w > 0.0 {
                if x < w {
                    return Some(i);
                }
                x -= w;
            }
        }
        weights.iter().rposition(|&w| w > 0.0)
    }

    /// Shuffles in place.
    pub fn shuffle<T>(&mut self, v: &mut [T]) {
        for i in (1..v.len()).rev() {
            let j = self.below(i + 1);
            v.swap(i, j);
        }
    }

    /// A positive engine seed.
    pub fn fight_seed(&mut self) -> i32 {
        1 + (self.next_u64() % (i32::MAX as u64 - 1)) as i32
    }
}

/// A build family: how capital is split and which items are preferred.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Archetype {
    /// Strength: weapon and chip damage.
    Strength,
    /// Magic: poisons and debuffs.
    Magic,
    /// Science: buffs, nova damage.
    Science,
    /// Agility: critical hits, damage return.
    Agility,
    /// Wisdom: heals.
    Wisdom,
    /// Life and resistance: shields.
    Tank,
    /// No preference.
    Balanced,
}

impl Archetype {
    /// Every archetype.
    pub const ALL: [Archetype; 7] = [
        Archetype::Strength,
        Archetype::Magic,
        Archetype::Science,
        Archetype::Agility,
        Archetype::Wisdom,
        Archetype::Tank,
        Archetype::Balanced,
    ];

    /// Its name.
    pub fn name(self) -> &'static str {
        match self {
            Archetype::Strength => "strength",
            Archetype::Magic => "magic",
            Archetype::Science => "science",
            Archetype::Agility => "agility",
            Archetype::Wisdom => "wisdom",
            Archetype::Tank => "tank",
            Archetype::Balanced => "balanced",
        }
    }

    /// Share of the capital each characteristic gets (before noise).
    fn capital_shares(self) -> &'static [(Stat, f64)] {
        use Stat::*;
        match self {
            Archetype::Strength => &[
                (Tp, 0.27),
                (Mp, 0.07),
                (Strength, 0.33),
                (Life, 0.15),
                (Wisdom, 0.06),
                (Resistance, 0.06),
                (Agility, 0.03),
                (Ram, 0.02),
                (Frequency, 0.01),
            ],
            Archetype::Magic => &[
                (Tp, 0.27),
                (Mp, 0.07),
                (Magic, 0.33),
                (Life, 0.14),
                (Wisdom, 0.10),
                (Resistance, 0.05),
                (Science, 0.02),
                (Ram, 0.02),
            ],
            Archetype::Science => &[
                (Tp, 0.27),
                (Mp, 0.07),
                (Science, 0.30),
                (Strength, 0.10),
                (Life, 0.13),
                (Wisdom, 0.06),
                (Agility, 0.05),
                (Ram, 0.02),
            ],
            Archetype::Agility => &[
                (Tp, 0.27),
                (Mp, 0.07),
                (Agility, 0.30),
                (Strength, 0.14),
                (Life, 0.13),
                (Wisdom, 0.06),
                (Resistance, 0.03),
            ],
            Archetype::Wisdom => &[
                (Tp, 0.25),
                (Mp, 0.07),
                (Wisdom, 0.34),
                (Life, 0.18),
                (Resistance, 0.08),
                (Science, 0.06),
                (Ram, 0.02),
            ],
            Archetype::Tank => &[
                (Tp, 0.22),
                (Mp, 0.06),
                (Life, 0.30),
                (Resistance, 0.22),
                (Wisdom, 0.12),
                (Strength, 0.08),
            ],
            Archetype::Balanced => &[
                (Tp, 0.25),
                (Mp, 0.07),
                (Life, 0.12),
                (Strength, 0.08),
                (Wisdom, 0.08),
                (Agility, 0.08),
                (Resistance, 0.08),
                (Science, 0.08),
                (Magic, 0.08),
                (Frequency, 0.02),
                (Ram, 0.03),
                (Cores, 0.03),
            ],
        }
    }

    /// How much items scaling with each characteristic are preferred.
    fn item_affinity(self, stat: Stat) -> f64 {
        use Stat::*;
        let table: &[(Stat, f64)] = match self {
            Archetype::Strength => &[(Strength, 1.0), (Resistance, 0.3), (Wisdom, 0.3)],
            Archetype::Magic => &[(Magic, 1.0), (Wisdom, 0.3), (Resistance, 0.3)],
            Archetype::Science => &[(Science, 1.0), (Strength, 0.5), (Resistance, 0.3)],
            Archetype::Agility => &[(Agility, 1.0), (Strength, 0.6), (Science, 0.3)],
            Archetype::Wisdom => &[(Wisdom, 1.0), (Resistance, 0.5), (Science, 0.3)],
            Archetype::Tank => &[(Resistance, 1.0), (Life, 1.0), (Wisdom, 0.8)],
            Archetype::Balanced => &[
                (Strength, 0.5),
                (Magic, 0.5),
                (Science, 0.5),
                (Agility, 0.5),
                (Wisdom, 0.5),
                (Resistance, 0.5),
                (Life, 0.5),
            ],
        };
        table
            .iter()
            .find(|(s, _)| *s == stat)
            .map_or(0.0, |(_, w)| *w)
    }

    /// Share of capital of a characteristic in this archetype (0 when none).
    fn share(self, stat: Stat) -> f64 {
        self.capital_shares()
            .iter()
            .find(|(s, _)| *s == stat)
            .map_or(0.0, |(_, w)| *w)
    }
}

impl fmt::Display for Archetype {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Archetype {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        Archetype::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| {
                format!(
                    "unknown archetype `{s}` (one of {})",
                    Archetype::ALL.map(Archetype::name).join(", ")
                )
            })
    }
}

/// The characteristic an effect scales with, as far as build choice goes.
pub fn effect_stat(kind: EffectType) -> Option<Stat> {
    use EffectType::*;
    Some(match kind {
        Damage => Stat::Strength,
        Poison
        | Debuff
        | TotalDebuff
        | ShackleMp
        | ShackleTp
        | ShackleStrength
        | ShackleMagic
        | ShackleAgility
        | ShackleWisdom
        | Vulnerability
        | AbsoluteVulnerability => Stat::Magic,
        Heal | BoostMaxLife | NovaVitality => Stat::Wisdom,
        RelativeShield | AbsoluteShield => Stat::Resistance,
        BuffStrength | BuffAgility | BuffMp | BuffTp | BuffResistance | BuffWisdom | NovaDamage => {
            Stat::Science
        }
        DamageReturn => Stat::Agility,
        LifeDamage => Stat::Life,
        _ => return None,
    })
}

/// The six characteristics an archetype is named after (resistance standing for tanks).
pub const MAIN_STATS: [Stat; 6] = [
    Stat::Strength,
    Stat::Magic,
    Stat::Science,
    Stat::Agility,
    Stat::Wisdom,
    Stat::Resistance,
];

/// The archetype of final characteristics: the largest of the six main characteristics.
pub fn archetype_of_stats(stats: &leekwars_data::Stats) -> Archetype {
    let main = MAIN_STATS
        .into_iter()
        .max_by_key(|&s| stats[s])
        .unwrap_or(Stat::Strength);
    match main {
        Stat::Magic => Archetype::Magic,
        Stat::Science => Archetype::Science,
        Stat::Agility => Archetype::Agility,
        Stat::Wisdom => Archetype::Wisdom,
        Stat::Resistance => Archetype::Tank,
        _ => Archetype::Strength,
    }
}

/// Which items generators may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPolicy {
    /// Only items players can own (default): boss and event items are left out.
    pub obtainable_only: bool,
}

impl Default for ItemPolicy {
    fn default() -> Self {
        ItemPolicy {
            obtainable_only: true,
        }
    }
}

/// Capital-equivalent of one point of a characteristic (roughly what the tiers charge).
fn capital_per_point(stat: Stat) -> f64 {
    match stat {
        Stat::Life => 0.3,
        Stat::Frequency => 1.0,
        Stat::Tp => 60.0,
        Stat::Mp => 80.0,
        Stat::Cores | Stat::Ram => 45.0,
        _ => 0.8,
    }
}

fn item_weight(items: &Items, kind: Kind, id: i32, arch: Archetype, level: u16) -> f64 {
    let effects = match kind {
        Kind::Weapon => items.weapon(id).map(|w| w.effects.as_slice()),
        Kind::Chip => items.chip(id).map(|c| c.effects.as_slice()),
        Kind::Component => None,
    };
    let fit = match kind {
        Kind::Component => {
            let value: f64 = items
                .component_stats(id)
                .iter()
                .map(|&(s, v)| f64::from(v) * capital_per_point(s) * (0.4 + 2.0 * arch.share(s)))
                .sum();
            (value / 40.0).max(0.05)
        }
        _ => {
            let f: f64 = effects
                .into_iter()
                .flatten()
                .filter_map(|e| effect_stat(e.kind))
                .map(|s| arch.item_affinity(s))
                .sum();
            0.15 + f
        }
    };
    // Newer items are usually stronger: a mild preference for high requirements.
    let req = f64::from(items.level(kind, id).unwrap_or(1));
    fit * (0.5 + req / f64::from(level.max(1)))
}

/// Draws items of one kind for an archetype at a level.
struct Picker<'a> {
    items: &'a Items,
    kind: Kind,
    arch: Archetype,
    level: u16,
}

impl Picker<'_> {
    /// Up to `n` distinct items from `pool` (weighted by fit), skipping `taken`.
    fn draw(&self, pool: &[i32], taken: &[i32], n: usize, rng: &mut Rng) -> Vec<i32> {
        let mut candidates: Vec<i32> = pool
            .iter()
            .copied()
            .filter(|i| !taken.contains(i))
            .collect();
        let mut weights: Vec<f64> = candidates
            .iter()
            .map(|&id| item_weight(self.items, self.kind, id, self.arch, self.level))
            .collect();
        let mut out = Vec::new();
        while out.len() < n {
            let Some(i) = rng.weighted(&weights) else {
                break;
            };
            out.push(candidates.swap_remove(i));
            weights.swap_remove(i);
        }
        out
    }
}

/// Makes a loadout valid with as few changes as possible: level clamped; unknown, too high,
/// duplicated (and, by policy, unobtainable) items dropped; one forgotten weapon at most;
/// weapons, components and chips cut to their slots; capital rounded down to what it buys and
/// reduced (largest characteristic first) until it fits the level. Spends nothing: see
/// [`fill_capital`].
pub fn repair(l: &mut Loadout, items: &Items, policy: &ItemPolicy) {
    l.level = l.level.clamp(1, MAX_LEVEL);
    let level = l.level;
    let ok = |kind: Kind, id: i32| {
        items.exists(kind, id)
            && items.level(kind, id).is_some_and(|r| r <= level)
            && (!policy.obtainable_only || items.obtainable(id))
    };
    let mut seen = Vec::new();
    let mut forgotten = 0;
    l.weapons.retain(|&w| {
        let keep = ok(Kind::Weapon, w)
            && !seen.contains(&w)
            && (!items.forgotten(w) || forgotten < MAX_FORGOTTEN);
        if keep {
            seen.push(w);
            if items.forgotten(w) {
                forgotten += 1;
            }
        }
        keep
    });
    l.weapons.truncate(weapon_slots(level));
    let mut seen = Vec::new();
    let mut slots = 0;
    l.components.retain(|c| {
        let size = items.component_slots(c.item);
        let keep = ok(Kind::Component, c.item)
            && !seen.contains(&c.item)
            && slots + size <= COMPONENT_SLOTS;
        if keep {
            seen.push(c.item);
            slots += size;
        }
        keep
    });

    let mut alloc = normalised(&l.allocation());
    let available = data_rules::total_capital(level).unwrap_or(0);
    while alloc.total() > available {
        // Take back the last purchase of the characteristic holding the most capital.
        let Some(stat) = Stat::ALL.into_iter().max_by_key(|&s| alloc[s]) else {
            break;
        };
        let points = data_rules::buy(stat, alloc[stat]).points;
        let (capital, _) = capital_for_at_most(stat, i64::from(points) - 1);
        alloc[stat] = capital;
    }
    l.set_allocation(&alloc);

    let mut seen = Vec::new();
    l.chips.retain(|&c| {
        let keep = ok(Kind::Chip, c) && !seen.contains(&c);
        if keep {
            seen.push(c);
        }
        keep
    });
    let ram = l.stats(items)[Stat::Ram].max(0);
    l.chips.truncate(usize::try_from(ram).unwrap_or(0));
}

/// Spends the capital left, one purchase at a time, on characteristics drawn by the
/// archetype's shares (life, at 1 capital a purchase, takes the last scraps).
pub fn fill_capital(l: &mut Loadout, arch: Archetype, rng: &mut Rng) {
    let available = data_rules::total_capital(l.level.clamp(1, MAX_LEVEL)).unwrap_or(0);
    let mut alloc = l.allocation();
    loop {
        let left = available.saturating_sub(alloc.total());
        if left == 0 {
            break;
        }
        let options: Vec<(Stat, u32)> = Stat::ALL
            .into_iter()
            .map(|s| (s, next_purchase(s, alloc[s]).0))
            .filter(|&(_, price)| price <= left)
            .collect();
        let weights: Vec<f64> = options
            .iter()
            .map(|&(s, _)| arch.share(s) + if s == Stat::Life { 0.02 } else { 0.0 })
            .collect();
        let Some(i) = rng.weighted(&weights) else {
            break;
        };
        let (stat, price) = options[i];
        alloc[stat] += price;
    }
    l.set_allocation(&alloc);
}

fn pick_archetype(arch: Option<Archetype>, rng: &mut Rng) -> Archetype {
    arch.unwrap_or_else(|| Archetype::ALL[rng.below(Archetype::ALL.len())])
}

/// Chooses chips for the free RAM of a loadout.
fn add_chips(l: &mut Loadout, items: &Items, policy: &ItemPolicy, arch: Archetype, rng: &mut Rng) {
    let ram = usize::try_from(l.stats(items)[Stat::Ram].max(0)).unwrap_or(0);
    let want = ram.saturating_sub(rng.below(3).min(ram / 4));
    if want > l.chips.len() {
        let pool = items.available(Kind::Chip, l.level, policy.obtainable_only);
        let extra = Picker {
            items,
            kind: Kind::Chip,
            arch,
            level: l.level,
        }
        .draw(&pool, &l.chips, want - l.chips.len(), rng);
        l.chips.extend(extra);
    }
}

/// A random valid loadout of `level` in an archetype (`None`: one drawn at random).
pub fn random(
    level: u16,
    archetype: Option<Archetype>,
    items: &Items,
    policy: &ItemPolicy,
    rng: &mut Rng,
) -> Loadout {
    let level = level.clamp(1, MAX_LEVEL);
    let arch = pick_archetype(archetype, rng);
    let total = f64::from(data_rules::total_capital(level).unwrap_or(0));
    let shares: Vec<(Stat, f64)> = arch
        .capital_shares()
        .iter()
        .map(|&(s, w)| (s, w * (0.6 + 0.8 * rng.unit())))
        .collect();
    let sum: f64 = shares.iter().map(|(_, w)| w).sum();
    let mut alloc = Allocation::default();
    for (s, w) in shares {
        alloc[s] = (total * w / sum) as u32;
    }
    let mut l = Loadout {
        name: format!("{arch}-{level}"),
        level,
        ..Loadout::default()
    };
    l.set_allocation(&alloc);

    let pool = items.available(Kind::Component, level, policy.obtainable_only);
    let mut used = 0;
    let mut order = Picker {
        items,
        kind: Kind::Component,
        arch,
        level,
    }
    .draw(&pool, &[], pool.len(), rng);
    order.truncate(16);
    for c in order {
        if used >= COMPONENT_SLOTS || rng.chance(0.08) {
            break;
        }
        let size = items.component_slots(c);
        if used + size <= COMPONENT_SLOTS {
            used += size;
            l.components.push(ComponentSlot {
                item: c,
                delta: Default::default(),
            });
        }
    }

    let slots = weapon_slots(level);
    let n = if rng.chance(0.8) {
        slots
    } else {
        1 + rng.below(slots)
    };
    let pool = items.available(Kind::Weapon, level, policy.obtainable_only);
    l.weapons = Picker {
        items,
        kind: Kind::Weapon,
        arch,
        level,
    }
    .draw(&pool, &[], n, rng);
    repair(&mut l, items, policy);
    fill_capital(&mut l, arch, rng);
    add_chips(&mut l, items, policy, arch, rng);
    repair(&mut l, items, policy);
    l
}

/// What [`mutate`] may change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Capital,
    Weapon,
    Chips,
    Component,
}

/// A valid variant of a loadout: one to three changes among moving capital between
/// characteristics, swapping, adding or removing a weapon, chips or a component.
pub fn mutate(l: &Loadout, items: &Items, policy: &ItemPolicy, rng: &mut Rng) -> Loadout {
    let mut out = l.clone();
    let arch = archetype_of_stats(&l.stats(items));
    let changes = 1 + rng.below(3);
    for _ in 0..changes {
        let change = [
            Change::Capital,
            Change::Weapon,
            Change::Chips,
            Change::Component,
        ][rng.weighted(&[0.4, 0.2, 0.25, 0.15]).unwrap_or(0)];
        match change {
            Change::Capital => {
                let mut alloc = out.allocation();
                let total = alloc.total();
                let funded: Vec<Stat> = Stat::ALL.into_iter().filter(|&s| alloc[s] > 0).collect();
                if funded.is_empty() {
                    continue;
                }
                let from = funded[rng.below(funded.len())];
                let amount =
                    ((f64::from(total) * (0.03 + 0.15 * rng.unit())) as u32).clamp(1, alloc[from]);
                alloc[from] -= amount;
                let to_weights: Vec<f64> = Stat::ALL
                    .iter()
                    .map(|&s| if s == from { 0.0 } else { 0.05 + arch.share(s) })
                    .collect();
                let to = Stat::ALL[rng.weighted(&to_weights).unwrap_or(0)];
                alloc[to] += amount;
                out.set_allocation(&alloc);
            }
            Change::Weapon => {
                let pool = items.available(Kind::Weapon, out.level, policy.obtainable_only);
                let slots = weapon_slots(out.level);
                if !out.weapons.is_empty() && (out.weapons.len() >= slots || rng.chance(0.6)) {
                    let i = rng.below(out.weapons.len());
                    out.weapons.remove(i);
                    if rng.chance(0.85) {
                        let taken = out.weapons.clone();
                        let new = Picker {
                            items,
                            kind: Kind::Weapon,
                            arch,
                            level: out.level,
                        }
                        .draw(&pool, &taken, 1, rng);
                        for (k, w) in new.into_iter().enumerate() {
                            out.weapons.insert(i + k, w);
                        }
                    }
                } else {
                    let taken = out.weapons.clone();
                    out.weapons.extend(
                        Picker {
                            items,
                            kind: Kind::Weapon,
                            arch,
                            level: out.level,
                        }
                        .draw(&pool, &taken, 1, rng),
                    );
                }
            }
            Change::Chips => {
                let n = 1 + rng.below(3);
                for _ in 0..n.min(out.chips.len()) {
                    let i = rng.below(out.chips.len());
                    out.chips.remove(i);
                }
                // Refilled below, to the RAM available.
            }
            Change::Component => {
                if !out.components.is_empty() && rng.chance(0.7) {
                    let i = rng.below(out.components.len());
                    out.components.remove(i);
                }
                let used: u32 = out
                    .components
                    .iter()
                    .map(|c| items.component_slots(c.item))
                    .sum();
                let pool: Vec<i32> = items
                    .available(Kind::Component, out.level, policy.obtainable_only)
                    .into_iter()
                    .filter(|&c| used + items.component_slots(c) <= COMPONENT_SLOTS)
                    .collect();
                let taken: Vec<i32> = out.components.iter().map(|c| c.item).collect();
                for c in (Picker {
                    items,
                    kind: Kind::Component,
                    arch,
                    level: out.level,
                })
                .draw(&pool, &taken, 1, rng)
                {
                    out.components.push(ComponentSlot {
                        item: c,
                        delta: Default::default(),
                    });
                }
            }
        }
    }
    repair(&mut out, items, policy);
    fill_capital(&mut out, arch, rng);
    add_chips(&mut out, items, policy, arch, rng);
    repair(&mut out, items, policy);
    out
}

/// A valid child of two loadouts (same level as `a`): each characteristic's capital from one
/// parent, items drawn from both parents' items.
pub fn crossover(
    a: &Loadout,
    b: &Loadout,
    items: &Items,
    policy: &ItemPolicy,
    rng: &mut Rng,
) -> Loadout {
    let (ca, cb) = (a.allocation(), b.allocation());
    let mut alloc = Allocation::default();
    for s in Stat::ALL {
        alloc[s] = if rng.chance(0.5) { ca[s] } else { cb[s] };
    }
    let mut child = Loadout {
        name: a.name.clone(),
        level: a.level,
        ..Loadout::default()
    };
    child.set_allocation(&alloc);
    let mix = |x: &[i32], y: &[i32], n: usize, rng: &mut Rng| -> Vec<i32> {
        let mut pool: Vec<i32> = x.to_vec();
        pool.extend(y.iter().filter(|i| !x.contains(i)));
        rng.shuffle(&mut pool);
        pool.truncate(n);
        pool
    };
    let n = if rng.chance(0.5) {
        a.weapons.len()
    } else {
        b.weapons.len()
    };
    child.weapons = mix(&a.weapons, &b.weapons, n, rng);
    let mut comps: Vec<ComponentSlot> = a.components.clone();
    comps.extend(
        b.components
            .iter()
            .filter(|c| !a.components.iter().any(|x| x.item == c.item))
            .cloned(),
    );
    rng.shuffle(&mut comps);
    child.components = comps;
    let n = (a.chips.len() + b.chips.len()).div_ceil(2);
    child.chips = mix(&a.chips, &b.chips, n, rng);
    repair(&mut child, items, policy);
    let arch = archetype_of_stats(&child.stats(items));
    fill_capital(&mut child, arch, rng);
    add_chips(&mut child, items, policy, arch, rng);
    repair(&mut child, items, policy);
    child
}
