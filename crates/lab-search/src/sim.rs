//! What every native AI shares: seeds, state signatures, walks, the cheap scripted policy
//! ([`Rush`]) and plan execution.

use leekwars_controller::search::{geometry_of, possible_cast_cells};
use leekwars_engine::catalog::Attack;
use leekwars_engine::fight::Fight;
use leekwars_engine::geometry;
use leekwars_engine::grid::{CELL_COUNT, CellId};
use leekwars_engine::map::EntityId;
use leekwars_engine::rng::FightRng;
use leekwars_engine::step::{Action, Path};
use leekwars_engine::turn::Controller;

use crate::eval::{item_damage, item_heal};

/// SplitMix64: mixes seeds and counters into well-spread values.
pub fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A seed from parts.
pub fn seed_of(parts: &[u64]) -> u64 {
    parts.iter().fold(0x5EED, |h, &p| mix(h ^ p))
}

/// Gives a simulated fight its own random draws: a search must not read the real fight's
/// generator (it would know the coming critical hits and damage rolls).
pub fn reseed(sim: &mut Fight<'_>, seed: u64) {
    sim.rng = FightRng::new(seed as i32);
}

/// A hash of what a search distinguishes in a state: positions, life, TP and MP left, held
/// weapons, effects, cooldowns, the play-order cursor.
pub fn signature(fight: &Fight<'_>) -> u64 {
    let mut h = mix(fight.order.turn() as u64);
    for e in &fight.entities {
        let cell = e.cell.map_or(u64::MAX, |c| u64::from(c.0));
        h = mix(h ^ cell ^ ((e.life as u64) << 16));
        h = mix(h ^ (e.used_tp as u64) ^ ((e.used_mp as u64) << 8) ^ ((e.max_life as u64) << 24));
        h = mix(h ^ e.weapon.map_or(0, |w| w as u64) ^ ((e.effects.len() as u64) << 32));
        for &(c, n) in &e.cooldowns {
            h = mix(h ^ c as u64 ^ ((n as u64) << 20));
        }
        h = mix(h ^ e
            .buff
            .0
            .iter()
            .fold(0u64, |a, &s| a.wrapping_mul(31) ^ s as u64));
    }
    h
}

/// The nearest living enemy (grid distance, then fid).
pub fn nearest_enemy(fight: &Fight<'_>, me: EntityId) -> Option<EntityId> {
    let me = fight.entity(me);
    let from = me.cell?;
    let grid = fight.map.grid();
    fight
        .entities
        .iter()
        .filter(|e| e.team != me.team && e.is_alive())
        .filter_map(|e| Some((grid.distance(from, e.cell?), e.id)))
        .min()
        .map(|(_, id)| id)
}

