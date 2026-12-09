//! Re-optimising **one leek** (`docs/plan.md`, "Re-optimising a leek"): what to change after
//! a level-up, by fight type, under its account's means.
//!
//! [`candidates`] lists the changes by **tier**, cheapest first, without playing a fight:
//!
//! - [`Tier::Spend`] (the default after a level-up): the unspent capital goes to one
//!   characteristic (each of [`ReoptimizeOptions::destinations`]), weapons and chips are
//!   re-picked among the items the account **owns free** (no purchase, no craft, no restat);
//!   the worn items with the capital spent is always one of them;
//! - [`Tier::Purchases`] (option): the same with items bought or crafted, within a habs cap;
//! - [`Tier::Restat`] (option): one build per damage profile with the capital moved (a restat
//!   potion: an owned admin potion first);
//! - [`Tier::Forge`] (option): a plan of alteration attempts on the worn components
//!   ([`crate::forge::plan_forge`], model odds, every attempt to preview before applying).
//!
//! [`reoptimize_leek`] plays them: each candidate against the worn loadout in each fight type
//! of [`FightSetting`] ([`crate::plan::side_test`], `screening_pairs` observations), then the
//! best of each tier again on fresh seeds (`validation_pairs`, a sequential test). It needs
//! only an [`Evaluator`] — fights run locally, no ledger: [`crate::eval::ai_from_source`]
//! builds the pilots without PostgreSQL; with a ledger, [`crate::eval::load_ai`] loads them and
//! the caller may store the results. A proposal is **validated** when its validation was
//! stronger in some fight type and not weaker in any (decided, or the interval below 0); the
//! **recommended** proposal is the best validated one of the cheapest tier that has one (with
//! `validation_pairs` = 0: the best screened one with a positive weighted gain, not validated).

use std::collections::BTreeMap;

use lab_arena::stats::{Estimate, TestParams, Verdict};
use lab_arena::suite::{Build, FightKind};
use leekwars_data::Stat;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::avail::{self, Inventory, LeekChange, Prices, Step};
use crate::eval::Evaluator;
use crate::forge::{self, ForgeLeek, ForgeParams, ForgePlan, ForgeSetup, OddsModel};
use crate::items::Items;
use crate::loadout::Loadout;
use crate::plan::{self, Freedom, PoolTestParams, Profile, ProfileOptions};

/// How costly a change is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Unspent capital and owned free items: free, no restat.
    Spend,
    /// Items bought or crafted.
    Purchases,
    /// Capital moved (a restat potion).
    Restat,
    /// Alteration attempts (items and habs spent whatever the outcome).
    Forge,
}

/// The leek to re-optimise.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeekState {
    /// Its name.
    pub name: String,
    /// What it wears now, at its new level (capital as assigned: the new capital unspent).
    pub loadout: Loadout,
}

/// What its account has.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AccountState {
    /// Free inventory (`farmer/get-from-token` lists unequipped copies only), habs, crystals,
    /// potions, alteration items.
    pub inventory: Inventory,
    /// The account's other leeks as they are worn (their items are not free).
    pub others: Vec<Loadout>,
    /// Market prices and whether buying/crafting is allowed at all (each tier narrows it).
    pub prices: Prices,
}

/// One fight type the leek plays, with its opponents and allies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FightSetting {
    /// Solo, farmer or team.
    pub kind: FightKind,
    /// Opponent sides (solo: one build each; farmer and team: real compositions).
    pub opponents: Vec<Vec<Build>>,
    /// The other leeks of our side (farmer: the account's other leeks; team: the composition).
    #[serde(default)]
    pub allies: Vec<Build>,
    /// The leek's position in our side.
    #[serde(default)]
    pub slot: usize,
    /// Weight of the type in the choice (e.g. its share of the leek's fights).
    pub weight: f64,
}

/// What to try and how much to play.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReoptimizeOptions {
    /// Where the unspent capital may go (one candidate each).
    pub destinations: Vec<Stat>,
    /// Also propose builds with items bought or crafted.
    pub purchases: bool,
    /// At most this many habs for a purchase proposal (crystals valued by the prices).
    pub habs_cap: Option<u64>,
    /// Also propose builds with a restat (one per damage profile).
    pub restat: bool,
    /// Also plan alteration attempts.
    pub forge: bool,
    /// Observations per candidate and fight type in screening.
    pub screening_pairs: u32,
    /// Observations (at most) of the sequential test of each tier's best candidate per fight
    /// type, on fresh seeds; 0: screening only.
    pub validation_pairs: u32,
    /// The sequential test (pool Elo).
    pub test: TestParams,
    /// Seed of the draws.
    pub seed: u64,
}

