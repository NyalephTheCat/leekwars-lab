//! Re-optimising one leek after a level-up, on the public fixtures: the candidates by tier
//! (no fight) and a screening-and-validation run without a ledger (interpreter, a tiny AI, the
//! public duel suite as opponents, a farmer setting with one ally).

use std::collections::BTreeMap;
use std::path::Path;

use lab_arena::suite::{Build, FightKind};
use lab_arena::{GameData, Mode, SuiteFile};
use lab_loadout::avail::{Inventory, Prices};
use lab_loadout::eval::{Evaluator, ai_from_source, default_settings};
use lab_loadout::plan::unspent;
use lab_loadout::reoptimize::{
    AccountState, FightSetting, LeekState, ReoptimizeOptions, Tier, candidates, reoptimize_leek,
};
use lab_loadout::{Items, Loadout, Policy, validate};
use leekwars_batch::Cancel;
use leekwars_data::Stat;

const DATA: &str = "tests/fixtures/game-data.json";
const PISTOL: i32 = 37;
const MACHINE_GUN: i32 = 38;
const M_LASER: i32 = 47;

const AI: &str = r#"
var e = getNearestEnemy();
var ws = getWeapons();
if (count(ws) > 0) { setWeapon(ws[0]); }
moveToward(e);
while (useWeapon(e) == USE_SUCCESS) {}
"#;

fn items() -> Items {
    Items::load(Path::new(DATA)).unwrap()
}

/// A level-301 leek that just levelled up: 180 capital unspent, one weapon.
fn leveled() -> LeekState {
    LeekState {
        name: "Leek".into(),
        loadout: Loadout {
            name: "worn".into(),
            level: 301,
            capital: BTreeMap::from([
                (Stat::Life, 400),
                (Stat::Strength, 700),
                (Stat::Tp, 380),
                (Stat::Mp, 120),
            ]),
            weapons: vec![PISTOL],
            ..Loadout::default()
        },
    }
}

fn account(habs: u64) -> AccountState {
    AccountState {
        // A free machine gun; the m_laser is on the market only.
        inventory: Inventory {
            habs,
            crystals: 0,
            items: BTreeMap::from([(MACHINE_GUN, 1)]),
        },
        others: Vec::new(),
        prices: Prices {
            habs_per_crystal: 50_000,
            craft: true,
            buy: true,
            listing: None,
        },
    }
}

#[test]
fn the_default_spends_the_new_capital_on_owned_items_only() {
    let items = items();
    let leek = leveled();
    assert_eq!(unspent(&leek.loadout), 180);
    assert!(validate(&leek.loadout, &items, &Policy::default()).is_valid());
    let options = ReoptimizeOptions {
        destinations: vec![Stat::Life, Stat::Strength, Stat::Tp],
        ..ReoptimizeOptions::default()
    };
    let mut notes = Vec::new();
    let c = candidates(&items, &leek, &account(10_000_000), &options, &mut notes);
    assert!(!c.is_empty(), "{notes:?}");
    for x in &c {
        assert_eq!(x.tier, Tier::Spend);
        assert!(!x.restat && x.steps.is_empty() && x.habs == 0 && x.crystals == 0);
        assert!(validate(&x.loadout, &items, &Policy::default()).is_valid());
        // The capital never goes down; the new capital is spent (up to a step's price).
        for (s, v) in &leek.loadout.capital {
            assert!(x.loadout.capital.get(s).copied().unwrap_or(0) >= *v);
        }
        assert!(unspent(&x.loadout) < 180);
        // Never an item the account does not own.
        assert!(!x.loadout.weapons.contains(&M_LASER));
    }
    // Items kept: the capital alone, one candidate per destination that buys something.
    assert!(
        c.iter()
            .any(|x| x.label == "spend:life" && x.loadout.weapons == vec![PISTOL])
    );
    // Items re-picked: the owned machine gun joins.
    assert!(c.iter().any(|x| x.loadout.weapons.contains(&MACHINE_GUN)));
}

