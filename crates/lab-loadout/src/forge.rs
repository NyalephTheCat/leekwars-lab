//! The forge (`component/alter`): attempts on one component instance, their odds, their
//! expected value, and a sequenced plan of attempts under an account's alteration items
//! (`docs/plan.md`, "The forge").
//!
//! Rules (official client's forge for the charge and the cost; `component/alteration-preview`
//! responses for the odds — evidence in `docs/plan.md`):
//!
//! - an attempt puts 1 to `max_items` (8) alterations on **one** instance; an indivisible
//!   stat (TP, MP, cores, RAM) off its family is refused ([`Refusal`]);
//! - its **power** is Σ points × weight; the **charge after** (the instance's delta plus the
//!   gains, [`Rules::charge`]) must not exceed the component's capacity;
//! - it costs round(L² × (1 + 2 × max(0, charge after / capacity))) habs, L the component's
//!   item level, and **the items and the habs are spent whatever the outcome**;
//! - a leek may have each **exception stat** (a stat a component's template does not have,
//!   created by an alteration) on one of its components only: an attempt creating a stat
//!   another component of the leek already created is refused before anything is spent
//!   (`component/alter` answers 409 `duplicate_exception_stat`; the preview does not check
//!   it), and so is equipping such a piece ([`Refusal::DuplicateException`],
//!   [`blocked_stats`]);
//! - it **succeeds** (all its points are added), **fails** (nothing changes: the same attempt
//!   can be tried again at the same odds) or **breaks** (points are removed from the instance,
//!   possibly below its base stats; the component is not destroyed);
//! - the server's odds depend on the charge after, the attempt's share of the capacity, the
//!   instance's charge before and the stat's share of the component's base power — not on the
//!   recipe's dose — **as long as the charge after is at most 25 % of the capacity**. Beyond
//!   that, success is 0 unless the dose (Σ alteration `number`) falls in the instance's hidden
//!   "metabolism" window, which only a preview reveals. [`OddsModel`] reproduces the first
//!   regime (fitted on previews); every attempt the plan proposes must carry the server's
//!   preview odds ([`Preview`]), the model only ranks candidates and prices follow-up attempts
//!   (whose starting state does not exist yet).

use std::collections::{BTreeMap, BTreeSet};

use leekwars_data::Stat;
use serde::{Deserialize, Serialize};

use crate::alter::Rules;
use crate::items::Items;
use crate::loadout::{ComponentSlot, Loadout};

/// Stats an alteration can only add on its own family.
const INDIVISIBLE: [Stat; 4] = [Stat::Tp, Stat::Mp, Stat::Cores, Stat::Ram];

/// An alteration recipe: alteration id (`data.alterations` key) → count.
pub type Recipe = BTreeMap<i32, u32>;

/// Why the forge refuses a recipe.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Refusal {
    /// No alteration.
    #[error("empty recipe")]
    Empty,
    /// More alterations than an attempt takes (`too_many_alterations`).
    #[error("{items} alterations, at most {max}")]
    TooMany {
        /// Alterations in the recipe.
        items: u32,
        /// The limit (`max_items`).
        max: u32,
    },
    /// Not an alteration id.
    #[error("unknown alteration {0}")]
    UnknownAlteration(i32),
    /// Not a component, or one without family or capacity.
    #[error("component {0} cannot be altered")]
    NotAlterable(i32),
    /// An indivisible stat off its family (`indivisible_wrong_family`).
    #[error("alteration {0} has no effect on this component's family")]
    WrongFamily(i32),
    /// The attempt creates a stat (one the component's template does not have) that another
    /// component of the leek already created (`duplicate_exception_stat`).
    #[error("another component of the leek already creates {stat}")]
    DuplicateException {
        /// The stat.
        stat: Stat,
    },
    /// The charge after would exceed the capacity (`fits: false`).
    #[error("charge after {after} exceeds the capacity {capacity}")]
    Overfilled {
        /// Charge after the attempt.
        after: f64,
        /// Capacity.
        capacity: f64,
    },
}