/// Shortest walks (at most `mp` steps) from `from` through free cells: the parent of each
/// reached cell (`u16::MAX` when not reached; `from` is its own parent).
pub fn walks(fight: &Fight<'_>, from: CellId, mp: i32) -> Box<[u16; CELL_COUNT]> {
    let grid = fight.map.grid();
    let mut parent = Box::new([u16::MAX; CELL_COUNT]);
    parent[from.index()] = from.0;
    let mut frontier = vec![from];
    let mut next = Vec::new();
    for _ in 0..mp.max(0) {
        for &u in &frontier {
            for c in grid.search_neighbours(u).iter().flatten().copied() {
                if parent[c.index()] == u16::MAX
                    && fight.map.is_walkable(c)
                    && fight.map.occupant(c).is_none()
                {
                    parent[c.index()] = u.0;
                    next.push(c);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        std::mem::swap(&mut frontier, &mut next);
        next.clear();
    }
    parent
}

/// The walk to `to` from a [`walks`] table.
pub fn walk_to(parent: &[u16; CELL_COUNT], from: CellId, to: CellId) -> Option<Path> {
    if parent[to.index()] == u16::MAX || to == from {
        return None;
    }
    let mut path = Path::new();
    let mut c = to;
    while c != from {
        path.push(c);
        c = CellId(parent[c.index()]);
    }
    path.reverse();
    Some(path)
}

/// An item an entity can attack with.
#[derive(Clone, Copy, Debug)]
pub struct Weapon<'c> {
    /// The item.
    pub attack: &'c Attack,
    /// A weapon (must be held) or a chip.
    pub is_weapon: bool,
    /// Mean damage of one use.
    pub damage: f64,
}

/// An entity's damaging items, best damage per use first.
pub fn damaging_items<'c>(fight: &Fight<'c>, me: EntityId) -> Vec<Weapon<'c>> {
    let e = fight.entity(me);
    let catalog = fight.catalog;
    let mut out: Vec<Weapon<'c>> = Vec::new();
    for &w in &e.weapons {
        if let Some(attack) = catalog.weapon(w) {
            out.push(Weapon {
                attack,
                is_weapon: true,
                damage: item_damage(e, attack),
            });
        }
    }
    for &c in &e.chips {
        if let Some(attack) = catalog.chip(c) {
            out.push(Weapon {
                attack,
                is_weapon: false,
                damage: item_damage(e, attack),
            });
        }
    }
    out.retain(|w| w.damage > 0.0);
    out.sort_by(|a, b| {
        b.damage
            .total_cmp(&a.damage)
            .then(a.attack.item.cmp(&b.attack.item))
    });
    out
}

/// Uses an item on a cell (equipping a weapon first): whether it was used.
pub fn use_item(
    fight: &mut Fight<'_>,
    me: EntityId,
    w: &Weapon<'_>,
    cell: CellId,
    ctl: &mut dyn Controller,
) -> bool {
    if w.is_weapon {
        let e = fight.entity(me);
        let held = e.weapon == Some(w.attack.item);
        let Some(from) = e.cell else { return false };
        if from == cell
            || e.tp() < w.attack.cost + i32::from(!held)
            || !geometry::can_target(&fight.map, &geometry_of(w.attack), from, cell)
        {
            return false;
        }
        if !held
            && !fight
                .apply(
                    me,
                    &Action::SetWeapon {
                        weapon: w.attack.item,
                    },
                    ctl,
                )
                .is_done()
        {
            return false;
        }
        fight.apply(me, &Action::UseWeapon { cell }, ctl).is_done()
    } else {
        fight
            .apply(
                me,
                &Action::UseChip {
                    chip: w.attack.item,
                    cell,
                },
                ctl,
            )
            .is_done()
    }
}

/// Whether an item could be used now as far as TP and cooldowns go.
fn affordable(fight: &Fight<'_>, me: EntityId, w: &Weapon<'_>) -> bool {
    let e = fight.entity(me);
    let switch = i32::from(w.is_weapon && e.weapon != Some(w.attack.item));
    if e.tp() < w.attack.cost + switch {
        return false;
    }
    if w.is_weapon {
        return true;
    }
    let left = if w.attack.team_cooldown {
        fight.teams[e.team]
            .cooldowns
            .iter()
            .any(|&(c, _)| c == w.attack.item)
    } else {
        e.cooldown(w.attack.item).is_some()
    };
    !left
}

