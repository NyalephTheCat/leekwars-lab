//! Planning a leek's changes under its account's means (`docs/plan.md`).
//!
//! - [`pool_test`]: is a candidate loadout better than the one worn now **against a pool**?
//!   Each pair draws an opponent and a seed; the candidate and the base each play that
//!   opponent on that seed, on both sides. Per side, the candidate's points minus the base's,
//!   plus one, is a pentanomial outcome (0, ½, 1, 1½, 2), fed to the lab's sequential test.
//!   The reported **pool Elo gain** is the Elo of a score of ½ + (p_c − p_b), p the mean score
//!   against the pool: what the change is worth against the pool, near an even score.
//! - [`improve`]: a constrained local search from the current loadout: spend unspent capital,
//!   swap weapons, chips and components for items the account has or can get
//!   ([`avail::available`]), and, when a restat is allowed, move capital between
//!   characteristics. Every round, a batch of neighbours and the incumbent play the same
//!   opponents on the same seeds (common random numbers); the best neighbour replaces the
//!   incumbent only if it also wins a fresh re-match. The result is a candidate for
//!   [`pool_test`], never a verdict by itself (its scores are biased upward).

use lab_arena::stats::{
    Estimate, Pentanomial, SequentialTest, TestParams, Verdict, Z95, elo_from_score, score_from_elo,
};
use lab_arena::suite::{Build, FightKind};
use leekwars_data::Stat;
use leekwars_data::rules as data_rules;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::avail::{self, Inventory, Prices};
use crate::eval::{Evaluator, Score, SidePair};
use crate::generate::{ItemPolicy, Rng, repair};
use crate::items::{Items, Kind};
use crate::loadout::{ComponentSlot, Loadout};
use crate::rules::{COMPONENT_SLOTS, MAX_LEVEL, next_purchase, weapon_slots};
use crate::validate::{Policy, validate};

/// Parameters of a pool test.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoolTestParams {
    /// The sequential test, in pool Elo (default: two-sided, 0 against +20, 5 % errors).
    pub test: TestParams,
    /// At most this many pairs.
    pub max_pairs: u32,
    /// Pairs between two looks at the test.
    pub round: u32,
    /// Seed of the draws.
    pub seed: u64,
}

impl Default for PoolTestParams {
    fn default() -> Self {
        PoolTestParams {
            test: TestParams::default(),
            max_pairs: 2000,
            round: 32,
            seed: 11,
        }
    }
}

/// The Elo of the paired-difference outcome that corresponds to a pool Elo gain `elo`.
pub fn difference_elo(elo: f64) -> f64 {
    elo_from_score(0.5 + (score_from_elo(elo) - 0.5) / 2.0)
}

/// The pool Elo gain a mean paired-difference score `m` (0 to 1) corresponds to.
pub fn pool_elo(m: f64) -> f64 {
    elo_from_score(0.5 + 2.0 * (m - 0.5))
}

/// What a pool test found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PoolTest {
    /// Verdict (A = candidate, B = base); `None` if undecided at `max_pairs`.
    pub verdict: Option<Verdict>,
    /// Paired outcomes (candidate − base + 1 per side).
    pub difference: Pentanomial,
    /// The candidate against the pool.
    pub candidate: Score,
    /// The base against the pool, same opponents and seeds.
    pub base: Score,
    /// Pool Elo gain and its 95 % interval.
    pub gain: Estimate,
}

impl PoolTest {
    fn new(
        difference: Pentanomial,
        candidate: Score,
        base: Score,
        verdict: Option<Verdict>,
    ) -> Self {
        let n = difference.pairs();
        let gain = if n == 0 {
            Estimate::default()
        } else {
            let (m, var) = difference.mean_var();
            let se = (var / n as f64).sqrt();
            Estimate {
                pairs: n,
                score: 0.5 + (candidate.fitness() - base.fitness()),
                elo: pool_elo(m),
                elo_low: pool_elo(m - Z95 * se),
                elo_high: pool_elo(m + Z95 * se),
            }
        };
        PoolTest {
            verdict,
            difference,
            candidate,
            base,
            gain,
        }
    }
}