impl Default for ReoptimizeOptions {
    fn default() -> Self {
        ReoptimizeOptions {
            destinations: vec![
                Stat::Life,
                Stat::Strength,
                Stat::Magic,
                Stat::Science,
                Stat::Tp,
                Stat::Mp,
                Stat::Resistance,
                Stat::Agility,
                Stat::Wisdom,
            ],
            purchases: false,
            habs_cap: None,
            restat: false,
            forge: false,
            screening_pairs: 100,
            validation_pairs: 0,
            test: TestParams::default(),
            seed: 23,
        }
    }
}

/// A change, before any fight.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Its tier.
    pub tier: Tier,
    /// What it is (`spend:life`, `purchases:strength`, `restat:magic`, `forge`).
    pub label: String,
    /// The proposed loadout (the worn one for a forge plan).
    pub loadout: Loadout,
    /// Whether it takes capital back.
    pub restat: bool,
    /// Purchases and crafts, ingredients first.
    pub steps: Vec<Step>,
    /// Habs spent (purchases, restat potion; a forge plan's expected habs).
    pub habs: u64,
    /// Crystals spent.
    pub crystals: u64,
    /// The forge plan of a [`Tier::Forge`] candidate.
    pub forge: Option<ForgePlan>,
}

/// A candidate's result in one fight type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypeResult {
    /// The fight type.
    pub kind: FightKind,
    /// Pool Elo gain against the worn loadout (95 % interval).
    pub gain: Estimate,
    /// The sequential test's verdict (A = candidate), when decided.
    pub verdict: Option<Verdict>,
}

impl TypeResult {
    fn weaker(&self) -> bool {
        self.verdict == Some(Verdict::BStronger)
            || (self.gain.pairs > 0 && self.gain.elo_high < 0.0)
    }

    fn stronger(&self) -> bool {
        self.verdict == Some(Verdict::AStronger) || (self.gain.pairs > 0 && self.gain.elo_low > 0.0)
    }
}

/// A candidate with its results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    /// The change.
    pub candidate: Candidate,
    /// Screening, by fight type.
    pub screening: Vec<TypeResult>,
    /// Validation (fresh seeds), by fight type; empty when not validated.
    pub validation: Vec<TypeResult>,
    /// Σ weight × gain of the latest results (validation, else screening).
    pub score: f64,
    /// Validation stronger in some fight type and not weaker in any.
    pub validated: bool,
}

/// The answer for one leek.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reoptimization {
    /// The leek.
    pub leek: String,
    /// What it wears.
    pub current: Loadout,
    /// Every candidate played, by tier then score.
    pub proposals: Vec<Proposal>,
    /// Index in `proposals` of the one to apply, if any.
    pub recommended: Option<usize>,
    /// Problems met (candidates the account cannot afford, settings without opponents).
    pub notes: Vec<String>,
    /// Fights played.
    pub fights: u64,
}

fn check(
    items: &Items,
    leek: &LeekState,
    account: &AccountState,
    target: &Loadout,
    prices: &Prices,
) -> avail::AccountCheck {
    let mut leeks = vec![LeekChange {
        name: leek.name.clone(),
        current: leek.loadout.clone(),
        target: target.clone(),
    }];
    for (i, o) in account.others.iter().enumerate() {
        leeks.push(LeekChange {
            name: format!("other-{i}"),
            current: o.clone(),
            target: o.without_dead_components(items),
        });
    }
    avail::check_account(items, &account.inventory, &leeks, prices)
}

