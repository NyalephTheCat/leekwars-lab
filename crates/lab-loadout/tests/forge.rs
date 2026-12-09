//! The forge model on the public game data fixture: attempts (limits, families, capacity,
//! dose, habs), synthetic preview responses, the fitted odds model, expected values and the
//! sequenced plan.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use lab_loadout::alter::Rules;
use lab_loadout::forge::{
    self, Attempt, ForgeLeek, ForgeParams, ForgeSetup, Odds, OddsModel, OddsSource, Preview,
    Recipe, Refusal, TryValue, Valuation,
};
use lab_loadout::loadout::ComponentSlot;
use lab_loadout::{Items, Loadout};
use leekwars_data::Stat;
use serde_json::json;

const MOTHERBOARD2: i32 = 381; // electronic, capacity 243, item level 106
const OBSIDIAN_PLATE: i32 = 296; // physical, capacity 195
const SUPERCAPACITOR: i32 = 25; // booster, life (alteration id)
const SUPERCAPACITOR_ITEM: i32 = 554;
const VITAMIN_D: i32 = 1; // vitamin, life
const VITAMIN_D_ITEM: i32 = 530;
const VITAMIN_PP: i32 = 9; // vitamin, TP
const CLOCK: i32 = 33; // booster, TP
const INCONEL_ITEM: i32 = 546; // alloy, resistance
const CORE3: i32 = 292; // frequency and cores: no life
const THOKOZANI: i32 = 312; // six main stats: no life
const RECOVERY_CORE: i32 = 406; // three slots

fn items() -> Items {
    Items::load(Path::new("tests/fixtures/game-data.json")).unwrap()
}

fn recipe(r: &[(i32, u32)]) -> Recipe {
    r.iter().copied().collect()
}

fn none() -> BTreeMap<Stat, i32> {
    BTreeMap::new()
}

#[test]
fn an_attempt_has_the_servers_power_dose_and_habs() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    // One supercapacitor on a motherboard 2: +50 life (booster on electronic: full gain),
    // power 50, dose 12, 106² × (1 + 2 × 50/243) habs.
    let a = forge::attempt(
        &items,
        &rules,
        MOTHERBOARD2,
        &none(),
        &recipe(&[(SUPERCAPACITOR, 1)]),
    )
    .unwrap();
    assert_eq!(a.gains, BTreeMap::from([(Stat::Life, 50)]));
    assert!((a.power - 50.0).abs() < 1e-9);
    assert_eq!(a.dose, 12);
    assert_eq!(a.habs, 15_860);
    assert_eq!(a.items, 1);
    assert!((a.ratio_after() - 50.0 / 243.0).abs() < 1e-12);
    // Life is 60 × 1 of the base power 60 + 60 + 40 + 270 + 360 + 180.
    assert!((a.affinity - 60.0 / 970.0).abs() < 1e-12);
    // Vitamins on electronics: the low tier (2 life each), dose 20 each.
    let b = forge::attempt(
        &items,
        &rules,
        MOTHERBOARD2,
        &none(),
        &recipe(&[(VITAMIN_D, 8)]),
    )
    .unwrap();
    assert_eq!(b.gains[&Stat::Life], 16);
    assert_eq!(b.dose, 160);
    assert_eq!(b.habs, 12_716);
    // The charge before counts: an instance already carrying 16 life.
    let delta = BTreeMap::from([(Stat::Life, 16)]);
    let c = forge::attempt(
        &items,
        &rules,
        OBSIDIAN_PLATE,
        &delta,
        &recipe(&[(VITAMIN_D, 1)]),
    )
    .unwrap();
    assert!((c.charge_before - 16.0).abs() < 1e-9);
    assert!((c.charge_after - 26.0).abs() < 1e-9);
}

#[test]
fn the_forge_refuses_what_the_server_refuses() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let at = |r: &[(i32, u32)]| forge::attempt(&items, &rules, MOTHERBOARD2, &none(), &recipe(r));
    assert_eq!(at(&[]), Err(Refusal::Empty));
    assert_eq!(
        at(&[(VITAMIN_D, 9)]),
        Err(Refusal::TooMany { items: 9, max: 8 })
    );
    // A TP vitamin is a fruit's: refused on an electronic component.
    assert_eq!(
        at(&[(VITAMIN_PP, 1)]),
        Err(Refusal::WrongFamily(VITAMIN_PP))
    );
    // Five supercapacitors: 250 > 243.
    assert!(matches!(
        at(&[(SUPERCAPACITOR, 5)]),
        Err(Refusal::Overfilled { .. })
    ));
    assert_eq!(at(&[(9999, 1)]), Err(Refusal::UnknownAlteration(9999)));
    // A clock (TP booster) fits (180) and is indivisible.
    assert!(at(&[(CLOCK, 1)]).unwrap().indivisible());
}