/// Plays the candidate and the base against opponents drawn from `pool` until the sequential
/// test decides or `max_pairs` (counted in observations: two per drawn opponent, one per
/// side). `None` when cancelled.
pub fn pool_test(
    eval: &mut Evaluator<'_>,
    items: &Items,
    candidate: &Loadout,
    base: &Loadout,
    pool: &[Build],
    params: &PoolTestParams,
) -> Result<Option<PoolTest>, Error> {
    let opponents: Vec<Vec<Build>> = pool.iter().map(|b| vec![b.clone()]).collect();
    side_test(
        eval,
        FightKind::Solo,
        &[candidate.to_build(items)],
        &[base.to_build(items)],
        &opponents,
        params,
    )
}

/// [`pool_test`] for farmer and team fights: our side with the candidate (`candidate`: every
/// leek of our side, the candidate's build in its slot) and with the base (`base`: the same
/// side, the base build in that slot) each play the same opponent side, drawn from
/// `opponents` (real compositions), on the same seed, on both sides of the map. The gain is
/// what the change is worth to **the side** in fights of `kind`. `None` when cancelled.
pub fn side_test(
    eval: &mut Evaluator<'_>,
    kind: FightKind,
    candidate: &[Build],
    base: &[Build],
    opponents: &[Vec<Build>],
    params: &PoolTestParams,
) -> Result<Option<PoolTest>, Error> {
    if opponents.is_empty() || opponents.iter().any(Vec::is_empty) {
        return Err(Error::Search("empty opponent pool".into()));
    }
    if candidate.is_empty() || candidate.len() != base.len() {
        return Err(Error::Search(
            "the candidate's and the base's sides differ in size".into(),
        ));
    }
    let mut test_params = params.test;
    test_params.sprt.elo0 = difference_elo(params.test.sprt.elo0);
    test_params.sprt.elo1 = difference_elo(params.test.sprt.elo1);
    let mut test = SequentialTest::new(test_params);
    let mut builds: Vec<Build> = candidate.to_vec();
    builds.extend(base.iter().cloned());
    let cand_side: Vec<usize> = (0..candidate.len()).collect();
    let base_side: Vec<usize> = (candidate.len()..2 * candidate.len()).collect();
    let mut opp_sides = Vec::with_capacity(opponents.len());
    for o in opponents {
        opp_sides.push((builds.len()..builds.len() + o.len()).collect::<Vec<usize>>());
        builds.extend(o.iter().cloned());
    }
    let (mut cand, mut basis) = (Score::default(), Score::default());
    let mut k = 0u32;
    let mut verdict = None;
    while k < params.max_pairs && verdict.is_none() {
        let count = params.round.max(1).min((params.max_pairs - k).div_ceil(2));
        let mut pairs = Vec::new();
        for j in k / 2..k / 2 + count {
            let mut rng = Rng::derive(params.seed, &[9, u64::from(j)]);
            let o = &opp_sides[rng.below(opponents.len())];
            let seed = rng.fight_seed();
            pairs.push(SidePair {
                a: cand_side.clone(),
                b: o.clone(),
                seed,
            });
            pairs.push(SidePair {
                a: base_side.clone(),
                b: o.clone(),
                seed,
            });
        }
        let results = eval.play_sides(kind, &builds, &pairs)?;
        for r in results.chunks(2) {
            let (Some(c), Some(b)) = (r[0], r.get(1).copied().flatten()) else {
                return Ok(None);
            };
            cand.add(c);
            basis.add(b);
            for side in 0..2 {
                k += 1;
                if verdict.is_none() {
                    verdict = test.push(1.0 + c[side] - b[side]);
                }
            }
            if verdict.is_some() {
                break;
            }
        }
    }
    Ok(Some(PoolTest::new(test.counts, cand, basis, verdict)))
}

