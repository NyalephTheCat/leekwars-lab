//! Loadout rules that are not in the game data: slots by level. Capital (total by level, the
//! price tiers of each characteristic, base characteristics) comes from
//! [`leekwars_data::rules`].
//!
//! Sources (facts read from the official client and generator, `docs/loadout.md`):
//! weapon slots `group.vue` (2 below level 100, 3 below 200, then 4) and the server's
//! `max_weapons`; one chip per point of total RAM (`leek.vue`, generator `Entity.addChip`);
//! 8 component slots, `recovery_core` and `recovery_ram` taking 3 (`leek.vue`,
//! `LoadoutClass.java`); at most one forgotten weapon (`leek.vue`,
//! `error_weapon_two_forgotten`); one copy of each item per leek; item level ≤ leek level.

use leekwars_data::Stat;
use leekwars_data::rules::{self, Allocation};

pub use leekwars_data::rules::{MAX_LEVEL, base_stats, total_capital};

/// Component slots of every leek.
pub const COMPONENT_SLOTS: u32 = 8;

/// Forgotten weapons a leek may hold.
pub const MAX_FORGOTTEN: usize = 1;

/// Weapon slots at `level`: 2 below 100, 3 below 200, 4 from 200.
pub fn weapon_slots(level: u16) -> usize {
    match level {
        0..100 => 2,
        100..200 => 3,
        _ => 4,
    }
}

/// Capital of the next purchase of `stat` once `capital` has been spent on it, and the points
/// it gives.
pub fn next_purchase(stat: Stat, capital: u32) -> (u32, u32) {
    let bought = rules::buy(stat, capital).points;
    let tier = rules::tiers(stat)
        .iter()
        .rev()
        .find(|t| t.from <= bought)
        .copied()
        .unwrap_or(rules::tiers(stat)[0]);
    (tier.capital, tier.points)
}

/// The capital spent on the largest number of points of `stat` not above `points`, and those
/// points (purchases come in tier-sized steps: life by 4 at first, so 5 points cost the same
/// as 4).
pub fn capital_for_at_most(stat: Stat, points: i64) -> (u32, u32) {
    let (mut bought, mut capital) = (0u32, 0u32);
    if points <= 0 {
        return (0, 0);
    }
    loop {
        let (price, step) = next_purchase(stat, capital);
        if i64::from(bought + step) > points {
            return (capital, bought);
        }
        bought += step;
        capital += price;
    }
}

/// Capital assigned to `stat` that buys nothing (the remainder below the next purchase).
pub fn wasted(stat: Stat, capital: u32) -> u32 {
    capital - rules::buy(stat, capital).spent
}

/// The allocation with every characteristic's capital rounded down to what it spends.
pub fn normalised(alloc: &Allocation) -> Allocation {
    let mut out = *alloc;
    for stat in Stat::ALL {
        out[stat] = rules::buy(stat, alloc[stat]).spent;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weapon_slots_by_level() {
        assert_eq!(weapon_slots(1), 2);
        assert_eq!(weapon_slots(99), 2);
        assert_eq!(weapon_slots(100), 3);
        assert_eq!(weapon_slots(199), 3);
        assert_eq!(weapon_slots(200), 4);
        assert_eq!(weapon_slots(301), 4);
    }

    #[test]
    fn purchases_and_rounding() {
        assert_eq!(next_purchase(Stat::Tp, 0), (30, 1));
        assert_eq!(next_purchase(Stat::Tp, 30), (35, 1));
        assert_eq!(next_purchase(Stat::Strength, 100), (1, 1));
        assert_eq!(capital_for_at_most(Stat::Life, 5), (1, 4));
        assert_eq!(capital_for_at_most(Stat::Strength, 600), (700, 600));
        assert_eq!(capital_for_at_most(Stat::Tp, 2), (65, 2));
        assert_eq!(capital_for_at_most(Stat::Mp, -3), (0, 0));
        assert_eq!(wasted(Stat::Tp, 50), 20);
        let mut a = Allocation::default();
        a[Stat::Mp] = 70;
        assert_eq!(normalised(&a)[Stat::Mp], 60);
    }
}