/// The changes worth playing, by tier (see the module documentation); each is valid and
/// affordable (`lab plan check` rules: copies, singletons, one budget, restat potions).
/// Problems (unaffordable candidates) are pushed to `notes`.
pub fn candidates(
    items: &Items,
    leek: &LeekState,
    account: &AccountState,
    options: &ReoptimizeOptions,
    notes: &mut Vec<String>,
) -> Vec<Candidate> {
    let current = leek.loadout.without_dead_components(items);
    let others: Vec<&Loadout> = account.others.iter().collect();
    let profile = Profile::of(&current, items);
    let owned = Prices {
        buy: false,
        craft: false,
        listing: account.prices.listing.clone(),
        ..account.prices
    };
    let mut out: Vec<Candidate> = Vec::new();
    let mut push =
        |tier: Tier, label: String, l: Loadout, prices: &Prices, out: &mut Vec<Candidate>| {
            if out.iter().any(|c| c.loadout == l) || l == leek.loadout {
                return;
            }
            let c = check(items, leek, account, &l, prices);
            if !c.feasible {
                notes.push(format!("{label}: {}", c.problems.join("; ")));
                return;
            }
            if tier == Tier::Purchases
                && let Some(cap) = options.habs_cap
            {
                let cost = c.habs + c.crystals * prices.habs_per_crystal;
                if cost > cap {
                    notes.push(format!("{label}: {cost} habs over the cap of {cap}"));
                    return;
                }
            }
            out.push(Candidate {
                tier,
                label,
                restat: !c.restats.is_empty(),
                steps: c.steps,
                habs: c.habs,
                crystals: c.crystals,
                loadout: l,
                forge: None,
            });
        };
    let spend_tiers: Vec<(Tier, Prices)> = {
        let mut v = vec![(Tier::Spend, owned.clone())];
        if options.purchases {
            v.push((Tier::Purchases, account.prices.clone()));
        }
        v
    };
    for (tier, prices) in &spend_tiers {
        let freedom =
            Freedom::of_account(items, &account.inventory, &current, &others, prices, false);
        let name = if *tier == Tier::Spend {
            "spend"
        } else {
            "purchases"
        };
        for &d in &options.destinations {
            for keep in [true, false] {
                if keep && *tier != Tier::Spend {
                    continue;
                }
                let l = plan::profile_build(
                    &current,
                    items,
                    &freedom,
                    profile,
                    ProfileOptions {
                        restat: false,
                        items: !keep,
                        unspent_to: Some(d),
                    },
                );
                let label = format!(
                    "{name}:{}{}",
                    d.api_name(),
                    if keep { "" } else { "+items" }
                );
                push(*tier, label, l, prices, &mut out);
            }
        }
    }
    if options.restat {
        let freedom = Freedom::of_account(
            items,
            &account.inventory,
            &current,
            &others,
            &account.prices,
            true,
        );
        for p in [
            Profile::Strength,
            Profile::Magic,
            Profile::Science,
            Profile::Hybrid,
        ] {
            let l = plan::profile_build(
                &current,
                items,
                &freedom,
                p,
                ProfileOptions {
                    restat: true,
                    items: true,
                    unspent_to: None,
                },
            );
            push(
                Tier::Restat,
                format!("restat:{}", format!("{p:?}").to_lowercase()),
                l,
                &account.prices,
                &mut out,
            );
        }
    }
    if options.forge
        && let Some(rules) = crate::alter::Rules::of(items)
    {
        let owned_alt: BTreeMap<i32, u32> = account
            .inventory
            .items
            .iter()
            .filter(|(id, _)| {
                items
                    .data()
                    .alterations
                    .iter()
                    .any(|a| i32::from(a.item.raw()) == **id)
            })
            .map(|(&k, &v)| (k, v))
            .collect();
        let model = OddsModel::default();
        let per_point = move |s: Stat| crate::alter::stat_value(s, profile);
        let no_cost = |_: i32| 0.0;
        let setup = ForgeSetup {
            items,
            rules: &rules,
            model: &model,
            habs_per_elo: 100_000.0,
            item_elo: &no_cost,
            break_charge: 1.0,
            params: ForgeParams {
                require_preview: false,
                ..ForgeParams::default()
            },
        };
        let fl = [ForgeLeek {
            name: leek.name.clone(),
            loadout: &current,
            per_point: &per_point,
        }];
        let p = forge::plan_forge(&setup, &fl, &owned_alt, &|_, _, _| None);
        if !p.attempts.is_empty() {
            let mut l = current.clone();
            for a in &p.attempts {
                for (s, g) in &a.attempt.gains {
                    *l.components[a.slot].delta.entry(*s).or_insert(0) += g;
                }
            }
            out.push(Candidate {
                tier: Tier::Forge,
                label: "forge".into(),
                restat: false,
                steps: Vec::new(),
                habs: p.expected_habs.round() as u64,
                crystals: 0,
                loadout: l,
                forge: Some(p),
            });
        }
    }
    out
}