/// One attempt on one component instance, from a given state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    /// Component item id.
    pub component: i32,
    /// The recipe.
    pub recipe: Recipe,
    /// Alterations used.
    pub items: u32,
    /// Dose: Σ `number` × count.
    pub dose: i32,
    /// Points added on success, by stat.
    pub gains: BTreeMap<Stat, i32>,
    /// Power: Σ points × weight.
    pub power: f64,
    /// The component's capacity.
    pub capacity: f64,
    /// The instance's charge before.
    pub charge_before: f64,
    /// Its charge after a success.
    pub charge_after: f64,
    /// Habs one try costs.
    pub habs: u64,
    /// The smallest share of the component's base power (|points| × weight) among the stats
    /// added: the odds rise with it.
    pub affinity: f64,
    /// Every stat added is negative in the component's base stats and stays at most 0 with
    /// the instance's delta: a repair, which the server gives the highest odds.
    #[serde(default)]
    pub repair: bool,
}

impl Attempt {
    /// Power over capacity.
    pub fn ratio(&self) -> f64 {
        self.power / self.capacity
    }

    /// Charge before over capacity.
    pub fn ratio_before(&self) -> f64 {
        self.charge_before / self.capacity
    }

    /// Charge after over capacity.
    pub fn ratio_after(&self) -> f64 {
        self.charge_after / self.capacity
    }

    /// Whether it adds an indivisible stat.
    pub fn indivisible(&self) -> bool {
        self.gains.keys().any(|s| INDIVISIBLE.contains(s))
    }
}

/// Builds the attempt of `recipe` on an instance of `component` carrying `delta`, or the
/// forge's refusal.
pub fn attempt(
    items: &Items,
    rules: &Rules,
    component: i32,
    delta: &BTreeMap<Stat, i32>,
    recipe: &Recipe,
) -> Result<Attempt, Refusal> {
    let n: u32 = recipe.values().sum();
    if n == 0 {
        return Err(Refusal::Empty);
    }
    if n > rules.max_items {
        return Err(Refusal::TooMany {
            items: n,
            max: rules.max_items,
        });
    }
    let comp = items
        .component(component)
        .ok_or(Refusal::NotAlterable(component))?;
    let family = rules
        .families
        .get(&i32::from(comp.id.raw()))
        .copied()
        .ok_or(Refusal::NotAlterable(component))?;
    let capacity = f64::from(comp.capacity);
    if capacity <= 0.0 {
        return Err(Refusal::NotAlterable(component));
    }
    let weight = |s: &Stat| rules.weights.get(s).copied().unwrap_or(0.0);
    let mut gains: BTreeMap<Stat, i32> = BTreeMap::new();
    let mut dose = 0;
    for (&id, &count) in recipe.iter().filter(|(_, c)| **c > 0) {
        let a = items
            .data()
            .alterations
            .iter()
            .find(|a| i32::from(a.id.raw()) == id)
            .ok_or(Refusal::UnknownAlteration(id))?;
        let points = rules
            .points(a.stat, a.family, family)
            .ok_or(Refusal::WrongFamily(id))?;
        dose += a.number * i32::try_from(count).unwrap_or(i32::MAX);
        *gains.entry(a.stat).or_insert(0) += points * i32::try_from(count).unwrap_or(i32::MAX);
    }
    let power: f64 = gains.iter().map(|(s, &p)| f64::from(p) * weight(s)).sum();
    let charge_before = rules.charge(delta);
    let mut after = delta.clone();
    for (s, p) in &gains {
        *after.entry(*s).or_insert(0) += p;
    }
    let charge_after = rules.charge(&after);
    if charge_after > capacity + 1e-9 {
        return Err(Refusal::Overfilled {
            after: charge_after,
            capacity,
        });
    }
    let base_power: f64 = comp
        .stats
        .iter()
        .map(|(s, v)| f64::from(v.abs()) * weight(s))
        .sum();
    let affinity = gains
        .keys()
        .map(|s| {
            let p: f64 = comp
                .stats
                .iter()
                .filter(|(t, _)| t == s)
                .map(|(t, v)| f64::from(v.abs()) * weight(t))
                .sum();
            if base_power > 0.0 {
                p / base_power
            } else {
                0.0
            }
        })
        .fold(f64::INFINITY, f64::min);
    let base_of = |s: &Stat| -> i32 {
        comp.stats
            .iter()
            .filter(|(t, _)| t == s)
            .map(|(_, v)| *v)
            .sum()
    };
    let repair = gains.keys().all(|s| {
        let b = base_of(s);
        b < 0 && b + after.get(s).copied().unwrap_or(0) <= 0
    });
    let level = f64::from(items.item(component).map_or(1, |i| i.level));
    let habs = (level * level * (1.0 + 2.0 * (charge_after / capacity).max(0.0))).round() as u64;
    Ok(Attempt {
        component,
        recipe: recipe
            .iter()
            .filter(|(_, c)| **c > 0)
            .map(|(&k, &v)| (k, v))
            .collect(),
        items: n,
        dose,
        gains,
        power,
        capacity,
        charge_before,
        charge_after,
        habs,
        affinity: if affinity.is_finite() { affinity } else { 0.0 },
        repair,
    })
}

