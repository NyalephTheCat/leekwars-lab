//! Availability (stock, crafting, purchases, singletons, restat potions), account checks and
//! damage profiles on the public game data fixture. The fixture is trimmed (no resources,
//! scheme items or potions), so the tests add a few synthetic catalogue entries: a scheme
//! item for the `core` scheme (scheme 1), its four resources, and the restat potion.

use std::collections::BTreeMap;
use std::path::Path;

use lab_loadout::avail::{
    self, Budget, Inventory, LeekChange, Listing, Prices, RESTAT_POTION, Source,
};
use lab_loadout::plan::{
    self, Freedom, Profile, ProfileOptions, difference_elo, pool_elo, profile_build,
};
use lab_loadout::{Items, Kind, Loadout, Policy, validate};
use leekwars_data::Stat;
use serde_json::{Value, json};

const PISTOL: i32 = 37;
const M_LASER: i32 = 47;
const ILLICIT_GL: i32 = 116; // forgotten weapon, singleton
const CORE: i32 = 290; // component, crafted by scheme 1, not sold
const SCHEME_CORE: i32 = 325;
const RESOURCES: [(i32, u32); 4] = [(215, 1), (193, 12), (233, 6), (203, 3)];

fn item(id: i32, name: &str, kind: u8, price: Option<u32>, market: bool, params: &str) -> Value {
    json!({
        "buyable": price.is_some(), "buyable_crystals": id == RESTAT_POTION,
        "crystals": if id == RESTAT_POTION { 10 } else { 0 }, "id": id, "level": 1,
        "market": market, "name": name, "params": params, "price": price, "public": true,
        "rarity": 0, "sellable": true, "singleton": false, "trophy": null, "type": kind,
    })
}

fn items() -> Items {
    let text = std::fs::read_to_string(Path::new("tests/fixtures/game-data.json")).unwrap();
    let mut v: Value = serde_json::from_str(&text).unwrap();
    let table = v["data"]["items"].as_object_mut().unwrap();
    let mut add = |x: Value| {
        table.insert(x["id"].to_string(), x);
    };
    add(item(SCHEME_CORE, "scheme_core", 9, None, false, "1"));
    for (id, _) in RESOURCES {
        add(item(id, &format!("resource_{id}"), 7, Some(100), false, ""));
    }
    add(item(
        RESTAT_POTION,
        "potion_restat",
        3,
        Some(500_000),
        true,
        "1",
    ));
    Items::from_json(v.to_string().as_bytes()).unwrap()
}

fn inventory(habs: u64, crystals: u64, items: &[(i32, u32)]) -> Inventory {
    Inventory {
        habs,
        crystals,
        items: items.iter().copied().collect(),
    }
}

fn leek(level: u16, weapons: &[i32]) -> Loadout {
    Loadout {
        name: "l".into(),
        level,
        capital: BTreeMap::from([(Stat::Strength, 100), (Stat::Life, 50)]),
        weapons: weapons.to_vec(),
        ..Loadout::default()
    }
}

#[test]
fn owned_copies_come_first_then_the_cheapest_purchase() {
    let items = items();
    let prices = Prices::default();
    let inv = inventory(1_000, 0, &[(PISTOL, 1)]);
    let mut b = Budget::new(&inv);
    assert_eq!(b.acquire(&items, PISTOL, &prices), Ok(Source::Owned));
    // The second copy is bought (900 habs), the third is not affordable.
    assert_eq!(
        b.acquire(&items, PISTOL, &prices),
        Ok(Source::Habs { price: 900 })
    );
    assert!(b.acquire(&items, PISTOL, &prices).is_err());
    assert_eq!(b.habs_spent(&inv), 900);
    assert_eq!(b.steps.len(), 1);
}

#[test]
fn components_are_crafted_from_owned_resources_not_bought() {
    let items = items();
    let prices = Prices::default();
    // Not sold on the market: without the scheme, a core cannot be had.
    let mut b = Budget::new(&inventory(10_000_000, 0, &[]));
    assert!(b.acquire(&items, CORE, &prices).is_err());
    // Scheme and resources owned: crafted for free, resources consumed, scheme kept.
    let mut stock = vec![(SCHEME_CORE, 1)];
    stock.extend(RESOURCES);
    let inv = inventory(0, 0, &stock);
    let mut b = Budget::new(&inv);
    assert_eq!(
        b.acquire(&items, CORE, &prices),
        Ok(Source::Crafted { scheme: 1 })
    );
    assert_eq!(b.items[&SCHEME_CORE], 1);
    assert_eq!(b.items[&193], 0);
    // A second core needs another set of resources, which are not sold.
    assert!(b.acquire(&items, CORE, &prices).is_err());
    assert_eq!(avail::summarise(&b.steps).len(), 1);
}

