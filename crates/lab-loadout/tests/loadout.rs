//! The model, validator, importer and generators on public fixtures: the official game data
//! (weapons, chips, components and their items, trimmed) and the leeks of the generator's
//! anonymised replay fixtures.

use std::collections::BTreeSet;
use std::path::Path;

use lab_loadout::generate::{crossover, mutate, random};
use lab_loadout::import::{self, Imported};
use lab_loadout::{
    Archetype, ComponentSlot, ItemPolicy, Items, Kind, Loadout, LoadoutFile, Policy, Rng, describe,
    validate,
};
use leekwars_data::Stat;
use serde_json::Value;

fn items() -> Items {
    Items::load(Path::new("tests/fixtures/game-data.json")).unwrap()
}

fn real_leeks(items: &Items) -> Vec<Imported> {
    let text = std::fs::read_to_string("tests/fixtures/replay-leeks.json").unwrap();
    let records: Vec<Value> = serde_json::from_str(&text).unwrap();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for r in &records {
        for imported in import::from_record(r, items) {
            let imported = imported.unwrap();
            let key = (imported.real, imported.loadout.hash());
            if seen.insert(format!("{key:?}")) {
                out.push(imported);
            }
        }
    }
    out
}

#[test]
fn real_leeks_validate() {
    let items = items();
    let leeks = real_leeks(&items);
    assert!(leeks.len() >= 50, "{} leeks", leeks.len());
    // Every leek is reproduced exactly by a valid loadout, except two whose records miss a
    // few points: one has agility +1 and 72 capital too many (magic +36 from a component
    // alteration the record does not list would explain both costs), the other life +2.
    let mut unexplained = Vec::new();
    for l in &leeks {
        assert!(import::unknown_items(&l.loadout, &items).is_empty());
        let v = validate(&l.loadout, &items, &Policy::default());
        if v.is_valid() && l.exact() {
            continue;
        }
        let errors: Vec<String> = v.errors().map(ToString::to_string).collect();
        assert!(
            errors.iter().all(|e| e.starts_with("capital:")),
            "{}: {errors:?}",
            l.source
        );
        let off: i32 = l.residual.iter().map(|(_, v)| v.abs()).sum();
        assert!(
            off <= 3,
            "{}: {}",
            l.source,
            import::describe_residual(&l.residual)
        );
        unexplained.push(&l.source);
    }
    assert!(unexplained.len() <= 2, "{unexplained:?}");
    // The build an exact import gives the arena is the real leek.
    let exact = leeks.iter().find(|l| l.exact()).unwrap();
    let b = exact.loadout.to_build(&items);
    assert_eq!(b.life, exact.real[Stat::Life]);
    assert_eq!(b.tp, exact.real[Stat::Tp]);
    assert_eq!(b.ram, exact.real[Stat::Ram]);
}

#[test]
fn leek_get_shape_imports() {
    let items = items();
    let leek = serde_json::json!({
        "id": 1, "level": 50, "total_life": 447, "total_strength": 200, "total_wisdom": 0,
        "total_agility": 0, "total_resistance": 0, "total_science": 0, "total_magic": 0,
        "total_frequency": 100, "total_cores": 1, "total_ram": 6, "total_tp": 12, "total_mp": 3,
        "weapons": [{ "id": 9, "template": 37 }], "chips": [{ "template": 8 }], "components": []
    });
    let imported = import::from_leek(&leek, &items, "leek 1").unwrap();
    assert!(imported.exact(), "{:?}", imported.residual);
    let l = &imported.loadout;
    assert_eq!(l.capital[&Stat::Strength], 100);
    assert_eq!(l.capital[&Stat::Tp], 65);
    assert_eq!(l.capital[&Stat::Life], 50);
    assert_eq!(
        (l.weapons.as_slice(), l.chips.as_slice()),
        (&[37][..], &[8][..])
    );
}

fn base(items: &Items) -> Loadout {
    let file = LoadoutFile::parse(
        r#"
        name = "test"
        level = 150
        weapons = ["pistol", "weapon_machine_gun"]
        chips = ["shock", 4]
        [capital]
        life = 100
        strength = 300
        tp = 200
        [[components]]
        item = "core"
        "#,
    )
    .unwrap();
    file.resolve(items).unwrap()
}