/// Opponent sides for a [`side_test`] of a side whose leeks have `levels`: the suite's real
/// compositions whose mean level is within `gap` of the side's (the nearest ones when none
/// is); without compositions, `synthetic` sides of one build per leek, each within `gap`
/// levels of that leek ([`crate::search::near_level`]), drawn from `seed`.
pub fn opponent_sides(
    suite: &lab_arena::Suite,
    levels: &[u16],
    gap: i32,
    synthetic: usize,
    seed: u64,
) -> Vec<Vec<Build>> {
    if levels.is_empty() || suite.builds.is_empty() {
        return Vec::new();
    }
    let mean = levels.iter().map(|&l| f64::from(l)).sum::<f64>() / levels.len() as f64;
    if !suite.compositions.is_empty() {
        let dist = |c: &Vec<usize>| (suite.mean_level(c) - mean).abs();
        let mut near: Vec<&Vec<usize>> = suite
            .compositions
            .iter()
            .filter(|c| dist(c) <= f64::from(gap))
            .collect();
        if near.is_empty() {
            let best = suite
                .compositions
                .iter()
                .map(dist)
                .fold(f64::INFINITY, f64::min);
            near = suite
                .compositions
                .iter()
                .filter(|c| dist(c) <= best + 1e-9)
                .collect();
        }
        return near
            .into_iter()
            .map(|c| c.iter().map(|&i| suite.builds[i].clone()).collect())
            .collect();
    }
    let per_leek: Vec<Vec<Build>> = levels
        .iter()
        .map(|&l| crate::search::near_level(&suite.builds, l, gap))
        .collect();
    (0..synthetic)
        .map(|k| {
            let mut rng = Rng::derive(seed, &[17, k as u64]);
            per_leek
                .iter()
                .map(|p| p[rng.below(p.len())].clone())
                .collect()
        })
        .collect()
}

/// What the local search may change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Freedom {
    /// Capital may be taken back (a restat potion).
    pub restat: bool,
    /// Items may change.
    pub items: bool,
    /// Weapons the leek may wear (besides its own).
    pub weapons: Vec<i32>,
    /// Chips the leek may wear (besides its own).
    pub chips: Vec<i32>,
    /// Components the leek may wear (besides its own).
    pub components: Vec<i32>,
}

impl Freedom {
    /// What the account can give a leek: items of its level it has free or can get alone.
    pub fn of_account(
        items: &Items,
        inventory: &Inventory,
        current: &Loadout,
        others: &[&Loadout],
        prices: &Prices,
        restat: bool,
    ) -> Self {
        let get = |kind| {
            avail::available(
                items,
                inventory,
                current,
                others,
                kind,
                current.level,
                prices,
            )
        };
        Freedom {
            restat,
            items: true,
            weapons: get(Kind::Weapon),
            chips: get(Kind::Chip),
            components: get(Kind::Component),
        }
    }
}

/// Characteristics worth buying in a search (all but frequency, cores and RAM are common;
/// all are allowed).
const STATS: [Stat; 12] = Stat::ALL;

/// Spends up to `budget` capital on `stat`, purchase by purchase; returns what was spent.
fn spend(alloc: &mut data_rules::Allocation, stat: Stat, budget: u32) -> u32 {
    let mut spent = 0;
    loop {
        let (price, _) = next_purchase(stat, alloc[stat]);
        if price == 0 || spent + price > budget {
            return spent;
        }
        alloc[stat] += price;
        spent += price;
    }
}

/// Unspent capital of a loadout.
pub fn unspent(l: &Loadout) -> u32 {
    data_rules::total_capital(l.level.clamp(1, MAX_LEVEL))
        .unwrap_or(0)
        .saturating_sub(l.capital_assigned())
}