/// Stats the component in slot `slot` may not create: the exception stats (stats a
/// component's template lacks, added by an alteration) of the leek's other components.
pub fn blocked_stats(items: &Items, components: &[ComponentSlot], slot: usize) -> BTreeSet<Stat> {
    components
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != slot)
        .flat_map(|(_, c)| Loadout::exception_stats(c, items))
        .collect()
}

/// Refuses an attempt on `component` that would create a stat of `blocked`
/// ([`blocked_stats`]).
pub fn check_exception(
    items: &Items,
    a: &Attempt,
    blocked: &BTreeSet<Stat>,
) -> Result<(), Refusal> {
    let base = items.component_stats(a.component);
    match a
        .gains
        .keys()
        .find(|s| blocked.contains(s) && !base.iter().any(|(b, _)| b == *s))
    {
        Some(&stat) => Err(Refusal::DuplicateException { stat }),
        None => Ok(()),
    }
}

/// Where odds come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OddsSource {
    /// The server's preview of this attempt on this instance in this state.
    Preview,
    /// [`OddsModel`]: an estimate, to preview before applying.
    Model,
}

/// The odds of one try.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Odds {
    /// Probability of success.
    pub success: f64,
    /// Probability of a break.
    pub breakage: f64,
    /// Where they come from.
    pub source: OddsSource,
}

impl Odds {
    /// Probability that nothing happens.
    pub fn failure(&self) -> f64 {
        (1.0 - self.success - self.breakage).max(0.0)
    }
}

/// One stat of a preview's `rolls`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Roll {
    /// Points added on success.
    pub points: i32,
}

/// A `component/alteration-preview` response (read-only: it computes the odds without
/// altering).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    /// Points by stat name.
    #[serde(default)]
    pub rolls: BTreeMap<String, Roll>,
    /// Probability of success.
    pub probability: f64,
    /// Probability of a break.
    pub break_probability: f64,
    /// Whether the charge after stays within the capacity.
    pub fits: bool,
    /// Dose.
    #[serde(default)]
    pub dose: Option<i32>,
    /// Power.
    #[serde(default)]
    pub power: Option<f64>,
    /// Habs one try costs.
    #[serde(default)]
    pub habs_cost: Option<u64>,
}

impl Preview {
    /// The odds it gives.
    pub fn odds(&self) -> Odds {
        Odds {
            success: self.probability,
            breakage: self.break_probability,
            source: OddsSource::Preview,
        }
    }

    /// What disagrees between the preview and the local attempt (gains, dose, power, habs,
    /// fit), if anything: a preview made on another state or a rule drift.
    pub fn disagreement(&self, a: &Attempt) -> Option<String> {
        let mut out = Vec::new();
        let gains: BTreeMap<String, i32> = a
            .gains
            .iter()
            .map(|(s, p)| (s.api_name().to_string(), *p))
            .collect();
        let rolls: BTreeMap<String, i32> = self
            .rolls
            .iter()
            .map(|(k, r)| (k.clone(), r.points))
            .collect();
        if gains != rolls {
            out.push(format!("rolls {rolls:?} vs gains {gains:?}"));
        }
        if self.dose.is_some_and(|d| d != a.dose) {
            out.push(format!("dose {:?} vs {}", self.dose, a.dose));
        }
        if self.power.is_some_and(|p| (p - a.power).abs() > 1e-6) {
            out.push(format!("power {:?} vs {}", self.power, a.power));
        }
        if self.habs_cost.is_some_and(|h| h != a.habs) {
            out.push(format!("habs {:?} vs {}", self.habs_cost, a.habs));
        }
        if !self.fits {
            out.push("does not fit".into());
        }
        (!out.is_empty()).then(|| out.join("; "))
    }
}