#[test]
fn a_preview_gives_odds_and_flags_another_state() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let a = forge::attempt(
        &items,
        &rules,
        MOTHERBOARD2,
        &none(),
        &recipe(&[(SUPERCAPACITOR, 1)]),
    )
    .unwrap();
    let ok: Preview = serde_json::from_value(json!({
        "rolls": {"life": {"points": 50}}, "probability": 0.6, "fits": true,
        "overfilled": false, "dose": 12, "power": 50, "break_probability": 0.003,
        "habs_cost": 15860
    }))
    .unwrap();
    assert_eq!(ok.disagreement(&a), None);
    let o = ok.odds();
    assert_eq!(o.source, OddsSource::Preview);
    assert!((o.failure() - 0.397).abs() < 1e-12);
    // Made on an instance carrying other alterations: other habs.
    let other: Preview = serde_json::from_value(json!({
        "rolls": {"life": {"points": 50}}, "probability": 0.6, "fits": true,
        "dose": 12, "power": 50, "break_probability": 0.003, "habs_cost": 17000
    }))
    .unwrap();
    assert!(other.disagreement(&a).unwrap().contains("habs"));
}

#[test]
fn the_model_follows_the_window_and_the_affinity() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let m = OddsModel::default();
    let at =
        |c: i32, r: &[(i32, u32)]| forge::attempt(&items, &rules, c, &none(), &recipe(r)).unwrap();
    // One supercapacitor on a motherboard 2 (the server says 0.642 / 0.003).
    let o = m
        .predict(&at(MOTHERBOARD2, &[(SUPERCAPACITOR, 1)]))
        .unwrap();
    assert_eq!(o.source, OddsSource::Model);
    assert!((o.success - 0.642).abs() < 0.01, "{o:?}");
    assert!(o.breakage > 0.001 && o.breakage < 0.006, "{o:?}");
    // Beyond 25 % of the capacity only a preview can tell (metabolism).
    assert!(
        m.predict(&at(MOTHERBOARD2, &[(SUPERCAPACITOR, 2)]))
            .is_none()
    );
    // Indivisible stats and several stats: preview only.
    assert!(m.predict(&at(MOTHERBOARD2, &[(CLOCK, 1)])).is_none());
    assert!(
        m.predict(&at(MOTHERBOARD2, &[(SUPERCAPACITOR, 1), (17, 1)]))
            .is_none()
    );
    // A stat the component is made of is easier: life on an obsidian plate (300 of its
    // base) beats life on a motherboard 2 at the same share of the capacity.
    let plate = m.predict(&at(OBSIDIAN_PLATE, &[(VITAMIN_D, 2)])).unwrap();
    let board = m.predict(&at(MOTHERBOARD2, &[(13, 2)])).unwrap();
    assert!(plate.success > board.success + 0.1);
    assert!(plate.breakage < board.breakage);
    for x in [plate, board] {
        assert!(x.success <= m.cap && x.success > 0.0);
    }
}