/// A neighbour of `l`: one change drawn among those `freedom` allows. `None` when the draw
/// gave nothing new.
pub fn neighbour(l: &Loadout, items: &Items, freedom: &Freedom, rng: &mut Rng) -> Option<Loadout> {
    let mut out = l.clone();
    let left = unspent(l);
    let mut kinds: Vec<(u8, f64)> = Vec::new();
    if left > 0 {
        kinds.push((0, 3.0));
    }
    if freedom.restat {
        kinds.push((1, 2.0));
    }
    if freedom.items {
        kinds.extend([(2, 1.0), (3, 1.5), (4, 1.0)]);
    }
    let weights: Vec<f64> = kinds.iter().map(|k| k.1).collect();
    let pick = kinds[rng.weighted(&weights)?].0;
    match pick {
        0 => {
            // Spend a share (all, half, a quarter) of the unspent capital on one stat.
            let share = [1.0, 0.5, 0.25][rng.below(3)];
            let budget = ((f64::from(left) * share).round() as u32).max(1);
            let stat = STATS[rng.below(STATS.len())];
            let mut alloc = out.allocation();
            if spend(&mut alloc, stat, budget) == 0 {
                return None;
            }
            out.set_allocation(&alloc);
        }
        1 => {
            // Move 3–12 % of the capital from one characteristic to another.
            let total = out.capital_assigned().max(1);
            let amount = ((f64::from(total) * (0.03 + 0.09 * rng.unit())).round() as u32).max(1);
            let from: Vec<Stat> = STATS
                .into_iter()
                .filter(|&s| out.allocation()[s] > 0)
                .collect();
            if from.is_empty() {
                return None;
            }
            let src = from[rng.below(from.len())];
            let dst = STATS[rng.below(STATS.len())];
            if src == dst {
                return None;
            }
            let mut alloc = out.allocation();
            let take = amount.min(alloc[src]);
            let points = data_rules::buy(src, alloc[src] - take).points;
            let (kept, _) = crate::rules::capital_for_at_most(src, i64::from(points));
            let freed = alloc[src] - kept;
            alloc[src] = kept;
            spend(&mut alloc, dst, freed + unspent(l));
            out.set_allocation(&alloc);
        }
        2 => {
            let pool = &freedom.weapons;
            if pool.is_empty() {
                return None;
            }
            let w = pool[rng.below(pool.len())];
            if out.weapons.contains(&w) {
                return None;
            }
            if out.weapons.len() < weapon_slots(out.level) && rng.chance(0.5) {
                out.weapons.push(w);
            } else if !out.weapons.is_empty() {
                let i = rng.below(out.weapons.len());
                out.weapons[i] = w;
            } else {
                out.weapons.push(w);
            }
        }
        3 => {
            let pool = &freedom.chips;
            if pool.is_empty() {
                return None;
            }
            let c = pool[rng.below(pool.len())];
            if out.chips.contains(&c) {
                return None;
            }
            let ram = usize::try_from(out.stats(items)[Stat::Ram].max(0)).unwrap_or(0);
            if out.chips.len() < ram {
                out.chips.push(c);
            } else if !out.chips.is_empty() {
                let i = rng.below(out.chips.len());
                out.chips[i] = c;
            } else {
                return None;
            }
        }
        _ => {
            let pool = &freedom.components;
            if pool.is_empty() {
                return None;
            }
            let c = pool[rng.below(pool.len())];
            if out.components.iter().any(|x| x.item == c) {
                return None;
            }
            let used: u32 = out
                .components
                .iter()
                .map(|x| items.component_slots(x.item))
                .sum();
            let slot = ComponentSlot {
                item: c,
                delta: Default::default(),
            };
            if used + items.component_slots(c) <= COMPONENT_SLOTS && rng.chance(0.5) {
                out.components.push(slot);
            } else if !out.components.is_empty() {
                let i = rng.below(out.components.len());
                out.components[i] = slot;
            } else {
                out.components.push(slot);
            }
        }
    }
    repair(&mut out, items, &ItemPolicy::default());
    if !freedom.restat
        && out
            .capital
            .iter()
            .any(|(s, &c)| c < l.capital.get(s).copied().unwrap_or(0))
    {
        return None;
    }
    let v = validate(
        &out,
        items,
        &Policy {
            obtainable_only: true,
        },
    );
    (v.is_valid() && out != *l).then_some(out)
}