/// Walks toward a cell from which the best affordable item reaches `target` (the nearest such
/// cell); else along the shortest path toward it. Whether it moved.
pub fn approach(
    fight: &mut Fight<'_>,
    me: EntityId,
    target: EntityId,
    items: &[Weapon<'_>],
    ctl: &mut dyn Controller,
) -> bool {
    let e = fight.entity(me);
    let (Some(from), Some(goal)) = (e.cell, fight.entity(target).cell) else {
        return false;
    };
    let mp = e.mp();
    if mp <= 0 {
        return false;
    }
    let parent = walks(fight, from, mp);
    let grid = fight.map.grid();
    if let Some(w) = items.iter().find(|w| affordable(fight, me, w)) {
        let cells = possible_cast_cells(&fight.map, &geometry_of(w.attack), goal, &[from]);
        if cells.contains(&from) {
            return false;
        }
        let best = cells
            .iter()
            .copied()
            .filter(|c| parent[c.index()] != u16::MAX)
            .min_by_key(|&c| (grid.distance(from, c), c));
        if let Some(path) = best.and_then(|c| walk_to(&parent, from, c)) {
            return fight.apply(me, &Action::Move { path }, ctl).is_done();
        }
    }
    let Some(path) = geometry::astar_path(&fight.map, from, &[goal], &[]) else {
        return false;
    };
    let n = path.len().min(mp as usize);
    if n == 0 {
        return false;
    }
    let path: Path = path[..n].iter().copied().collect();
    fight.apply(me, &Action::Move { path }, ctl).is_done()
}

/// The cheap scripted policy: heal below 40 % life, attack the nearest enemy with the best
/// item that reaches it, walk once toward a cell from which the best item reaches it. No
/// simulation: the opponent model of the searches and their rollout policy.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rush;

impl Rush {
    /// Plays a turn of `me` on `fight`.
    pub fn turn(fight: &mut Fight<'_>, me: EntityId, ctl: &mut dyn Controller) {
        let items = damaging_items(fight, me);
        let mut moved = false;
        for _ in 0..24 {
            if !fight.entity(me).is_alive() {
                return;
            }
            heal(fight, me, ctl);
            let Some(target) = nearest_enemy(fight, me) else {
                return;
            };
            let Some(cell) = fight.entity(target).cell else {
                return;
            };
            if items.iter().any(|w| use_item(fight, me, w, cell, ctl)) {
                continue;
            }
            if !moved && approach(fight, me, target, &items, ctl) {
                moved = true;
                continue;
            }
            return;
        }
    }
}

/// Heals oneself with the best heal chip below 40 % life.
fn heal(fight: &mut Fight<'_>, me: EntityId, ctl: &mut dyn Controller) {
    let e = fight.entity(me);
    if e.life * 5 >= e.max_life * 2 {
        return;
    }
    let Some(cell) = e.cell else { return };
    let catalog = fight.catalog;
    let mut heals: Vec<(f64, i32)> = e
        .chips
        .iter()
        .filter_map(|&c| catalog.chip(c))
        .map(|a| (item_heal(e, a), a.item))
        .filter(|&(h, _)| h > 0.0)
        .collect();
    heals.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    for (_, chip) in heals {
        if fight
            .apply(me, &Action::UseChip { chip, cell }, ctl)
            .is_done()
        {
            return;
        }
    }
}

impl Controller for Rush {
    fn play_turn(&mut self, fight: &mut Fight<'_>, entity: EntityId) {
        Rush::turn(fight, entity, self);
    }

    fn awaken(&mut self, fight: &mut Fight<'_>, plant: EntityId, _trigger: EntityId) {
        Rush::turn(fight, plant, self);
    }
}

/// How executing a plan on the real fight went.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Executed {
    /// Every action was played.
    Done,
    /// An action was refused, or someone died: the rest of the plan may not fit any more.
    Deviated,
    /// We died.
    Dead,
}

/// Plays a plan on the real fight, stopping where reality leaves it (a refusal, a death).
pub fn execute(
    fight: &mut Fight<'_>,
    me: EntityId,
    plan: &[Action],
    ctl: &mut dyn Controller,
) -> Executed {
    for action in plan {
        if *action == Action::EndTurn {
            break;
        }
        let alive = living(fight);
        if !fight.apply(me, action, ctl).is_done() {
            return Executed::Deviated;
        }
        if !fight.entity(me).is_alive() {
            return Executed::Dead;
        }
        if living(fight) != alive {
            return Executed::Deviated;
        }
    }
    Executed::Done
}

/// Which entities are alive (bit per fid, the first 128).
fn living(fight: &Fight<'_>) -> u128 {
    fight
        .entities
        .iter()
        .take(128)
        .enumerate()
        .filter(|(_, e)| e.is_alive())
        .fold(0, |m, (i, _)| m | 1 << i)
}
