//! Native AIs (`native:<spec>`) in matches against LeekScript AIs, on a throwaway PostgreSQL
//! cluster (skipped without PostgreSQL).

use std::path::Path;

use lab_arena::{Arena, GameData, MatchOptions, Mode, SuiteFile};
use lab_ledger::cluster::TempCluster;
use lab_ledger::{AiBundle, FightQuery, Ledger, MatchStatus, Versions};
use leekwars_batch::Cancel;

const IDLE: &str = "// does nothing\n";

const SUITE: &str = r#"
name = "test-duel"
fight_type = "solo"
seed = 11
pairing = "mirror"

[[builds]]
name = "pistol"
level = 40
life = 400
strength = 80
mp = 4
weapons = [37]
"#;

#[test]
fn native_ai_plays_matches_and_is_versioned() {
    let Some(pg) = TempCluster::or_skip("native_ai_plays_matches_and_is_versioned") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let idle = AiBundle {
        files: [("main.ls".to_owned(), IDLE.to_owned())].into(),
        entry: "main.ls".into(),
        version: 4,
        strict: false,
    };
    ledger.put_ai(&idle, Some("idle"), None).unwrap();
    let suite = SuiteFile::from_toml(SUITE).unwrap().resolve(None).unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    let data = GameData::load(Path::new("../../tests/fixtures/game-data.json")).unwrap();

    let mut rows = Vec::new();
    for threads in [1, 3] {
        let mut arena = Arena::new(&mut ledger, &data, threads, Mode::Jit, Cancel::new()).unwrap();
        let a = arena.load_ai("native:greedy").unwrap();
        assert_eq!(a.record.names, ["native-greedy"]);
        assert!(lab_arena::native::spec_of(&a).is_some());
        // The same AI by its ledger name.
        let again = arena.load_ai("native-greedy").unwrap();
        assert_eq!(again.record.id, a.record.id);
        let b = arena.load_ai("idle").unwrap();
        let (rec, suite) = arena.load_suite("test-duel").unwrap();
        let options = MatchOptions {
            test: None,
            max_pairs: 6,
            round: 4,
            cores: Default::default(),
            same_after: None,
        };
        let report = arena
            .run_match(&a, &b, &rec, &suite, &options, &mut |_| {})
            .unwrap();
        assert_eq!((report.status, report.fights), (MatchStatus::Undecided, 12));
        assert!(report.wins > report.losses, "{report:?}");
        // Native runs are counted, their cost is their time in microseconds.
        assert!(report.a_ops_per_turn > 0.0);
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
        rows.push(
            fights
                .into_iter()
                .map(|f| {
                    let mut r = f.fight;
                    r.duration_us = 0;
                    r.ops = [0, 0];
                    r.max_ops = [0, 0];
                    r
                })
                .collect::<Vec<_>>(),
        );
    }
    // Same fights on 1 and 3 threads (only the native AI's time differs).
    assert_eq!(rows[0], rows[1]);

    // A pseudo-bundle recorded by another build is refused by name.
    let stale = lab_arena::native::bundle(
        &lab_search::Spec::parse("rush").unwrap(),
        &lab_ledger::EngineVersion {
            components: serde_json::json!({ "other": true }),
        },
    );
    ledger.put_ai(&stale, Some("native-rush"), None).unwrap();
    let mut arena = Arena::new(&mut ledger, &data, 1, Mode::Jit, Cancel::new()).unwrap();
    assert!(arena.load_ai("native-rush").is_err());
    assert!(arena.load_ai("native:rush").is_ok());
    assert!(arena.load_ai("native:alphazero").is_err());
}