/// Parameters of [`improve`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ImproveParams {
    /// Rounds.
    pub rounds: u32,
    /// Neighbours per round.
    pub neighbours: usize,
    /// Opponents drawn per round.
    pub opponents: usize,
    /// Seeds per opponent per round.
    pub seeds: usize,
    /// Stop after this many fights (0: no limit).
    pub budget: u64,
    /// Run seed.
    pub seed: u64,
}

impl Default for ImproveParams {
    fn default() -> Self {
        ImproveParams {
            rounds: 12,
            neighbours: 10,
            opponents: 12,
            seeds: 1,
            budget: 0,
            seed: 1,
        }
    }
}

/// A round of [`improve`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Round {
    /// Round number.
    pub round: u32,
    /// The incumbent's screening score.
    pub incumbent: f64,
    /// The best neighbour's screening score.
    pub best: f64,
    /// Re-match: (neighbour, incumbent) scores on fresh seeds, when played.
    pub rematch: Option<(f64, f64)>,
    /// Whether the neighbour replaced the incumbent.
    pub accepted: bool,
}

/// The local search's outcome.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Improvement {
    /// The best loadout found (the start when nothing was accepted).
    pub best: Loadout,
    /// Rounds.
    pub rounds: Vec<Round>,
    /// Fights played.
    pub fights: u64,
}

fn draw(pool: &[Build], n: usize, rng: &mut Rng) -> Vec<Build> {
    let mut idx: Vec<usize> = (0..pool.len()).collect();
    rng.shuffle(&mut idx);
    idx.into_iter()
        .take(n.max(1))
        .map(|i| pool[i].clone())
        .collect()
}

/// Local search from `start` within `freedom` (module docs). `on_round` sees each round.
/// `None` when cancelled.
pub fn improve(
    eval: &mut Evaluator<'_>,
    items: &Items,
    start: &Loadout,
    pool: &[Build],
    freedom: &Freedom,
    params: &ImproveParams,
    mut on_round: impl FnMut(&Round, &Loadout),
) -> Result<Option<Improvement>, Error> {
    if pool.is_empty() {
        return Err(Error::Search("empty opponent pool".into()));
    }
    let mut best = start.clone();
    let mut rounds = Vec::new();
    let first = eval.fights();
    for round in 0..params.rounds {
        if params.budget > 0 && eval.fights() - first >= params.budget {
            break;
        }
        let mut rng = Rng::derive(params.seed, &[1, u64::from(round)]);
        let mut cands: Vec<Loadout> = Vec::new();
        let mut tries = 0;
        while cands.len() < params.neighbours && tries < params.neighbours * 20 {
            tries += 1;
            if let Some(n) = neighbour(&best, items, freedom, &mut rng)
                && !cands.contains(&n)
            {
                cands.push(n);
            }
        }
        if cands.is_empty() {
            break;
        }
        let opponents = draw(pool, params.opponents, &mut rng);
        let seeds: Vec<i32> = (0..params.seeds.max(1)).map(|_| rng.fight_seed()).collect();
        let mut all: Vec<Build> = vec![best.to_build(items)];
        all.extend(cands.iter().map(|c| c.to_build(items)));
        let Some(scores) = eval.score(&all, &opponents, &seeds)? else {
            return Ok(None);
        };
        let (i, top) = scores
            .iter()
            .enumerate()
            .skip(1)
            .map(|(i, s)| (i, s.fitness()))
            .fold((0, f64::MIN), |a, b| if b.1 > a.1 { b } else { a });
        let incumbent = scores[0].fitness();
        let mut r = Round {
            round,
            incumbent,
            best: top,
            rematch: None,
            accepted: false,
        };
        if top > incumbent {
            let chosen = &cands[i - 1];
            let opponents = draw(pool, params.opponents * 2, &mut rng);
            let seeds: Vec<i32> = (0..params.seeds.max(1)).map(|_| rng.fight_seed()).collect();
            let pair = [chosen.to_build(items), best.to_build(items)];
            let Some(re) = eval.score(&pair, &opponents, &seeds)? else {
                return Ok(None);
            };
            r.rematch = Some((re[0].fitness(), re[1].fitness()));
            if re[0].fitness() > re[1].fitness() {
                best = chosen.clone();
                r.accepted = true;
            }
        }
        on_round(&r, &best);
        rounds.push(r);
    }
    Ok(Some(Improvement {
        best,
        rounds,
        fights: eval.fights() - first,
    }))
}

