//! The hand-written evaluation of a fight state for one team (`docs/search.md`).
//!
//! In life points, from the team's side:
//!
//! - **effective life** of every living entity (allies +, enemies −; summons count 40 %): its
//!   life divided by what its relative shield lets through, plus twice its absolute shield,
//!   plus 80 % of the life poisons will still take (and heals over time give), three turns
//!   at most;
//! - **deaths**: a quarter of the max life of a dead leek (+ for enemies, − for allies);
//! - **threat** (weight `threat`): for each ally, the damage it can deal next turn to its best
//!   enemy target — its TP spent on its best items off cooldown, scaled by its
//!   characteristics, reduced by the target's shields — times a reach factor (1 within MP +
//!   range, halving every two cells beyond);
//! - **danger** (weight `danger`): the same for each enemy against us, subtracted;
//! - a won fight is worth `+WIN`, a lost one `−WIN` (sooner is better).
//!
//! Line of sight, effect durations and buffs' future value are left out: they show up as the
//! searches look further.

use leekwars_data::EffectType;
use leekwars_engine::catalog::Attack;
use leekwars_engine::entity::Entity;
use leekwars_engine::fight::Fight;
use leekwars_engine::stat::FightStat;

/// Value of a won fight.
pub const WIN: f64 = 1.0e6;

/// Weights of the evaluation's terms.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weights {
    /// Our damage potential against the enemies.
    pub threat: f64,
    /// The enemies' damage potential against us.
    pub danger: f64,
}

impl Default for Weights {
    fn default() -> Self {
        Weights {
            threat: 0.3,
            danger: 0.6,
        }
    }
}

/// What an entity can do next turn: damage before the target's shields, hits, reach.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Potential {
    /// Damage of a full turn on one target, before its shields.
    pub damage: f64,
    /// Uses (hits) it takes.
    pub hits: f64,
    /// MP plus the range of the best item: the distance it reaches.
    pub reach: u32,
}

/// Mean damage of one use of an item by `caster` on an enemy, before shields (direct damage,
/// poison over up to three turns, nova damage, life damage).
pub fn item_damage(caster: &Entity, attack: &Attack) -> f64 {
    let stat = |s: FightStat| f64::from(caster.stat(s).max(0));
    let power = 1.0 + f64::from(caster.stat(FightStat::Power)) / 100.0;
    attack
        .effects
        .iter()
        .map(|e| {
            let mean = e.value1 + e.value2 / 2.0;
            match e.kind {
                EffectType::Damage => mean * (1.0 + stat(FightStat::Strength) / 100.0) * power,
                EffectType::Poison => {
                    mean * (1.0 + stat(FightStat::Magic) / 100.0)
                        * power
                        * f64::from(e.turns.clamp(1, 3))
                        * 0.8
                }
                EffectType::NovaDamage => mean * (1.0 + stat(FightStat::Science) / 100.0),
                EffectType::LifeDamage => mean / 100.0 * f64::from(caster.life),
                _ => 0.0,
            }
        })
        .sum()
}

/// Mean heal of one use of an item by `caster`.
pub fn item_heal(caster: &Entity, attack: &Attack) -> f64 {
    let wisdom = f64::from(caster.stat(FightStat::Wisdom).max(0));
    attack
        .effects
        .iter()
        .filter(|e| e.kind == EffectType::Heal)
        .map(|e| (e.value1 + e.value2 / 2.0) * (1.0 + wisdom / 100.0))
        .sum()
}

/// Whether a chip is usable next turn as far as cooldowns go (an entry of 1 expires at the
/// owner's turn start).
fn ready(fight: &Fight<'_>, e: &Entity, attack: &Attack) -> bool {
    let left = if attack.team_cooldown {
        fight.teams[e.team]
            .cooldowns
            .iter()
            .find(|&&(c, _)| c == attack.item)
            .map(|&(_, n)| n)
    } else {
        e.cooldown(attack.item)
    };
    left.is_none_or(|n| n <= 1)
}

/// An entity's damage potential next turn: full TP spent on its best items by damage per
/// TP (weapons and chips ready, each within its uses per turn; chips with a cooldown once).
pub fn potential(fight: &Fight<'_>, e: &Entity) -> Potential {
    let catalog = fight.catalog;
    let mut items: Vec<(f64, i32, i32, u8)> = Vec::new();
    for &w in &e.weapons {
        if let Some(a) = catalog.weapon(w) {
            let d = item_damage(e, a);
            if d > 0.0 && a.cost > 0 {
                items.push((d, a.cost, a.max_uses, a.max_range));
            }
        }
    }
    for &c in &e.chips {
        if let Some(a) = catalog.chip(c)
            && ready(fight, e, a)
        {
            let d = item_damage(e, a);
            if d > 0.0 && a.cost > 0 {
                let uses = if a.cooldown != 0 { 1 } else { a.max_uses };
                items.push((d, a.cost, uses, a.max_range));
            }
        }
    }
    items.sort_by(|x, y| {
        (y.0 / f64::from(y.1))
            .total_cmp(&(x.0 / f64::from(x.1)))
            .then(x.1.cmp(&y.1))
    });
    let mut tp = e.stat(FightStat::Tp);
    let mut p = Potential {
        reach: e.stat(FightStat::Mp).max(0) as u32,
        ..Potential::default()
    };
    let mut range = None;
    for (d, cost, max_uses, max_range) in items {
        let mut n = tp / cost;
        if max_uses >= 0 {
            n = n.min(max_uses);
        }
        if n <= 0 {
            continue;
        }
        range.get_or_insert(u32::from(max_range));
        p.damage += d * f64::from(n);
        p.hits += f64::from(n);
        tp -= n * cost;
    }
    p.reach += range.unwrap_or(0);
    p
}