/// The server's odds below the 25 % window, fitted on `component/alteration-preview`
/// responses (single-stat recipes on fresh instances: held-out mean absolute error 0.002 on
/// the success probability, 0.00003 on the break probability; `docs/plan.md`).
///
/// With r = power / capacity, s = [`Attempt::affinity`] and b = charge before / capacity:
/// μ = base(r) + (a₁s + a₂s² + a₃s³)(1 + c₁r + c₂r² + c₃·max(0, r − 0.2)) + b(d₀ + d₁r + d₂s),
/// success = min(cap, σ(μ)), break = σ(break_offset + s − μ) (the odds of a break are a fixed
/// multiple of the odds of a failure), base piecewise linear on `knots`. A repair (a stat
/// negative in the base, staying at most 0) gets `cap` and `repair_break` (12 previews on 4
/// components: 0.95 and 0.0004–0.0005).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OddsModel {
    /// Knots of `base` (ratios).
    pub knots: Vec<f64>,
    /// μ of a stat the component does not have, at each knot.
    pub base: Vec<f64>,
    /// a₁, a₂, a₃.
    pub affinity: [f64; 3],
    /// c₁, c₂, c₃.
    pub shape: [f64; 3],
    /// d₀, d₁, d₂ (fitted on one charged instance only: rough).
    pub charged: [f64; 3],
    /// Offset of the break logit.
    pub break_offset: f64,
    /// Highest success probability.
    pub cap: f64,
    /// Break probability of a repair.
    #[serde(default)]
    pub repair_break: f64,
    /// Charge after over capacity up to which the dose does not matter.
    pub window: f64,
}

impl Default for OddsModel {
    fn default() -> Self {
        OddsModel {
            knots: (0..=10).map(|k| f64::from(k) * 0.025).collect(),
            base: vec![
                -0.002_795, 0.096_459, 0.194_505, 0.260_844, 0.332_467, 0.377_404, 0.424_696,
                0.449_468, 0.421_404, 0.315_047, 0.186_285,
            ],
            affinity: [1.790_259, -0.716_458, 6.190_764],
            shape: [5.483_721, -9.512_496, -11.365_237],
            charged: [0.237_564, -36.502_513, -7.841_866],
            break_offset: -5.2945,
            cap: 0.95,
            repair_break: 0.0005,
            window: 0.25,
        }
    }
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + (-x).exp())
}

impl OddsModel {
    fn base_at(&self, r: f64) -> f64 {
        let k = &self.knots;
        let b = &self.base;
        if k.len() < 2 || b.len() != k.len() {
            return 0.0;
        }
        let i = k.partition_point(|&x| x <= r).clamp(1, k.len() - 1);
        let t = (r - k[i - 1]) / (k[i] - k[i - 1]);
        b[i - 1] + (b[i] - b[i - 1]) * t
    }

    /// Estimated odds of `a`, or `None` when only a preview can tell: several stats, an
    /// indivisible stat, or a charge after beyond the window (success 0 unless the dose hits
    /// the instance's metabolism).
    pub fn predict(&self, a: &Attempt) -> Option<Odds> {
        if a.gains.len() != 1 || a.indivisible() || a.ratio_after() > self.window + 1e-9 {
            return None;
        }
        if a.repair {
            return Some(Odds {
                success: self.cap,
                breakage: self.repair_break,
                source: OddsSource::Model,
            });
        }
        let r = a.ratio();
        let s = a.affinity;
        let b = a.ratio_before().max(0.0);
        let [a1, a2, a3] = self.affinity;
        let [c1, c2, c3] = self.shape;
        let [d0, d1, d2] = self.charged;
        let mu = self.base_at(r)
            + (a1 * s + a2 * s * s + a3 * s * s * s)
                * (1.0 + c1 * r + c2 * r * r + c3 * (r - 0.2).max(0.0))
            + b * (d0 + d1 * r + d2 * s);
        Some(Odds {
            success: sigmoid(mu).min(self.cap),
            breakage: sigmoid(self.break_offset + s - mu),
            source: OddsSource::Model,
        })
    }
}