/// A damage profile: which characteristic the leek's damage scales with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Profile {
    /// Direct damage (`EFFECT_DAMAGE`).
    Strength,
    /// Poison (`EFFECT_POISON`).
    Magic,
    /// Nova damage (`EFFECT_NOVA_DAMAGE`).
    Science,
    /// Strength and magic, the damage capital split evenly.
    Hybrid,
}

impl Profile {
    /// Every profile.
    pub const ALL: [Profile; 4] = [
        Profile::Strength,
        Profile::Magic,
        Profile::Science,
        Profile::Hybrid,
    ];

    /// The characteristics its damage capital goes to.
    pub fn stats(self) -> &'static [Stat] {
        match self {
            Profile::Strength => &[Stat::Strength],
            Profile::Magic => &[Stat::Magic],
            Profile::Science => &[Stat::Science],
            Profile::Hybrid => &[Stat::Strength, Stat::Magic],
        }
    }

    /// The profile of a loadout's final characteristics: the largest of strength, magic and
    /// science.
    pub fn of(l: &Loadout, items: &Items) -> Profile {
        let s = l.stats(items);
        let (st, ma, sc) = (s[Stat::Strength], s[Stat::Magic], s[Stat::Science]);
        if ma > st && ma >= sc {
            Profile::Magic
        } else if sc > st && sc > ma {
            Profile::Science
        } else {
            Profile::Strength
        }
    }
}

impl std::str::FromStr for Profile {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "strength" => Ok(Profile::Strength),
            "magic" => Ok(Profile::Magic),
            "science" => Ok(Profile::Science),
            "hybrid" => Ok(Profile::Hybrid),
            _ => Err(format!(
                "unknown profile `{s}` (strength, magic, science, hybrid)"
            )),
        }
    }
}

