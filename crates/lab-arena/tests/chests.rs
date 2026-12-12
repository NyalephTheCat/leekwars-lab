//! Suites with chests end to end on a throwaway PostgreSQL cluster (skipped without
//! PostgreSQL): every fight of an `always` suite has its chests, they fight and die, their
//! killers are counted per AI, and battle royales rank the leeks only.

use std::path::Path;

use lab_arena::{Arena, GameData, MatchOptions, Mode, SuiteFile};
use lab_ledger::cluster::TempCluster;
use lab_ledger::{AiBundle, FightQuery, Ledger, Versions};
use leekwars_batch::Cancel;

/// Shoots the nearest enemy: a chest when it is nearer than the enemy leek.
const FIGHTER: &str = r#"
var e = getNearestEnemy();
setWeapon(37);
moveToward(e);
while (useWeapon(e) == USE_SUCCESS) {}
"#;
const IDLE: &str = "// does nothing\n";

fn suite_file(name: &str, fight_type: &str) -> SuiteFile {
    let mut text = format!(
        "name = '{name}'\nfight_type = '{fight_type}'\nseed = 5\nmax_turns = 40\n\
         pairing = 'near-level'\nlevel_gap = 20\nchests = 'always'\n"
    );
    if fight_type == "battle_royale" {
        text.push_str("players = 6\n");
    }
    for k in 0..10 {
        text.push_str(&format!(
            "[[builds]]\nname = 'pistol-{k}'\nlevel = {}\nlife = {}\nstrength = {}\nmp = 4\n\
             tp = 12\nweapons = [37]\n",
            200 + 2 * k,
            1500 + 20 * k,
            400 + 5 * k,
        ));
    }
    SuiteFile::from_toml(&text).unwrap()
}

fn data() -> GameData {
    GameData::load(Path::new("../../tests/fixtures/game-data.json")).unwrap()
}

fn add_ai(ledger: &mut Ledger, name: &str, code: &str) {
    let bundle = AiBundle {
        files: [("main.ls".to_owned(), code.to_owned())].into(),
        entry: "main.ls".into(),
        version: 4,
        strict: false,
    };
    ledger.put_ai(&bundle, Some(name), None).unwrap();
}

#[test]
fn chest_suites_play_chests() {
    let Some(pg) = TempCluster::or_skip("chest_suites_play_chests") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    add_ai(&mut ledger, "fighter", FIGHTER);
    add_ai(&mut ledger, "idle", IDLE);
    let data = data();
    for (name, kind) in [("chests-solo", "solo"), ("chests-br", "battle_royale")] {
        let suite = suite_file(name, kind).resolve(None).unwrap();
        ledger
            .put_suite(&suite.name, &suite.hash(), kind, &suite.to_json(), None)
            .unwrap();
        let mut arena = Arena::new(&mut ledger, &data, 2, Mode::Jit, Cancel::new()).unwrap();
        let a = arena.load_ai("fighter").unwrap();
        let b = arena.load_ai("idle").unwrap();
        let (rec, suite) = arena.load_suite(name).unwrap();
        let options = MatchOptions {
            test: None,
            max_pairs: 8,
            round: 4,
            cores: Default::default(),
            same_after: None,
        };
        let report = arena
            .run_match(&a, &b, &rec, &suite, &options, &mut |_| {})
            .unwrap();
        assert_eq!(report.fights, 16);
        assert_eq!((report.a_errors, report.b_errors), (0, 0), "{name}");
        let chests = report.chests.unwrap();
        let expected: usize = (0..8).map(|i| suite.pair(i).chests.len()).sum();
        assert_eq!(chests.fights, 16, "{name}");
        assert_eq!(chests.chests, 2 * expected as u64, "{name}");
        // The idle AI never kills one; the fighter does.
        assert_eq!(chests.b_killed, 0, "{name}");
        assert!(chests.a_killed > 0, "{name}: {chests:?}");
        // The fighter beats the idle AI, chests or not.
        assert!(report.wins > report.losses, "{name}");
        if kind == "battle_royale" {
            let fights = arena
                .ledger()
                .fights(
                    &FightQuery {
                        match_ids: Some(vec![report.match_id]),
                        ..Default::default()
                    },
                    Versions::Strict,
                )
                .unwrap();
            assert!(
                fights
                    .iter()
                    .all(|f| f.fight.ranks.as_ref().unwrap().len() == 6)
            );
        }
    }
}
