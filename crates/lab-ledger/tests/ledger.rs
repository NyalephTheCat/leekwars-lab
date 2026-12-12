//! The ledger against a throwaway PostgreSQL cluster (skipped when PostgreSQL is not
//! installed).

use lab_ledger::cluster::TempCluster;
use lab_ledger::{
    AiBundle, DataVersion, EngineVersion, Error, FightQuery, FightRow, Ledger, MatchKind,
    MatchStatus, NewMatch, Versions,
};
use serde_json::json;

fn bundle(code: &str) -> AiBundle {
    AiBundle {
        files: [
            ("main.ls".to_owned(), code.to_owned()),
            ("lib/u.ls".to_owned(), "var u = 1".to_owned()),
        ]
        .into(),
        entry: "main.ls".into(),
        version: 4,
        strict: false,
    }
}

fn fight(pair: i32, swapped: bool, a: i64, b: i64, winner: i16) -> FightRow {
    let (s1, s2) = if swapped { (b, a) } else { (a, b) };
    FightRow {
        pair_index: pair,
        swapped,
        seed: 100 + pair,
        fight_type: "solo".into(),
        ai_side1: s1,
        ai_side2: s2,
        winner,
        turns: 12,
        ops: [1000, 2000],
        runs: [12, 12],
        max_ops: [300, 400],
        errors: [0, 0],
        duration_us: 1500,
        ranks: None,
        chests: None,
    }
}