#[test]
fn a_market_listing_overrides_the_catalogue_flags() {
    let items = items();
    let listing = BTreeMap::from([(
        CORE,
        Listing {
            habs: Some(5_000),
            crystals: None,
        },
    )]);
    let prices = Prices {
        listing: Some(listing),
        ..Prices::default()
    };
    let mut b = Budget::new(&inventory(10_000, 0, &[]));
    assert_eq!(
        b.acquire(&items, CORE, &prices),
        Ok(Source::Habs { price: 5_000 })
    );
    // Items missing from the listing are not sold.
    assert!(b.acquire(&items, PISTOL, &prices).is_err());
}

#[test]
fn singletons_are_held_once_per_farmer() {
    let items = items();
    let prices = Prices::default();
    let inv = inventory(10_000_000, 0, &[]);
    let mut b = Budget::new(&inv);
    assert_eq!(
        b.acquire(&items, ILLICIT_GL, &prices),
        Ok(Source::Habs { price: 503_650 })
    );
    let again = b.acquire(&items, ILLICIT_GL, &prices).unwrap_err();
    assert!(again.contains("singleton"), "{again}");
}

#[test]
fn restat_potions_are_paid_with_the_cheaper_currency() {
    let items = items();
    let prices = Prices::default();
    // 10 crystals are worth 500 000 habs at the default rate: the tie goes to the first
    // option found (habs); with no habs, crystals pay.
    let mut b = Budget::new(&inventory(0, 25, &[]));
    assert_eq!(
        b.acquire(&items, RESTAT_POTION, &prices),
        Ok(Source::Crystals { price: 10 })
    );
    let cheap_crystals = Prices {
        habs_per_crystal: 1_000,
        ..Prices::default()
    };
    let mut b = Budget::new(&inventory(1_000_000, 25, &[]));
    assert_eq!(
        b.acquire(&items, RESTAT_POTION, &cheap_crystals),
        Ok(Source::Crystals { price: 10 })
    );
}

#[test]
fn an_account_check_counts_copies_across_leeks_and_shares_one_budget() {
    let items = items();
    let prices = Prices::default();
    let a = leek(301, &[M_LASER]);
    let b = leek(301, &[PISTOL]);
    // Nothing changes: feasible and free.
    let same = [
        LeekChange {
            name: "a".into(),
            current: a.clone(),
            target: a.clone(),
        },
        LeekChange {
            name: "b".into(),
            current: b.clone(),
            target: b.clone(),
        },
    ];
    let check = avail::check_account(&items, &inventory(0, 0, &[]), &same, &prices);
    assert!(check.feasible, "{:?}", check.problems);
    assert_eq!(check.habs, 0);
    // Both wear the M-Laser: one copy is owned (worn by a), the second must be bought.
    let both = [
        same[0].clone(),
        LeekChange {
            name: "b".into(),
            current: b.clone(),
            target: leek(301, &[M_LASER]),
        },
    ];
    let check = avail::check_account(&items, &inventory(700_000, 0, &[]), &both, &prices);
    assert!(check.feasible, "{:?}", check.problems);
    assert_eq!(check.habs, 690_000);
    assert_eq!(check.shortfall, BTreeMap::from([(M_LASER, 1)]));
    // The same with too few habs is refused.
    let check = avail::check_account(&items, &inventory(100_000, 0, &[]), &both, &prices);
    assert!(!check.feasible);
    // A forgotten weapon (a singleton) on two leeks never is.
    let twice = [
        LeekChange {
            name: "a".into(),
            current: leek(301, &[ILLICIT_GL]),
            target: leek(301, &[ILLICIT_GL]),
        },
        LeekChange {
            name: "b".into(),
            current: b.clone(),
            target: leek(301, &[ILLICIT_GL]),
        },
    ];
    let check = avail::check_account(&items, &inventory(10_000_000, 0, &[]), &twice, &prices);
    assert!(!check.feasible);
    assert!(
        check.problems.iter().any(|p| p.contains("singleton")),
        "{:?}",
        check.problems
    );
}