fn messages(l: &Loadout, items: &Items) -> Vec<String> {
    validate(l, items, &Policy::default())
        .issues
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn files_resolve_and_round_trip() {
    let items = items();
    let l = base(&items);
    assert_eq!(l.weapons, vec![37, 38]);
    assert_eq!(l.chips[0], 1);
    let back = LoadoutFile::parse(&l.to_toml())
        .unwrap()
        .resolve(&items)
        .unwrap();
    assert_eq!(back, l);
    let json = LoadoutFile::parse(&l.to_json().to_string())
        .unwrap()
        .resolve(&items)
        .unwrap();
    assert_eq!(json, l);
    let official = l.to_official(&items);
    let again = import::from_official(&official, l.level, &items).unwrap();
    assert_eq!(again.weapons, l.weapons);
    assert_eq!(again.chips, l.chips);
    assert_eq!(again.capital, l.capital);
    let err = LoadoutFile::parse("level = 1\nweapons = [\"no_such_weapon\"]")
        .unwrap()
        .resolve(&items)
        .unwrap_err()
        .to_string();
    assert!(err.contains("no weapon named `no_such_weapon`"), "{err}");
}

#[test]
fn validator_messages() {
    let items = items();
    let ok = base(&items);
    let v = validate(&ok, &items, &Policy::default());
    assert!(v.is_valid(), "{:?}", messages(&ok, &items));
    assert!(
        v.warnings()
            .any(|w| w.to_string().contains("capital left unspent"))
    );

    let mut l = ok.clone();
    l.capital.insert(Stat::Magic, 500);
    let m = messages(&l, &items);
    assert!(
        m.iter()
            .any(|x| x.contains("capital: 1100 assigned but a level-150 leek has 840 (260 over)")),
        "{m:?}"
    );

    let mut l = ok.clone();
    l.capital.insert(Stat::Tp, 220);
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.contains("tp: 220 capital assigned but only 200 buys points"))
    );

    let mut l = ok.clone();
    l.weapons = vec![37, 38, 39, 40];
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.contains("4 weapons but a level-150 leek has 3 weapon slots"))
    );

    let mut l = ok.clone();
    l.chips.push(1);
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x == "chip `shock` (#1) is equipped more than once")
    );

    let mut l = ok.clone();
    l.level = 20;
    l.capital.clear();
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.contains("weapon `machine_gun` (#38) requires level")
                || x.contains("component `core`"))
    );

    let mut l = ok.clone();
    l.chips = items.available(Kind::Chip, 150, false)[..7].to_vec();
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.starts_with("7 chips but total RAM is 6"))
    );

    let mut l = ok.clone();
    l.level = 301;
    let forgotten: Vec<i32> = items
        .all(Kind::Weapon)
        .into_iter()
        .filter(|&w| items.forgotten(w))
        .take(2)
        .collect();
    l.weapons = forgotten;
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.starts_with("2 forgotten weapons"))
    );

    let mut l = ok.clone();
    l.level = 301;
    let big: Vec<i32> = items
        .all(Kind::Component)
        .into_iter()
        .filter(|&c| items.component_slots(c) == 3)
        .collect();
    assert_eq!(big.len(), 2);
    l.components = big
        .iter()
        .chain(&items.all(Kind::Component)[..3])
        .map(|&item| ComponentSlot {
            item,
            delta: Default::default(),
        })
        .collect();
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x.starts_with("components take 9 slots, a leek has 8"))
    );

    let mut l = ok.clone();
    l.weapons.push(9999);
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x == "weapon #9999 does not exist in the game data")
    );

    let mut l = ok;
    l.level = 0;
    assert!(
        messages(&l, &items)
            .iter()
            .any(|x| x == "level 0 is outside 1–301")
    );
}