#[test]
fn costlier_tiers_are_options_within_the_caps() {
    let items = items();
    let leek = leveled();
    let mut options = ReoptimizeOptions {
        destinations: vec![Stat::Strength],
        purchases: true,
        restat: true,
        ..ReoptimizeOptions::default()
    };
    let mut notes = Vec::new();
    let c = candidates(&items, &leek, &account(10_000_000), &options, &mut notes);
    assert!(c.iter().any(|x| x.tier == Tier::Purchases && x.habs > 0));
    for x in c.iter().filter(|x| x.tier == Tier::Restat) {
        assert!(x.restat);
    }
    // A cap of 0 habs leaves no purchase.
    options.habs_cap = Some(0);
    let c = candidates(&items, &leek, &account(10_000_000), &options, &mut notes);
    assert!(c.iter().all(|x| x.tier != Tier::Purchases || x.habs == 0));
    assert!(
        notes.iter().any(|n| n.contains("over the cap")),
        "{notes:?}"
    );
}

#[test]
fn a_leek_is_screened_and_validated_without_a_ledger() {
    let items = items();
    let data = GameData::load(Path::new(DATA)).unwrap();
    let ai = ai_from_source(
        "pilot",
        BTreeMap::from([("main.ls".to_owned(), AI.to_owned())]),
        "main.ls",
        4,
        false,
    )
    .unwrap();
    assert_eq!(ai.record.id, 0);
    let mut eval = Evaluator::new(
        &data.catalog,
        ai,
        &Mode::Interpreter,
        2,
        &default_settings(),
        Cancel::new(),
    )
    .unwrap();
    let suite = SuiteFile::read(Path::new("../../suites/duel-public.toml"))
        .unwrap()
        .resolve(None)
        .unwrap();
    let solo: Vec<Vec<Build>> = suite.builds.iter().map(|b| vec![b.clone()]).collect();
    let farmer: Vec<Vec<Build>> = suite
        .builds
        .chunks(2)
        .filter(|c| c.len() == 2)
        .map(<[Build]>::to_vec)
        .collect();
    let settings = [
        FightSetting {
            kind: FightKind::Solo,
            opponents: solo,
            allies: Vec::new(),
            slot: 0,
            weight: 0.3,
        },
        FightSetting {
            kind: FightKind::Farmer,
            opponents: farmer,
            allies: vec![suite.builds[0].clone()],
            slot: 1,
            weight: 0.7,
        },
    ];
    let options = ReoptimizeOptions {
        destinations: vec![Stat::Strength],
        screening_pairs: 4,
        validation_pairs: 4,
        ..ReoptimizeOptions::default()
    };
    let r = reoptimize_leek(
        &mut eval,
        &items,
        &leveled(),
        &account(0),
        &settings,
        &options,
    )
    .unwrap()
    .unwrap();
    assert!(!r.proposals.is_empty());
    assert!(r.fights > 0);
    for p in &r.proposals {
        assert_eq!(p.screening.len(), 2);
        assert_eq!(p.screening[0].kind, FightKind::Solo);
        assert_eq!(p.screening[1].kind, FightKind::Farmer);
        assert!(p.screening.iter().all(|t| t.gain.pairs == 4));
        if !p.validation.is_empty() {
            assert_eq!(p.validation.len(), 2);
        }
    }
    if let Some(i) = r.recommended {
        assert!(r.proposals[i].validated);
        assert_eq!(r.proposals[i].candidate.tier, Tier::Spend);
    }
    // Same inputs, same answer.
    let again = reoptimize_leek(
        &mut eval,
        &items,
        &leveled(),
        &account(0),
        &settings,
        &options,
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        serde_json::to_string(&again.proposals).unwrap(),
        serde_json::to_string(&r.proposals).unwrap()
    );
}