/// How attempts are valued, in pool Elo.
pub struct Valuation<'a> {
    /// Pool Elo of one point of a stat for the leek.
    pub per_point: &'a dyn Fn(Stat) -> f64,
    /// Habs worth one Elo.
    pub habs_per_elo: f64,
    /// Elo one alteration item is worth (by alteration id; missing: 0).
    pub item_elo: &'a dyn Fn(i32) -> f64,
    /// Charge a break removes, as a multiple of the attempt's power (spread over the
    /// instance's stats in proportion to their charge): the server's amount is unknown.
    pub break_charge: f64,
}

/// The value terms of one try.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TryValue {
    /// Elo of a success.
    pub gain: f64,
    /// Elo a break loses.
    pub break_loss: f64,
    /// Elo the items and habs of one try are worth.
    pub cost: f64,
    /// Expected Elo of one try: success × gain − break × loss − cost.
    pub expected: f64,
}

/// Values one try of `a` with `odds` on an instance whose stats are `stats` (base + delta).
pub fn try_value(
    a: &Attempt,
    odds: &Odds,
    stats: &BTreeMap<Stat, i32>,
    rules: &Rules,
    v: &Valuation<'_>,
) -> TryValue {
    let gain: f64 = a
        .gains
        .iter()
        .map(|(s, &p)| f64::from(p) * (v.per_point)(*s))
        .sum();
    let weight = |s: &Stat| rules.weights.get(s).copied().unwrap_or(0.0);
    let charges: Vec<(Stat, f64, f64)> = stats
        .iter()
        .filter(|(_, p)| **p > 0)
        .map(|(s, &p)| (*s, f64::from(p) * weight(s), weight(s)))
        .filter(|(_, c, w)| *c > 0.0 && *w > 0.0)
        .collect();
    let total: f64 = charges.iter().map(|(_, c, _)| c).sum();
    let lost = v.break_charge * a.power;
    let break_loss = if total > 0.0 {
        charges
            .iter()
            .map(|(s, c, w)| lost * c / total / w * (v.per_point)(*s))
            .sum()
    } else {
        0.0
    };
    let items: f64 = a
        .recipe
        .iter()
        .map(|(&id, &n)| f64::from(n) * (v.item_elo)(id))
        .sum();
    let habs = if v.habs_per_elo > 0.0 {
        a.habs as f64 / v.habs_per_elo
    } else {
        0.0
    };
    let cost = items + habs;
    TryValue {
        gain,
        break_loss,
        cost,
        expected: odds.success * gain - odds.breakage * break_loss - cost,
    }
}

/// Up to `tries` tries of one attempt, stopping at the first success or break.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Repeated {
    /// Probability that one of the tries succeeds.
    pub success: f64,
    /// Probability that one breaks.
    pub breakage: f64,
    /// Expected number of tries.
    pub tries: f64,
    /// Expected Elo.
    pub expected: f64,
}

/// The outcome of repeating a try with `odds` up to `tries` times.
pub fn repeat(odds: &Odds, value: &TryValue, tries: u32) -> Repeated {
    let f = odds.failure();
    let n = i32::try_from(tries).unwrap_or(i32::MAX);
    let expected_tries = if f < 1.0 {
        (1.0 - f.powi(n)) / (1.0 - f)
    } else {
        f64::from(tries)
    };
    let success = odds.success * expected_tries;
    let breakage = odds.breakage * expected_tries;
    Repeated {
        success,
        breakage,
        tries: expected_tries,
        expected: success * value.gain - breakage * value.break_loss - expected_tries * value.cost,
    }
}