#[test]
fn a_try_is_valued_with_its_break_and_its_cost() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let a = forge::attempt(
        &items,
        &rules,
        MOTHERBOARD2,
        &none(),
        &recipe(&[(SUPERCAPACITOR, 1)]),
    )
    .unwrap();
    let per_point = |s: Stat| if s == Stat::Life { 0.1 } else { 0.0 };
    let item_elo = |_: i32| 0.5;
    let v = Valuation {
        per_point: &per_point,
        habs_per_elo: 15_860.0,
        item_elo: &item_elo,
        break_charge: 1.0,
    };
    // The instance's stats: only life is valued; a break takes 50 charge spread over all
    // its stats by charge, of which life holds 60 / 970.
    let stats: BTreeMap<Stat, i32> = items
        .component_stats(MOTHERBOARD2)
        .iter()
        .copied()
        .collect();
    let odds = Odds {
        success: 0.6,
        breakage: 0.01,
        source: OddsSource::Preview,
    };
    let tv = forge::try_value(&a, &odds, &stats, &rules, &v);
    assert!((tv.gain - 5.0).abs() < 1e-9);
    assert!((tv.break_loss - 50.0 * 60.0 / 970.0 * 0.1).abs() < 1e-9);
    assert!((tv.cost - 1.5).abs() < 1e-9);
    assert!((tv.expected - (0.6 * 5.0 - 0.01 * tv.break_loss - 1.5)).abs() < 1e-9);
    // Three tries at most, stopping at a success or a break.
    let r = forge::repeat(&odds, &tv, 3);
    let f: f64 = 0.39;
    let tries = 1.0 + f + f * f;
    assert!((r.tries - tries).abs() < 1e-12);
    assert!((r.success - 0.6 * tries).abs() < 1e-12);
    assert!((r.breakage - 0.01 * tries).abs() < 1e-12);
    let one = forge::repeat(&odds, &TryValue { cost: 0.0, ..tv }, 1);
    assert!((one.expected - (0.6 * 5.0 - 0.01 * tv.break_loss)).abs() < 1e-12);
}

#[test]
fn candidates_use_owned_items_one_stat_at_a_time() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let owned = BTreeMap::from([
        (SUPERCAPACITOR_ITEM, 3),
        (VITAMIN_D_ITEM, 2),
        (INCONEL_ITEM, 1),
    ]);
    let c = forge::candidates(
        &items,
        &rules,
        MOTHERBOARD2,
        &none(),
        &owned,
        &BTreeSet::new(),
    );
    assert!(!c.is_empty());
    for a in &c {
        assert_eq!(a.gains.len(), 1);
        assert!(a.charge_after <= a.capacity);
        assert!(a.items <= 8);
    }
    // Life: 2, 4, 50, 52, 54, 100, 102, 104, 150, 152, 154 (four supercapacitors never: 3
    // owned); resistance: 3.
    let life: Vec<i32> = c
        .iter()
        .filter_map(|a| a.gains.get(&Stat::Life).copied())
        .collect();
    assert_eq!(life, vec![2, 4, 50, 52, 54, 100, 102, 104, 150, 152, 154]);
    assert!(c.iter().any(|a| a.gains.get(&Stat::Resistance) == Some(&3)));
}

fn leek(components: &[(i32, &[(Stat, i32)])]) -> Loadout {
    Loadout {
        name: "test".into(),
        level: 301,
        components: components
            .iter()
            .map(|(item, d)| ComponentSlot {
                item: *item,
                delta: d.iter().copied().collect(),
            })
            .collect(),
        ..Loadout::default()
    }
}

#[test]
fn the_plan_proposes_previewed_safe_attempts_in_order() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let model = OddsModel::default();
    let l = leek(&[(MOTHERBOARD2, &[]), (OBSIDIAN_PLATE, &[(Stat::Life, 16)])]);
    let per_point = |s: Stat| match s {
        Stat::Life => 0.1,
        Stat::Resistance => 0.3,
        _ => 0.0,
    };
    let leeks = [ForgeLeek {
        name: "a".into(),
        loadout: &l,
        per_point: &per_point,
    }];
    let owned = BTreeMap::from([(SUPERCAPACITOR_ITEM, 4), (INCONEL_ITEM, 2)]);
    // Synthetic previews of the worn state: the motherboard's supercapacitor is good, the
    // plate's inconel (resistance, physical: 12 points) breaks too often.
    let previews = |leek: &str, slot: usize, a: &Attempt| -> Option<Odds> {
        assert_eq!(leek, "a");
        let one = |p: f64, b: f64| Odds {
            success: p,
            breakage: b,
            source: OddsSource::Preview,
        };
        match (slot, a.recipe.iter().next().map(|(k, v)| (*k, *v))) {
            (0, Some((SUPERCAPACITOR, 1))) => Some(one(0.64, 0.003)),
            (1, Some((17, 1))) => Some(one(0.7, 0.05)),
            _ => None,
        }
    };
    let no_cost = |_: i32| 0.0;
    let setup = ForgeSetup {
        items: &items,
        rules: &rules,
        model: &model,
        habs_per_elo: 1e9,
        item_elo: &no_cost,
        break_charge: 1.0,
        params: ForgeParams::default(),
    };
    let p = forge::plan_forge(&setup, &leeks, &owned, &previews);
    // First: the previewed supercapacitor, three tries reserved; then, from the state after
    // its success, a model-priced follow-up to preview first.
    assert!(!p.attempts.is_empty());
    let first = &p.attempts[0];
    assert_eq!((first.order, first.slot, first.step), (1, 0, 1));
    assert_eq!(first.attempt.recipe, recipe(&[(SUPERCAPACITOR, 1)]));
    assert_eq!(first.odds.source, OddsSource::Preview);
    assert!(!first.preview_first);
    assert_eq!(first.tries, 3);
    for a in &p.attempts[1..] {
        assert_eq!(a.slot, 0);
        assert_eq!(a.step, 2);
        assert!(a.preview_first);
        assert_eq!(a.odds.source, OddsSource::Model);
        assert!(a.reach < 1.0 && a.reach > 0.9);
        assert!(a.attempt.charge_before >= 50.0);
    }
    for a in &p.attempts {
        assert!(a.odds.breakage <= 0.02);
        assert!(a.value.expected > 0.0);
    }
    // Never more items than owned.
    for (id, n) in &p.items_reserved {
        assert!(n <= &owned[id]);
    }
    // The plate: its only preview breaks too often; the rest has no preview.
    let plate = p.rejected.iter().find(|r| r.slot == 1).unwrap();
    assert!(
        plate.reason.contains("break") || plate.reason.contains("no preview"),
        "{plate:?}"
    );
    assert!(p.attempts.iter().all(|a| a.slot != 1));
    assert!(p.expected_elo["a"] > 0.0);
}