/// Effective life: life through the relative shield, plus the absolute shield twice.
pub fn effective_life(e: &Entity) -> f64 {
    let relative = f64::from(e.stat(FightStat::RelativeShield).clamp(0, 90));
    let absolute = f64::from(e.stat(FightStat::AbsoluteShield).max(0));
    f64::from(e.life.max(0)) / (1.0 - relative / 100.0) + 2.0 * absolute
}

/// Life an entity will still lose to the poisons on it (up to three turns each) and regain
/// from the heals over time on it.
pub fn pending_life(fight: &Fight<'_>, e: &Entity) -> f64 {
    e.effects
        .iter()
        .filter_map(|&k| fight.effects.get(k))
        .map(|x| {
            let turns = if x.turns < 0 { 3 } else { x.turns.min(3) };
            let total = f64::from(x.value.max(0)) * f64::from(turns);
            match x.kind {
                EffectType::Poison => -total,
                EffectType::Heal => total,
                _ => 0.0,
            }
        })
        .sum::<f64>()
        .clamp(
            -f64::from(e.life.max(0)),
            f64::from((e.max_life - e.life).max(0)),
        )
}

/// Damage of a potential on a target after its shields.
fn landed(p: &Potential, target: &Entity) -> f64 {
    let relative = f64::from(target.stat(FightStat::RelativeShield).clamp(0, 100));
    let absolute = f64::from(target.stat(FightStat::AbsoluteShield).max(0));
    (p.damage * (1.0 - relative / 100.0) - absolute * p.hits).max(0.0)
}

/// Reach factor: 1 within reach, halving every two cells beyond.
fn reach_factor(fight: &Fight<'_>, p: &Potential, a: &Entity, b: &Entity) -> f64 {
    let (Some(x), Some(y)) = (a.cell, b.cell) else {
        return 0.0;
    };
    let d = fight.map.grid().distance(x, y);
    if d <= p.reach {
        1.0
    } else {
        0.5f64.powf(f64::from(d - p.reach) / 2.0)
    }
}

/// The evaluation of a fight for a team.
#[derive(Clone, Copy, Debug)]
pub struct Evaluator {
    /// The team.
    pub team: usize,
    /// Weights.
    pub weights: Weights,
}

impl Evaluator {
    /// The value of the fight state for [`Evaluator::team`] (higher is better).
    pub fn eval(&self, fight: &Fight<'_>) -> f64 {
        if fight.finished || fight.is_over() {
            let w = fight.compute_winner(false);
            let sooner = f64::from(fight.max_turns - fight.order.turn()).max(0.0);
            if w == self.team as i32 {
                return WIN + sooner;
            }
            if w >= 0 {
                return -WIN - sooner;
            }
        }
        let mut score = 0.0;
        let mut alive: [Vec<(&Entity, Potential)>; 2] = [Vec::new(), Vec::new()];
        for e in &fight.entities {
            let ally = e.team == self.team;
            let sign = if ally { 1.0 } else { -1.0 };
            if !e.is_alive() {
                if !e.summon {
                    score -= sign * 0.25 * f64::from(e.max_life);
                }
                continue;
            }
            if e.cell.is_none() {
                continue;
            }
            let weight = if e.summon { 0.4 } else { 1.0 };
            score += sign * weight * (effective_life(e) + 0.8 * pending_life(fight, e));
            alive[usize::from(!ally)].push((e, potential(fight, e)));
        }
        let best = |attackers: &[(&Entity, Potential)], targets: &[(&Entity, Potential)]| {
            attackers
                .iter()
                .map(|(a, p)| {
                    targets
                        .iter()
                        .map(|(t, _)| {
                            landed(p, t).min(effective_life(t)) * reach_factor(fight, p, a, t)
                        })
                        .fold(0.0, f64::max)
                })
                .sum::<f64>()
        };
        score += self.weights.threat * best(&alive[0], &alive[1]);
        score -= self.weights.danger * best(&alive[1], &alive[0]);
        score
    }
}