/// The damage characteristics an item's effects scale with (`EFFECT_DAMAGE` → strength,
/// poison → magic, nova damage → science).
pub fn damage_stats(items: &Items, kind: Kind, id: i32) -> Vec<Stat> {
    use leekwars_data::EffectType;
    let effects = match kind {
        Kind::Weapon => items.weapon(id).map(|w| w.effects.as_slice()),
        Kind::Chip => items.chip(id).map(|c| c.effects.as_slice()),
        Kind::Component => None,
    };
    let mut out = Vec::new();
    for e in effects.into_iter().flatten() {
        let s = match e.kind {
            EffectType::Damage => Stat::Strength,
            EffectType::Poison => Stat::Magic,
            EffectType::NovaDamage => Stat::Science,
            _ => continue,
        };
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// What [`profile_build`] changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileOptions {
    /// Move the capital of the other damage characteristics to the profile's (a restat);
    /// otherwise only the unspent capital goes to it.
    pub restat: bool,
    /// Re-pick damage weapons and chips for the profile (otherwise items are kept).
    pub items: bool,
    /// Spend the unspent capital on this characteristic first (as far as it buys).
    pub unspent_to: Option<Stat>,
}

/// A build of `profile` from `current`: the damage capital (strength, magic and science, plus
/// the unspent capital; only the unspent one without a restat) goes to the profile's
/// characteristic(s), the rest of the capital is kept; damage weapons and chips are re-picked
/// among the leek's own and `freedom`'s items, newest first, preferring those scaling with the
/// profile (at most one forgotten weapon); other chips and the components are kept, less those
/// past the slots (they give nothing).
pub fn profile_build(
    current: &Loadout,
    items: &Items,
    freedom: &Freedom,
    profile: Profile,
    options: ProfileOptions,
) -> Loadout {
    let mut out = current.without_dead_components(items);
    let mut alloc = out.allocation();
    let mut damage = unspent(current);
    if let Some(stat) = options.unspent_to {
        damage -= spend(&mut alloc, stat, damage);
    }
    if options.restat {
        for s in [Stat::Strength, Stat::Magic, Stat::Science] {
            damage += alloc[s];
            alloc[s] = 0;
        }
    }
    let targets = profile.stats();
    let share = damage / targets.len() as u32;
    let mut left = damage;
    for (i, &s) in targets.iter().enumerate() {
        let budget = if i + 1 == targets.len() { left } else { share };
        left -= spend(&mut alloc, s, budget);
    }
    spend(&mut alloc, Stat::Life, left);
    out.set_allocation(&alloc);
    if options.items {
        let wanted = |kind: Kind, id: i32| {
            let d = damage_stats(items, kind, id);
            d.iter().any(|s| targets.contains(s))
        };
        let other_damage = |kind: Kind, id: i32| {
            let d = damage_stats(items, kind, id);
            !d.is_empty() && !d.iter().any(|s| targets.contains(s))
        };
        let level = |kind: Kind, id: i32| items.level(kind, id).unwrap_or(0);
        // Weapons: profile weapons newest first, then the current ones not of another
        // damage, then the rest of the current ones.
        let mut pool: Vec<i32> = current.weapons.clone();
        for &w in &freedom.weapons {
            if !pool.contains(&w) {
                pool.push(w);
            }
        }
        let mut mine: Vec<i32> = pool
            .iter()
            .copied()
            .filter(|&w| wanted(Kind::Weapon, w))
            .collect();
        mine.sort_by_key(|&w| std::cmp::Reverse(level(Kind::Weapon, w)));
        let mut weapons: Vec<i32> = Vec::new();
        let slots = weapon_slots(current.level);
        let mut forgotten = 0;
        let push = |w: i32, weapons: &mut Vec<i32>, forgotten: &mut usize| {
            if weapons.len() < slots
                && !weapons.contains(&w)
                && (!items.forgotten(w) || *forgotten == 0)
            {
                if items.forgotten(w) {
                    *forgotten += 1;
                }
                weapons.push(w);
            }
        };
        for &w in &mine {
            push(w, &mut weapons, &mut forgotten);
        }
        for &w in current
            .weapons
            .iter()
            .filter(|&&w| !other_damage(Kind::Weapon, w))
        {
            push(w, &mut weapons, &mut forgotten);
        }
        for &w in &current.weapons {
            push(w, &mut weapons, &mut forgotten);
        }
        out.weapons = weapons;
        // Chips: keep the non-damage ones, then profile damage chips newest first, then the
        // current damage chips.
        let mut chips: Vec<i32> = current
            .chips
            .iter()
            .copied()
            .filter(|&c| damage_stats(items, Kind::Chip, c).is_empty())
            .collect();
        let mut pool: Vec<i32> = current.chips.clone();
        for &c in &freedom.chips {
            if !pool.contains(&c) {
                pool.push(c);
            }
        }
        let mut dmg: Vec<i32> = pool
            .into_iter()
            .filter(|&c| wanted(Kind::Chip, c))
            .collect();
        dmg.sort_by_key(|&c| std::cmp::Reverse(level(Kind::Chip, c)));
        let ram = usize::try_from(out.stats(items)[Stat::Ram].max(0)).unwrap_or(0);
        // Damage chips take the slots first (at least as many as the leek had).
        let had = current.chips.len() - chips.len();
        let room = ram.saturating_sub(chips.len()).max(had.min(ram));
        let mut picked: Vec<i32> = dmg.into_iter().take(room).collect();
        for &c in &current.chips {
            if picked.len() + chips.len() >= ram {
                break;
            }
            if !picked.contains(&c) && !chips.contains(&c) {
                picked.push(c);
            }
        }
        picked.append(&mut chips);
        picked.truncate(ram);
        out.chips = picked;
    }
    repair(&mut out, items, &ItemPolicy::default());
    out
}