/// Single-stat recipes the owned alteration items allow on an instance of `component`
/// carrying `delta`: every count combination of one stat's alterations (at most `max_items`
/// in all) that fits, one recipe per distinct gain (the fewest items, then the lowest dose).
/// `owned`: alteration item id → quantity; `blocked`: stats the instance may not create
/// ([`blocked_stats`]).
pub fn candidates(
    items: &Items,
    rules: &Rules,
    component: i32,
    delta: &BTreeMap<Stat, i32>,
    owned: &BTreeMap<i32, u32>,
    blocked: &BTreeSet<Stat>,
) -> Vec<Attempt> {
    let mut by_stat: BTreeMap<Stat, Vec<(i32, u32)>> = BTreeMap::new();
    for a in items.data().alterations.iter() {
        let q = owned.get(&i32::from(a.item.raw())).copied().unwrap_or(0);
        if q > 0 {
            by_stat
                .entry(a.stat)
                .or_default()
                .push((i32::from(a.id.raw()), q.min(rules.max_items)));
        }
    }
    let mut best: BTreeMap<(Stat, i32), Attempt> = BTreeMap::new();
    for (stat, alts) in by_stat {
        let mut counts = vec![0u32; alts.len()];
        loop {
            // Next combination (odometer over each alteration's 0..=available).
            let mut i = 0;
            loop {
                if i == counts.len() {
                    break;
                }
                if counts[i] < alts[i].1 {
                    counts[i] += 1;
                    break;
                }
                counts[i] = 0;
                i += 1;
            }
            if i == counts.len() {
                break;
            }
            let n: u32 = counts.iter().sum();
            if n > rules.max_items {
                continue;
            }
            let recipe: Recipe = alts
                .iter()
                .zip(&counts)
                .filter(|(_, c)| **c > 0)
                .map(|((id, _), c)| (*id, *c))
                .collect();
            let Ok(a) = attempt(items, rules, component, delta, &recipe) else {
                continue;
            };
            if check_exception(items, &a, blocked).is_err() {
                continue;
            }
            let points = a.gains.get(&stat).copied().unwrap_or(0);
            let key = (stat, points);
            let better = best
                .get(&key)
                .is_none_or(|b| (a.items, a.dose) < (b.items, b.dose));
            if better {
                best.insert(key, a);
            }
        }
    }
    best.into_values().collect()
}

/// Planning limits.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ForgeParams {
    /// Highest break probability of a proposed try.
    pub max_break: f64,
    /// Lowest expected Elo of a proposed try.
    pub min_expected: f64,
    /// Tries budgeted per attempt (items are reserved for all of them).
    pub max_tries: u32,
    /// Attempts in a row on one instance (each from the state after the previous one
    /// succeeded).
    pub chain: u32,
    /// Propose a first attempt only with preview odds (the model then only ranks).
    pub require_preview: bool,
}

impl Default for ForgeParams {
    fn default() -> Self {
        ForgeParams {
            max_break: 0.02,
            min_expected: 0.0,
            max_tries: 3,
            chain: 2,
            require_preview: true,
        }
    }
}

/// A leek whose worn components may be altered.
pub struct ForgeLeek<'a> {
    /// Its name.
    pub name: String,
    /// Its loadout (components with their deltas).
    pub loadout: &'a Loadout,
    /// Pool Elo of one point of a stat for it.
    pub per_point: &'a dyn Fn(Stat) -> f64,
}

/// One proposed attempt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Planned {
    /// Order to apply in (1 first).
    pub order: u32,
    /// The leek.
    pub leek: String,
    /// Component slot index in the leek's loadout.
    pub slot: usize,
    /// Component name.
    pub component_name: String,
    /// 1: from the worn state; k > 1: after attempt k − 1 on this slot succeeded.
    pub step: u32,
    /// The attempt.
    pub attempt: Attempt,
    /// Odds of one try.
    pub odds: Odds,
    /// Value of one try.
    pub value: TryValue,
    /// Tries budgeted.
    pub tries: u32,
    /// Over the tries.
    pub repeated: Repeated,
    /// Probability of reaching this attempt (previous steps succeeded).
    pub reach: f64,
    /// Preview it again before applying (its state does not exist yet, or the odds are
    /// the model's).
    pub preview_first: bool,
}

/// Why a candidate was not proposed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rejected {
    /// The leek.
    pub leek: String,
    /// Slot index.
    pub slot: usize,
    /// The best candidate's recipe.
    pub recipe: Recipe,
    /// Why.
    pub reason: String,
}

