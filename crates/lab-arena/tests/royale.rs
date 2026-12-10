//! Battle royales end to end on a throwaway PostgreSQL cluster (skipped without PostgreSQL):
//! determinism across thread counts, ranks in the ledger, scorecards, and the rotation's
//! fairness (an AI against itself scores ½).

use std::collections::BTreeMap;
use std::path::Path;

use lab_arena::stats::TestParams;
use lab_arena::{Arena, GameData, MatchOptions, Mode, SuiteFile, Verdict};
use lab_ledger::cluster::TempCluster;
use lab_ledger::{AiBundle, FightQuery, Ledger, MatchStatus, Versions};
use leekwars_batch::Cancel;

const FIGHTER: &str = r#"
var e = getNearestEnemy();
setWeapon(37);
moveToward(e);
while (useWeapon(e) == USE_SUCCESS) {}
"#;
const IDLE: &str = "// does nothing\n";

/// Eight leeks among ten pistol builds of levels 30 to 50 (synthetic, public).
fn suite_file() -> SuiteFile {
    let mut text = String::from(
        "name = 'test-royale'\nfight_type = 'battle_royale'\nplayers = 8\nseed = 5\n\
         max_turns = 30\npairing = 'near-level'\nlevel_gap = 20\n",
    );
    for k in 0..10 {
        text.push_str(&format!(
            "[[builds]]\nname = 'pistol-{k}'\nlevel = {}\nlife = {}\nstrength = {}\nmp = {}\n\
             weapons = [37]\n",
            30 + 2 * k,
            300 + 20 * k,
            40 + 5 * k,
            3 + k % 2,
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
fn royale_matches_rank_and_rotate() {
    let Some(pg) = TempCluster::or_skip("royale_matches_rank_and_rotate") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    add_ai(&mut ledger, "fighter", FIGHTER);
    // The same behaviour under another bundle hash.
    add_ai(&mut ledger, "fighter-copy", &format!("{FIGHTER}// copy\n"));
    add_ai(&mut ledger, "idle", IDLE);
    let suite = suite_file().resolve(None).unwrap();
    let (suite_rec, _) = ledger
        .put_suite(
            &suite.name,
            &suite.hash(),
            "battle_royale",
            &suite.to_json(),
            None,
        )
        .unwrap();
    let data = data();

    // The fighter against the idle AI, sequential, on 1 and 3 threads.
    let mut rows = Vec::new();
    let mut match_ids = Vec::new();
    for threads in [1, 3] {
        let mut arena = Arena::new(&mut ledger, &data, threads, Mode::Jit, Cancel::new()).unwrap();
        let a = arena.load_ai("fighter").unwrap();
        let b = arena.load_ai("idle").unwrap();
        let (rec, suite) = arena.load_suite("test-royale").unwrap();
        let options = MatchOptions {
            test: Some(TestParams::default()),
            max_pairs: 200,
            round: 5,
            cores: Default::default(),
            same_after: None,
        };
        let report = arena
            .run_match(&a, &b, &rec, &suite, &options, &mut |_| {})
            .unwrap();
        assert_eq!(report.status, MatchStatus::Decided);
        assert_eq!(report.verdict, Some(Verdict::AStronger));
        assert_eq!(report.fight_type, "battle_royale");
        let br = report.royale.unwrap();
        assert_eq!(br.players, 8);
        assert!(br.a_mean_rank < br.b_mean_rank, "{br:?}");
        assert!(report.estimate.score > 0.5);
        let scores = report.scores.as_ref().unwrap();
        assert_eq!(scores.pairs(), report.pairs);
        assert!((scores.mean() - report.estimate.score).abs() < 1e-12);
        match_ids.push(report.match_id);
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
        assert_eq!(fights.len() as u64, report.fights);
        for f in &fights {
            let ranks = f.fight.ranks.as_ref().unwrap();
            assert_eq!(ranks.len(), 8);
            assert!(ranks.iter().all(|&r| (1..=8).contains(&r)));
            assert!(ranks.contains(&1));
        }
        rows.push(
            fights
                .into_iter()
                .map(|f| {
                    let mut r = f.fight;
                    r.duration_us = 0;
                    r
                })
                .collect::<Vec<_>>(),
        );
    }
    // Same fights, ranks and stopping point on 1 and 3 threads.
    assert_eq!(rows[0], rows[1]);

    // Rotation: an AI against (a copy of) itself scores exactly ½ on every pair.
    let mut arena = Arena::new(&mut ledger, &data, 2, Mode::Jit, Cancel::new()).unwrap();
    let a = arena.load_ai("fighter").unwrap();
    let b = arena.load_ai("fighter-copy").unwrap();
    let (rec, suite) = arena.load_suite("test-royale").unwrap();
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
    assert!((report.estimate.score - 0.5).abs() < 1e-12, "{report:?}");
    assert_eq!(report.pentanomial.0[2], 6);
    let br = report.royale.unwrap();
    assert!((br.a_mean_rank - br.b_mean_rank).abs() < 1e-12);

    // Scorecard of the idle AI: its royales, a mean rank, a losing score.
    let idle = arena.load_ai("idle").unwrap();
    let fights = arena
        .ledger()
        .fights(
            &FightQuery {
                ai: Some(idle.record.id),
                ..Default::default()
            },
            Versions::Strict,
        )
        .unwrap();
    let fights = lab_ledger::dedup_fights(fights);
    let suites = BTreeMap::from([(suite_rec.id, "test-royale".to_owned())]);
    let labels = BTreeMap::from([(a.record.id, "fighter".to_owned())]);
    let card = lab_arena::scorecard(
        (idle.record.id, "idle", &idle.record.hash),
        &fights,
        &suites,
        &labels,
    );
    assert_eq!(card.rows.len(), 1);
    let row = &card.rows[0];
    assert_eq!(row.fight_type, "battle_royale");
    assert!(row.estimate.score < 0.5);
    assert!(row.mean_rank.unwrap() > 4.5);
    assert_eq!(match_ids.len(), 2);
}