#[test]
fn repairing_a_negative_base_stat_gets_the_highest_odds() {
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let m = OddsModel::default();
    const NUCLEAR_CORE: i32 = 301; // life −200
    let at = |d: &BTreeMap<Stat, i32>, r: &[(i32, u32)]| {
        forge::attempt(&items, &rules, NUCLEAR_CORE, d, &recipe(r)).unwrap()
    };
    let a = at(&none(), &[(SUPERCAPACITOR, 1)]);
    assert!(a.repair);
    let o = m.predict(&a).unwrap();
    assert!((o.success - m.cap).abs() < 1e-12);
    assert!(o.breakage < 0.001);
    // Past 0 it is no longer a repair.
    let d = BTreeMap::from([(Stat::Life, 190)]);
    assert!(!at(&d, &[(VITAMIN_D, 8)]).repair);
    assert!(!at(&none(), &[(17, 1)]).repair);
}

#[test]
fn a_leek_creates_each_exception_stat_on_one_component_only() {
    // 2026-12-09: `component/alter` answered 409 `duplicate_exception_stat` (carac life,
    // nothing spent) for +life on a thokozani of three leeks whose core 3 already carried
    // created life; the same leeks had added life to an SSD, a gyroscope and an obsidian
    // plate (life in their templates) after the core 3 without refusal.
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let l = leek(&[
        (CORE3, &[(Stat::Life, 56)]),
        (THOKOZANI, &[]),
        (OBSIDIAN_PLATE, &[]),
    ]);
    assert_eq!(
        Loadout::exception_stats(&l.components[0], &items),
        vec![Stat::Life]
    );
    let blocked = forge::blocked_stats(&items, &l.components, 1);
    assert_eq!(blocked, BTreeSet::from([Stat::Life]));
    let life = forge::attempt(
        &items,
        &rules,
        THOKOZANI,
        &none(),
        &recipe(&[(VITAMIN_D, 1)]),
    )
    .unwrap();
    assert_eq!(
        forge::check_exception(&items, &life, &blocked),
        Err(Refusal::DuplicateException { stat: Stat::Life })
    );
    // Life is in the plate's template: not an exception there.
    let plate = forge::attempt(
        &items,
        &rules,
        OBSIDIAN_PLATE,
        &none(),
        &recipe(&[(VITAMIN_D, 1)]),
    )
    .unwrap();
    let plate_blocked = forge::blocked_stats(&items, &l.components, 2);
    assert!(forge::check_exception(&items, &plate, &plate_blocked).is_ok());
    // The candidates of the thokozani never add life; the core 3 itself may add more.
    let owned = BTreeMap::from([(VITAMIN_D_ITEM, 4), (INCONEL_ITEM, 2)]);
    let c = forge::candidates(&items, &rules, THOKOZANI, &none(), &owned, &blocked);
    assert!(!c.is_empty());
    assert!(c.iter().all(|a| !a.gains.contains_key(&Stat::Life)));
    let own = forge::blocked_stats(&items, &l.components, 0);
    let c = forge::candidates(&items, &rules, CORE3, &l.components[0].delta, &owned, &own);
    assert!(c.iter().any(|a| a.gains.contains_key(&Stat::Life)));
    // The validator refuses two components creating the same stat.
    let both = leek(&[
        (CORE3, &[(Stat::Life, 56)]),
        (THOKOZANI, &[(Stat::Life, 3)]),
    ]);
    assert_eq!(
        both.duplicate_exception_stats(&items),
        BTreeMap::from([(Stat::Life, vec![0, 1])])
    );
    let v = lab_loadout::validate(&both, &items, &lab_loadout::Policy::default());
    assert!(
        v.errors()
            .any(|e| e.to_string().contains("duplicate_exception_stat")),
        "{:?}",
        v.issues
    );
}