#[test]
fn taking_capital_back_needs_a_restat_potion() {
    let items = items();
    let prices = Prices::default();
    let now = leek(200, &[PISTOL]);
    let mut moved = now.clone();
    moved.capital = BTreeMap::from([(Stat::Magic, 100), (Stat::Life, 50)]);
    let change = [LeekChange {
        name: "a".into(),
        current: now.clone(),
        target: moved,
    }];
    assert!(change[0].needs_restat());
    let poor = avail::check_account(&items, &inventory(0, 0, &[]), &change, &prices);
    assert!(!poor.feasible);
    assert_eq!(poor.restats, vec!["a".to_owned()]);
    let owned = avail::check_account(
        &items,
        &inventory(0, 0, &[(RESTAT_POTION, 1)]),
        &change,
        &prices,
    );
    assert!(owned.feasible, "{:?}", owned.problems);
    assert_eq!(owned.habs, 0);
    let bought = avail::check_account(&items, &inventory(600_000, 0, &[]), &change, &prices);
    assert!(bought.feasible);
    assert_eq!(bought.habs, 500_000);
    // Spending unspent capital only adds: no potion.
    let mut more = now.clone();
    more.capital.insert(Stat::Strength, 150);
    assert!(
        !LeekChange {
            name: "a".into(),
            current: now,
            target: more
        }
        .needs_restat()
    );
}

#[test]
fn profile_builds_move_damage_capital_and_items() {
    let items = items();
    let mut now = leek(150, &[PISTOL, M_LASER]);
    now.weapons = vec![45, 42]; // magnum, laser: strength damage
    now.capital = BTreeMap::from([(Stat::Strength, 200), (Stat::Tp, 65), (Stat::Life, 50)]);
    let freedom = Freedom {
        restat: true,
        items: true,
        weapons: items.available(Kind::Weapon, 150, true),
        chips: items.available(Kind::Chip, 150, true),
        components: Vec::new(),
    };
    let unspent = plan::unspent(&now);
    assert!(unspent > 0);
    let magic = profile_build(
        &now,
        &items,
        &freedom,
        Profile::Magic,
        ProfileOptions {
            restat: true,
            items: true,
            unspent_to: None,
        },
    );
    assert_eq!(magic.capital.get(&Stat::Strength), None);
    assert!(magic.capital[&Stat::Magic] > 200);
    assert_eq!(magic.capital[&Stat::Tp], 65);
    assert_eq!(Profile::of(&magic, &items), Profile::Magic);
    // Its first weapon poisons.
    assert!(plan::damage_stats(&items, Kind::Weapon, magic.weapons[0]).contains(&Stat::Magic));
    assert!(
        validate(
            &magic,
            &items,
            &Policy {
                obtainable_only: true
            }
        )
        .is_valid()
    );
    // Without a restat only the unspent capital moves.
    let keep = profile_build(
        &now,
        &items,
        &freedom,
        Profile::Strength,
        ProfileOptions {
            restat: false,
            items: false,
            unspent_to: Some(Stat::Life),
        },
    );
    assert_eq!(keep.capital[&Stat::Strength], 200);
    assert_eq!(keep.weapons, now.weapons);
    assert_eq!(plan::unspent(&keep), 0);
}

#[test]
fn pool_elo_inverts_the_difference_scale() {
    for elo in [-100.0, -20.0, 0.0, 20.0, 150.0] {
        let d = difference_elo(elo);
        let m = lab_arena::stats::score_from_elo(d);
        assert!((pool_elo(m) - elo).abs() < 1e-6, "{elo}");
    }
    assert!(difference_elo(20.0) > 9.0 && difference_elo(20.0) < 11.0);
}

#[test]
fn the_pool_test_decides_on_a_clearly_better_sample() {
    use lab_arena::stats::{Pentanomial, Sprt};
    // At 100 observations the bound is not reached yet (the log-likelihood ratio grows by at
    // most ~0.03 an observation between H0 and an H1 this close); at 200 it is.
    let small = Pentanomial([0, 1, 50, 9, 40]);
    let p = Pentanomial([0, 2, 100, 18, 80]);
    let sprt = Sprt {
        elo0: difference_elo(0.0),
        elo1: difference_elo(20.0),
        alpha: 0.05,
        beta: 0.05,
    };
    assert!(sprt.llr(&small) < sprt.bounds().1);
    let llr = sprt.llr(&p);
    assert!(
        llr > sprt.bounds().1,
        "llr {llr} bounds {:?}",
        sprt.bounds()
    );
}