/// Generated loadouts validate (obtainable items only, capital fully spent), and so do their
/// mutants and children, at every level and archetype.
#[test]
fn generators_stay_valid() {
    let items = items();
    let policy = ItemPolicy::default();
    let strict = Policy {
        obtainable_only: true,
    };
    let check = |l: &Loadout, what: &str| {
        let v = validate(l, &items, &strict);
        assert!(
            v.issues.is_empty(),
            "{what} level {}: {:?}\n{}",
            l.level,
            v.issues.iter().map(ToString::to_string).collect::<Vec<_>>(),
            l.to_toml()
        );
    };
    let mut cells = BTreeSet::new();
    for seed in 0..40u64 {
        let mut rng = Rng::derive(seed, &[0]);
        for level in [1u16, 7, 42, 99, 100, 150, 199, 200, 250, 299, 300, 301] {
            let arch = Archetype::ALL[(seed as usize + usize::from(level)) % 7];
            let a = random(level, Some(arch), &items, &policy, &mut rng);
            check(&a, "random");
            let b = random(level, None, &items, &policy, &mut rng);
            check(&b, "random");
            let mut m = a.clone();
            for _ in 0..5 {
                m = mutate(&m, &items, &policy, &mut rng);
                check(&m, "mutant");
            }
            let c = crossover(&a, &b, &items, &policy, &mut rng);
            check(&c, "child");
            if level == 301 {
                cells.insert(describe(&a, &items).cell());
                cells.insert(describe(&m, &items).cell());
            }
        }
    }
    // The archetypes spread over the descriptor space.
    assert!(cells.len() >= 8, "{cells:?}");
    // Archetypes do what they say at the top level.
    let mut rng = Rng::new(5);
    for (arch, stat) in [
        (Archetype::Strength, Stat::Strength),
        (Archetype::Magic, Stat::Magic),
        (Archetype::Science, Stat::Science),
        (Archetype::Wisdom, Stat::Wisdom),
    ] {
        let l = random(301, Some(arch), &items, &policy, &mut rng);
        let s = l.stats(&items);
        let top = lab_loadout::generate::MAIN_STATS
            .into_iter()
            .max_by_key(|&x| s[x])
            .unwrap();
        assert_eq!(top, stat, "{arch}: {}", l.to_toml());
    }
}

#[test]
fn generation_is_deterministic() {
    let items = items();
    let policy = ItemPolicy::default();
    let a = random(250, None, &items, &policy, &mut Rng::new(42));
    let b = random(250, None, &items, &policy, &mut Rng::new(42));
    assert_eq!(a, b);
    assert_eq!(a.hash(), b.hash());
}

#[test]
fn components_past_the_eight_slots_give_nothing() {
    // The site's totals (2026-12-09, 40 leek snapshots of 7 accounts): a leek wearing
    // apple, ram, propulsor, ram and a recovery core (3 slots) after five one-slot pieces
    // gets nothing from the recovery core; a ninth one-slot piece gives nothing either.
    let items = items();
    let slot = |item: i32| ComponentSlot {
        item,
        delta: Default::default(),
    };
    let base = Loadout {
        name: "t".into(),
        level: 223,
        components: vec![
            slot(316),
            slot(407), // recovery_ram: 3 slots
            slot(321),
            slot(313),
            slot(317),
            slot(290),
            slot(406), // recovery_core: slots 9 to 11, dead
        ],
        ..Loadout::default()
    };
    assert_eq!(
        base.active_components(&items),
        vec![true, true, true, true, true, true, false]
    );
    let without = base.without_dead_components(&items);
    assert_eq!(without.components.len(), 6);
    assert_eq!(base.stats(&items), without.stats(&items));
    // Three one-slot pieces fewer, the recovery core fits (3 + 1 + 1 + 3 slots) and counts.
    let alive = Loadout {
        components: vec![slot(316), slot(407), slot(321), slot(406)],
        ..base.clone()
    };
    assert_eq!(alive.active_components(&items), vec![true; 4]);
    // It gains the recovery core's 19 cores and loses the core's 4.
    assert_eq!(
        alive.stats(&items)[Stat::Cores] - base.stats(&items)[Stat::Cores],
        19 - 4
    );
    let v = validate(&base, &items, &Policy::default());
    assert!(
        v.errors()
            .any(|e| matches!(e, lab_loadout::Issue::ComponentSlots { used: 11, dead } if dead == &["recovery_core".to_string()])),
        "{:?}",
        v.issues
    );
}