/// An account's forge plan.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ForgePlan {
    /// Proposed attempts, in order.
    pub attempts: Vec<Planned>,
    /// Expected pool Elo by leek (Σ reach × expected over the tries).
    pub expected_elo: BTreeMap<String, f64>,
    /// Expected habs.
    pub expected_habs: f64,
    /// Items reserved (all budgeted tries), by alteration item id.
    pub items_reserved: BTreeMap<i32, u32>,
    /// Slots left alone, with the reason.
    pub rejected: Vec<Rejected>,
}

/// A slot's state while planning.
struct Frontier {
    leek: usize,
    slot: usize,
    step: u32,
    delta: BTreeMap<Stat, i32>,
    reach: f64,
    /// Candidates from this state (computed once per state).
    candidates: Option<Vec<Attempt>>,
}

/// What a plan is computed with.
pub struct ForgeSetup<'a> {
    /// The catalogue.
    pub items: &'a Items,
    /// The alteration rules.
    pub rules: &'a Rules,
    /// Odds when no preview is known.
    pub model: &'a OddsModel,
    /// Habs worth one Elo.
    pub habs_per_elo: f64,
    /// Elo one alteration item is worth (by alteration id).
    pub item_elo: &'a dyn Fn(i32) -> f64,
    /// Charge a break removes, as a multiple of the attempt's power.
    pub break_charge: f64,
    /// Limits.
    pub params: ForgeParams,
}