#[test]
fn alterations_follow_families_gains_and_capacity() {
    use lab_loadout::alter::{Rules, plan_alterations};
    use lab_loadout::loadout::ComponentSlot;
    let items = items();
    let rules = Rules::of(&items).unwrap();
    // A vitamin (family 1) on a fruit (family 1): the full gain; strength 12 points.
    assert_eq!(rules.points(Stat::Strength, 1, 1), Some(12));
    // An alloy (family 2) on an electronic component: efficiency 0.2, the middle tier; on a
    // fruit: 0.04, the low tier.
    assert_eq!(rules.points(Stat::Strength, 2, 3), Some(3));
    assert_eq!(rules.points(Stat::Strength, 2, 1), Some(1));
    // TP only on the matching family.
    assert_eq!(rules.points(Stat::Tp, 1, 1), Some(1));
    assert_eq!(rules.points(Stat::Tp, 2, 1), None);
    // Charge: strength weighs 3 a point, a deficit a quarter.
    let delta = BTreeMap::from([(Stat::Strength, 12), (Stat::Life, -40)]);
    assert!((rules.charge(&delta) - (36.0 - 10.0)).abs() < 1e-9);
    // An apple (capacity 55) takes one strength vitamin (36), not two (72).
    let mut l = leek(100, &[PISTOL]);
    l.components = vec![ComponentSlot {
        item: 321,
        delta: BTreeMap::new(),
    }];
    let vitamin_b2 = 531;
    let mut owned = BTreeMap::from([(vitamin_b2, 5)]);
    let value = |s: Stat| if s == Stat::Strength { 1.0 } else { 0.0 };
    let p = plan_alterations(&l, &items, &rules, &mut owned, value);
    assert_eq!(owned[&vitamin_b2], 4);
    assert_eq!(p.loadout.components[0].delta[&Stat::Strength], 12);
    assert_eq!(p.attempts, 1);
    // One attempt on an apple (item level 5): 5² × (1 + 2 × 36/55), rounded.
    assert_eq!(items.item(321).unwrap().level, 5);
    assert_eq!(p.habs, 58);
    assert_eq!(p.applications.len(), 1);
}

#[test]
fn an_owned_admin_restat_potion_is_used_first() {
    use lab_loadout::avail::RESTAT_ADMIN_POTION;
    let items = items();
    let now = leek(200, &[PISTOL]);
    let mut moved = now.clone();
    moved.capital = BTreeMap::from([(Stat::Magic, 100), (Stat::Life, 50)]);
    let change = [LeekChange {
        name: "a".into(),
        current: now,
        target: moved,
    }];
    let inv = inventory(0, 0, &[(RESTAT_ADMIN_POTION, 1), (RESTAT_POTION, 1)]);
    let check = avail::check_account(&items, &inv, &change, &Prices::default());
    assert!(check.feasible);
    assert_eq!(check.steps.len(), 1);
    assert_eq!(check.steps[0].item, RESTAT_ADMIN_POTION);
}

#[test]
fn opponent_sides_are_real_compositions_near_our_mean_level() {
    use lab_arena::suite::{Build, FightKind, Pairing, Suite};
    use lab_loadout::plan::opponent_sides;
    let b = |level: i32| Build {
        level,
        ..Build::default()
    };
    let mut suite = Suite {
        format: 1,
        name: "t".into(),
        description: String::new(),
        fight_type: FightKind::Farmer,
        context: "garden".into(),
        team_size: 2,
        players: None,
        max_turns: 64,
        seed: 1,
        pairing: Pairing::NearLevel,
        level_gap: 10,
        data: None,
        builds: vec![b(100), b(104), b(200), b(196), b(50)],
        provenance: None,
        compositions: vec![vec![0, 1], vec![2, 3], vec![4]],
        chests: None,
    };
    // Our side at levels 98 and 106 (mean 102): the 100/104 composition only.
    let o = opponent_sides(&suite, &[98, 106], 10, 50, 3);
    assert_eq!(o.len(), 1);
    assert_eq!(
        o[0].iter().map(|x| x.level).collect::<Vec<_>>(),
        vec![100, 104]
    );
    // Nothing within the gap: the nearest composition(s).
    let o = opponent_sides(&suite, &[140, 140], 10, 50, 3);
    assert_eq!(o.len(), 1);
    assert_eq!(o[0][0].level, 100);
    // Without compositions: synthetic sides, one near-level build per leek of ours.
    suite.compositions.clear();
    let o = opponent_sides(&suite, &[100, 200], 10, 40, 3);
    assert_eq!(o.len(), 40);
    for side in &o {
        assert!((side[0].level - 100).abs() <= 10);
        assert!((side[1].level - 200).abs() <= 10);
    }
    assert_eq!(o, opponent_sides(&suite, &[100, 200], 10, 40, 3));
}