#[test]
fn ledger_round_trip_and_version_refusal() {
    let Some(pg) = TempCluster::or_skip("ledger_round_trip_and_version_refusal") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let latest = lab_ledger::MIGRATIONS.iter().map(|m| m.0).max().unwrap();
    assert_eq!(ledger.schema_version().unwrap(), latest);
    // Migrating again is a no-op.
    assert!(ledger.migrate().unwrap().is_empty());
    let mut again = Ledger::connect(&pg.conn_string()).unwrap();
    assert!(again.migrate().unwrap().is_empty());

    // AIs: content-addressed, names are movable tags.
    let (a, created) = ledger
        .put_ai(&bundle("say('a')"), Some("alpha"), None)
        .unwrap();
    assert!(created);
    assert_eq!((a.names.clone(), a.files), (vec!["alpha".to_owned()], 2));
    let (a2, created) = ledger
        .put_ai(&bundle("say('a')"), Some("alpha"), None)
        .unwrap();
    assert!(!created);
    assert_eq!(a2.id, a.id);
    let (b, _) = ledger
        .put_ai(&bundle("say('b')"), Some("beta"), None)
        .unwrap();
    assert_eq!(ledger.ai("beta").unwrap().id, b.id);
    assert_eq!(ledger.ai(&b.hash[..10]).unwrap().id, b.id);
    assert_eq!(ledger.ai(&format!("#{}", a.id)).unwrap().hash, a.hash);
    assert!(matches!(ledger.ai("gamma"), Err(Error::NotFound(_))));
    assert_eq!(ledger.ai_bundle(a.id).unwrap(), bundle("say('a')"));
    // Moving a name.
    let (b2, _) = ledger
        .put_ai(&bundle("say('b2')"), Some("beta"), None)
        .unwrap();
    assert_eq!(ledger.ai("beta").unwrap().id, b2.id);
    assert_eq!(ledger.ai(&b.hash[..12]).unwrap().id, b.id);
    assert!(ledger.put_ai(&bundle("x"), Some("bad name"), None).is_err());

    // Suites: by name (latest), by hash.
    let content = json!({"name": "duel", "fight_type": "solo"});
    let (s, created) = ledger
        .put_suite(
            "duel",
            "aaaa1111",
            "solo",
            &content,
            Some("suites/duel.toml"),
        )
        .unwrap();
    assert!(created);
    let (s2, _) = ledger
        .put_suite("duel", "bbbb2222", "solo", &content, None)
        .unwrap();
    assert_eq!(ledger.suite("duel").unwrap().id, s2.id);
    assert_eq!(ledger.suite("aaaa11").unwrap().id, s.id);
    assert_eq!(ledger.suites().unwrap().len(), 2);

    // Versions.
    let data = DataVersion {
        master_version: "22e5a5835edc33d0".into(),
        data_sha256: "1b25fa444d9b497af7b79a456368383111253abe0ec6357dd9be6b3fb0a05a42".into(),
        fetched_at: None,
    };
    let d = ledger.data_version_id(&data).unwrap();
    assert_eq!(ledger.data_version_id(&data).unwrap(), d);
    let e1 = ledger
        .engine_version_id(&EngineVersion {
            components: json!({"repos": [{"repo": "leekwars-generator", "commit": "a50381a7"}]}),
        })
        .unwrap();
    let e2 = ledger
        .engine_version_id(&EngineVersion {
            components: json!({"repos": [{"repo": "leekwars-generator", "commit": "ffffffff"}]}),
        })
        .unwrap();
    assert_ne!(e1, e2);

    // Two matches on different engine versions.
    let mut ids = Vec::new();
    for engine in [e1, e2] {
        let m = ledger
            .create_match(&NewMatch {
                kind: MatchKind::Fixed,
                ai_a: a.id,
                ai_b: b2.id,
                suite_id: s2.id,
                data_version_id: d,
                engine_version_id: engine,
                ai_mode: "interpreter".into(),
                threads: 2,
                params: json!({"pairs": 2}),
            })
            .unwrap();
        ledger
            .add_fights(
                m,
                &[
                    fight(0, false, a.id, b2.id, 1),
                    fight(0, true, a.id, b2.id, 0),
                    fight(1, false, a.id, b2.id, 2),
                    fight(1, true, a.id, b2.id, 2),
                ],
            )
            .unwrap();
        ledger
            .finish_match(m, MatchStatus::Undecided, None, &json!({"score": 0.5}))
            .unwrap();
        ids.push(m);
    }
    let one = ledger
        .fights(
            &FightQuery {
                match_ids: Some(vec![ids[0]]),
                ..Default::default()
            },
            Versions::Strict,
        )
        .unwrap();
    assert_eq!(one.len(), 4);
    assert_eq!(one[1].fight.points(a.id), Some(0.5));
    assert_eq!(one[3].fight.points(a.id), Some(1.0));
    // Both matches together: refused unless allowed.
    let query = FightQuery {
        ai: Some(a.id),
        opponent: Some(b2.id),
        ..Default::default()
    };
    match ledger.fights(&query, Versions::Strict) {
        Err(Error::MixedVersions(groups)) => assert_eq!(groups.len(), 2),
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(
        ledger.fights(&query, Versions::AllowMixed).unwrap().len(),
        8
    );

    // A match overriding cores: only read by id, never in ledger-wide queries.
    let cores = ledger
        .create_match(&NewMatch {
            kind: MatchKind::Fixed,
            ai_a: a.id,
            ai_b: b2.id,
            suite_id: s2.id,
            data_version_id: d,
            engine_version_id: e1,
            ai_mode: "interpreter".into(),
            threads: 2,
            params: json!({"pairs": 1, "cores": {"a": 3}}),
        })
        .unwrap();
    ledger
        .add_fights(
            cores,
            &[
                fight(0, false, a.id, b2.id, 1),
                fight(0, true, a.id, b2.id, 1),
            ],
        )
        .unwrap();
    assert_eq!(
        ledger.fights(&query, Versions::AllowMixed).unwrap().len(),
        8
    );
    let by_id = FightQuery {
        match_ids: Some(vec![cores]),
        ..Default::default()
    };
    assert_eq!(ledger.fights(&by_id, Versions::Strict).unwrap().len(), 2);

    let m = ledger.match_by_id(ids[0]).unwrap();
    assert_eq!((m.fights, m.status.as_str()), (4, "undecided"));
    assert_eq!(m.ai_a_label, "alpha");
    assert_eq!(ledger.matches(Some(a.id), 10).unwrap().len(), 3);

    let sc = ledger
        .put_scorecard(a.id, Some((d, e1)), &ids[..1], &json!({"rows": []}))
        .unwrap();
    let cards = ledger.scorecards(a.id).unwrap();
    assert_eq!(cards[0].id, sc);
    assert_eq!(cards[0].match_ids, vec![ids[0]]);
}