/// Plans attempts on the worn components of `leeks` with one stock of alteration items
/// (`owned`: item id → quantity). `odds(leek, slot, attempt)` gives the server's preview odds
/// when known (for the slot's worn state); otherwise the setup's model estimates them.
///
/// Greedy: at each round, every slot's best candidate (highest expected Elo per item over
/// its tries, break probability at most `max_break`, expected Elo per try above
/// `min_expected`) competes, the best one is taken with its items reserved, and its slot moves
/// to the state after a success (up to `chain` attempts). First attempts need preview odds
/// when `require_preview`; later ones are priced by the model and marked `preview_first`.
pub fn plan_forge(
    setup: &ForgeSetup<'_>,
    leeks: &[ForgeLeek<'_>],
    owned: &BTreeMap<i32, u32>,
    odds: &dyn Fn(&str, usize, &Attempt) -> Option<Odds>,
) -> ForgePlan {
    let (items, rules, model, params) = (setup.items, setup.rules, setup.model, &setup.params);
    let mut stock = owned.clone();
    let mut plan = ForgePlan::default();
    let mut frontiers: Vec<Frontier> = Vec::new();
    for (li, l) in leeks.iter().enumerate() {
        let active = l.loadout.active_components(items);
        for (si, slot) in l.loadout.components.iter().enumerate() {
            if !active[si] {
                // A component past the slots gives nothing: altering it is wasted.
                continue;
            }
            frontiers.push(Frontier {
                leek: li,
                slot: si,
                step: 1,
                delta: slot.delta.clone(),
                reach: 1.0,
                candidates: None,
            });
        }
    }
    let item_of: BTreeMap<i32, i32> = items
        .data()
        .alterations
        .iter()
        .map(|a| (i32::from(a.id.raw()), i32::from(a.item.raw())))
        .collect();
    let mut order = 0;
    let mut last_reason: BTreeMap<(usize, usize), (Recipe, String)> = BTreeMap::new();
    loop {
        let mut best: Option<(f64, usize, Planned)> = None;
        // Each leek's components as planned so far (every planned attempt succeeding): the
        // exception stats they create are reserved.
        let planned: Vec<Vec<ComponentSlot>> = leeks
            .iter()
            .enumerate()
            .map(|(li, l)| {
                let mut comps = l.loadout.components.clone();
                for f in frontiers.iter().filter(|f| f.leek == li) {
                    comps[f.slot].delta = f.delta.clone();
                }
                comps
            })
            .collect();
        for (fi, f) in frontiers.iter_mut().enumerate() {
            if f.step > params.chain {
                continue;
            }
            let l = &leeks[f.leek];
            let component = l.loadout.components[f.slot].item;
            let blocked = blocked_stats(items, &planned[f.leek], f.slot);
            let cands = f.candidates.get_or_insert_with(|| {
                candidates(items, rules, component, &f.delta, owned, &BTreeSet::new())
            });
            let mut stats: BTreeMap<Stat, i32> =
                items.component_stats(component).iter().copied().collect();
            for (s, p) in &f.delta {
                *stats.entry(*s).or_insert(0) += p;
            }
            let v = Valuation {
                per_point: l.per_point,
                habs_per_elo: setup.habs_per_elo,
                item_elo: setup.item_elo,
                break_charge: setup.break_charge,
            };
            for a in cands.iter() {
                if let Err(e) = check_exception(items, a, &blocked) {
                    last_reason
                        .entry((f.leek, f.slot))
                        .or_insert((a.recipe.clone(), e.to_string()));
                    continue;
                }
                let affordable = a
                    .recipe
                    .iter()
                    .map(|(id, n)| {
                        item_of
                            .get(id)
                            .and_then(|it| stock.get(it))
                            .map_or(0, |q| q / (*n).max(1))
                    })
                    .min()
                    .unwrap_or(0);
                let tries = affordable.min(params.max_tries);
                if tries == 0 {
                    continue;
                }
                let preview = if f.step == 1 {
                    odds(&l.name, f.slot, a)
                } else {
                    None
                };
                let (o, preview_first) = match preview {
                    Some(o) => (o, false),
                    None if f.step == 1 && params.require_preview => {
                        last_reason
                            .entry((f.leek, f.slot))
                            .or_insert((a.recipe.clone(), "no preview".into()));
                        continue;
                    }
                    None => match model.predict(a) {
                        Some(o) => (o, true),
                        None => continue,
                    },
                };
                let tv = try_value(a, &o, &stats, rules, &v);
                if o.breakage > params.max_break {
                    last_reason.insert(
                        (f.leek, f.slot),
                        (
                            a.recipe.clone(),
                            format!("break {:.2} % above the cap", o.breakage * 100.0),
                        ),
                    );
                    continue;
                }
                if tv.expected <= params.min_expected {
                    last_reason.insert(
                        (f.leek, f.slot),
                        (
                            a.recipe.clone(),
                            format!("expected {:.3} Elo per try", tv.expected),
                        ),
                    );
                    continue;
                }
                let rep = repeat(&o, &tv, tries);
                let score = rep.expected * f.reach / (rep.tries * f64::from(a.items)).max(1e-9);
                if best.as_ref().is_none_or(|(b, _, _)| score > *b) {
                    best = Some((
                        score,
                        fi,
                        Planned {
                            order: 0,
                            leek: l.name.clone(),
                            slot: f.slot,
                            component_name: items
                                .component(component)
                                .map_or_else(|| component.to_string(), |c| c.name.clone()),
                            step: f.step,
                            attempt: a.clone(),
                            odds: o,
                            value: tv,
                            tries,
                            repeated: rep,
                            reach: f.reach,
                            preview_first,
                        },
                    ));
                }
            }
        }
        let Some((_, fi, mut p)) = best else {
            break;
        };
        order += 1;
        p.order = order;
        for (id, n) in &p.attempt.recipe {
            if let Some(it) = item_of.get(id) {
                let q = stock.entry(*it).or_insert(0);
                *q = q.saturating_sub(n * p.tries);
                *plan.items_reserved.entry(*it).or_insert(0) += n * p.tries;
            }
        }
        *plan.expected_elo.entry(p.leek.clone()).or_insert(0.0) += p.reach * p.repeated.expected;
        plan.expected_habs += p.reach * p.repeated.tries * p.attempt.habs as f64;
        let f = &mut frontiers[fi];
        for (s, g) in &p.attempt.gains {
            *f.delta.entry(*s).or_insert(0) += g;
        }
        f.reach *= p.repeated.success;
        f.step += 1;
        f.candidates = None;
        last_reason.remove(&(f.leek, f.slot));
        plan.attempts.push(p);
    }
    for ((li, si), (recipe, reason)) in last_reason {
        if plan
            .attempts
            .iter()
            .any(|p| p.leek == leeks[li].name && p.slot == si)
        {
            continue;
        }
        plan.rejected.push(Rejected {
            leek: leeks[li].name.clone(),
            slot: si,
            recipe,
            reason,
        });
    }
    plan
}