#[test]
fn the_plan_reserves_an_exception_stat_for_one_component() {
    // Two fresh components without life in their templates: life may go on one of them, and
    // a previewed life attempt on the other is rejected for the exception rule.
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let model = OddsModel::default();
    let l = leek(&[(CORE3, &[]), (THOKOZANI, &[])]);
    let per_point = |s: Stat| if s == Stat::Life { 0.1 } else { 0.0 };
    let leeks = [ForgeLeek {
        name: "a".into(),
        loadout: &l,
        per_point: &per_point,
    }];
    let owned = BTreeMap::from([(VITAMIN_D_ITEM, 16)]);
    let previews = |_: &str, _: usize, a: &Attempt| -> Option<Odds> {
        (a.gains.contains_key(&Stat::Life)).then_some(Odds {
            success: 0.6,
            breakage: 0.003,
            source: OddsSource::Preview,
        })
    };
    let no_cost = |_: i32| 0.0;
    let setup = ForgeSetup {
        items: &items,
        rules: &rules,
        model: &model,
        habs_per_elo: 1e9,
        item_elo: &no_cost,
        break_charge: 1.0,
        params: ForgeParams::default(),
    };
    let p = forge::plan_forge(&setup, &leeks, &owned, &previews);
    let slots: BTreeSet<usize> = p.attempts.iter().map(|a| a.slot).collect();
    assert_eq!(slots.len(), 1, "{:?}", p.attempts);
    let other = 1 - *slots.iter().next().unwrap();
    let r = p.rejected.iter().find(|r| r.slot == other).unwrap();
    assert!(r.reason.contains("already creates"), "{r:?}");
}

#[test]
fn components_past_the_slots_are_never_altered() {
    // A recovery core takes 3 slots and five pieces the 5 others: the thokozani, past the 8
    // slots, gives nothing and the planner leaves it alone.
    let items = items();
    let rules = Rules::of(&items).unwrap();
    let model = OddsModel::default();
    let l = leek(&[
        (RECOVERY_CORE, &[]),
        (MOTHERBOARD2, &[]),
        (CORE3, &[]),
        (OBSIDIAN_PLATE, &[]),
        (321, &[]),
        (313, &[]),
        (THOKOZANI, &[]),
    ]);
    assert_eq!(
        l.active_components(&items),
        vec![true, true, true, true, true, true, false]
    );
    let per_point = |_: Stat| 0.1;
    let leeks = [ForgeLeek {
        name: "a".into(),
        loadout: &l,
        per_point: &per_point,
    }];
    let owned = BTreeMap::from([(VITAMIN_D_ITEM, 16), (INCONEL_ITEM, 4)]);
    let previews = |_: &str, _: usize, _: &Attempt| -> Option<Odds> {
        Some(Odds {
            success: 0.6,
            breakage: 0.003,
            source: OddsSource::Preview,
        })
    };
    let no_cost = |_: i32| 0.0;
    let setup = ForgeSetup {
        items: &items,
        rules: &rules,
        model: &model,
        habs_per_elo: 1e9,
        item_elo: &no_cost,
        break_charge: 1.0,
        params: ForgeParams::default(),
    };
    let p = forge::plan_forge(&setup, &leeks, &owned, &previews);
    assert!(!p.attempts.is_empty());
    assert!(p.attempts.iter().all(|a| a.slot != 6));
}