/// One candidate against the worn loadout in every setting.
fn play(
    eval: &mut Evaluator<'_>,
    items: &Items,
    leek: &LeekState,
    cand: &Loadout,
    settings: &[FightSetting],
    params: &PoolTestParams,
) -> Result<Option<Vec<TypeResult>>, Error> {
    let base = leek.loadout.without_dead_components(items).to_build(items);
    let cand = cand.to_build(items);
    let mut out = Vec::new();
    for s in settings {
        let side = |b: &Build| {
            let mut v = s.allies.clone();
            v.insert(s.slot.min(v.len()), b.clone());
            v
        };
        let Some(r) = plan::side_test(
            eval,
            s.kind,
            &side(&cand),
            &side(&base),
            &s.opponents,
            params,
        )?
        else {
            return Ok(None);
        };
        out.push(TypeResult {
            kind: s.kind,
            gain: r.gain,
            verdict: r.verdict,
        });
    }
    Ok(Some(out))
}

fn score(results: &[TypeResult], settings: &[FightSetting]) -> f64 {
    results
        .iter()
        .zip(settings)
        .map(|(r, s)| s.weight * r.gain.elo)
        .sum()
}

/// Re-optimises one leek: [`candidates`], screened in every fight type of `settings`, the
/// best of each tier validated (when `validation_pairs` > 0). `None` when cancelled.
pub fn reoptimize_leek(
    eval: &mut Evaluator<'_>,
    items: &Items,
    leek: &LeekState,
    account: &AccountState,
    settings: &[FightSetting],
    options: &ReoptimizeOptions,
) -> Result<Option<Reoptimization>, Error> {
    let mut notes = Vec::new();
    let settings: Vec<FightSetting> = settings
        .iter()
        .filter(|s| {
            let ok = !s.opponents.is_empty() && s.opponents.iter().all(|o| !o.is_empty());
            if !ok {
                notes.push(format!("{}: no opponents, not played", s.kind.name()));
            }
            ok
        })
        .cloned()
        .collect();
    if settings.is_empty() {
        return Err(Error::Search("no fight type with opponents".into()));
    }
    let cands = candidates(items, leek, account, options, &mut notes);
    let start = eval.fights();
    let screen = PoolTestParams {
        test: options.test,
        max_pairs: options.screening_pairs.max(2),
        round: 32,
        seed: options.seed,
    };
    let mut proposals = Vec::new();
    for c in cands {
        let Some(r) = play(eval, items, leek, &c.loadout, &settings, &screen)? else {
            return Ok(None);
        };
        proposals.push(Proposal {
            score: score(&r, &settings),
            candidate: c,
            screening: r,
            validation: Vec::new(),
            validated: false,
        });
    }
    proposals.sort_by(|a, b| {
        a.candidate
            .tier
            .cmp(&b.candidate.tier)
            .then(b.score.total_cmp(&a.score))
    });
    let not_weaker = |r: &[TypeResult]| !r.iter().any(TypeResult::weaker);
    if options.validation_pairs > 0 {
        let valid = PoolTestParams {
            test: options.test,
            max_pairs: options.validation_pairs,
            round: 32,
            seed: options.seed.wrapping_add(1_000_003),
        };
        let mut seen = Vec::new();
        for p in &mut proposals {
            let tier = p.candidate.tier;
            if seen.contains(&tier) || p.score <= 0.0 || !not_weaker(&p.screening) {
                continue;
            }
            seen.push(tier);
            let Some(r) = play(eval, items, leek, &p.candidate.loadout, &settings, &valid)? else {
                return Ok(None);
            };
            p.validated = not_weaker(&r) && r.iter().any(TypeResult::stronger);
            p.score = score(&r, &settings);
            p.validation = r;
        }
    }
    let recommended = if options.validation_pairs > 0 {
        proposals.iter().position(|p| p.validated)
    } else {
        proposals
            .iter()
            .position(|p| p.score > 0.0 && not_weaker(&p.screening))
    };
    Ok(Some(Reoptimization {
        leek: leek.name.clone(),
        current: leek.loadout.clone(),
        proposals,
        recommended,
        notes,
        fights: eval.fights() - start,
    }))
}
