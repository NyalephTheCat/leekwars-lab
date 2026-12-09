//! Matches end to end on a throwaway PostgreSQL cluster (skipped without PostgreSQL): a
//! fighting AI against an idle one, determinism across thread counts, scorecards.

use std::collections::BTreeMap;
use std::path::Path;

use lab_arena::runner::a_points;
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
fn sequential_match_finds_the_fighter() {
    let Some(pg) = TempCluster::or_skip("sequential_match_finds_the_fighter") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    add_ai(&mut ledger, "fighter", FIGHTER);
    add_ai(&mut ledger, "idle", IDLE);
    let suite = SuiteFile::from_toml(SUITE).unwrap().resolve(None).unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    let data = data();

    let mut rows = Vec::new();
    for threads in [1, 3] {
        let mut arena = Arena::new(&mut ledger, &data, threads, Mode::Jit, Cancel::new()).unwrap();
        let a = arena.load_ai("fighter").unwrap();
        let b = arena.load_ai("idle").unwrap();
        let (rec, suite) = arena.load_suite("test-duel").unwrap();
        let options = MatchOptions {
            test: Some(TestParams::default()),
            max_pairs: 400,
            round: 7,
        };
        let mut rounds = 0;
        let report = arena
            .run_match(&a, &b, &rec, &suite, &options, &mut |_| rounds += 1)
            .unwrap();
        assert_eq!(report.status, MatchStatus::Decided);
        assert_eq!(report.verdict, Some(Verdict::AStronger));
        assert!(report.wins > report.losses);
        assert!(report.a_ops_per_turn > report.b_ops_per_turn);
        assert!(rounds >= 1);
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
    // Same fights and same stopping point on 1 and 3 threads.
    assert_eq!(rows[0], rows[1]);
    assert!(rows[0].iter().all(|r| a_points(r) >= 0.5));
}

#[test]
fn fixed_match_and_scorecard() {
    let Some(pg) = TempCluster::or_skip("fixed_match_and_scorecard") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    add_ai(&mut ledger, "fighter", FIGHTER);
    add_ai(&mut ledger, "idle", IDLE);
    let mut file = SuiteFile::from_toml(SUITE).unwrap();
    file.fight_type = lab_arena::suite::FightKind::Team;
    file.team_size = Some(2);
    file.name = "test-team".into();
    let suite = file.resolve(None).unwrap();
    let (suite_rec, _) = ledger
        .put_suite(&suite.name, &suite.hash(), "team", &suite.to_json(), None)
        .unwrap();
    let data = data();
    let dir = tempfile::tempdir().unwrap();
    let mode = Mode::Plugin {
        cache: dir.path().to_path_buf(),
    };
    let mut arena = Arena::new(&mut ledger, &data, 2, mode, Cancel::new()).unwrap();
    let a = arena.load_ai("idle").unwrap();
    let b = arena.load_ai("fighter").unwrap();
    let (rec, suite) = arena.load_suite("test-team").unwrap();
    let options = MatchOptions {
        test: None,
        max_pairs: 6,
        round: 4,
    };
    let report = arena
        .run_match(&a, &b, &rec, &suite, &options, &mut |_| {})
        .unwrap();
    assert_eq!((report.status, report.fights), (MatchStatus::Undecided, 12));
    assert!(report.estimate.elo < 0.0);

    let fights = arena
        .ledger()
        .fights(
            &FightQuery {
                ai: Some(a.record.id),
                ..Default::default()
            },
            Versions::Strict,
        )
        .unwrap();
    let suites = BTreeMap::from([(suite_rec.id, "test-team".to_owned())]);
    let labels = BTreeMap::from([(b.record.id, "fighter".to_owned())]);
    let card = lab_arena::scorecard(
        (a.record.id, "idle", &a.record.hash),
        &fights,
        &suites,
        &labels,
    );
    assert_eq!(card.rows.len(), 1);
    assert_eq!(card.rows[0].fights, 12);
    assert_eq!(card.rows[0].fight_type, "team");
    assert_eq!(
        card.totals[0].wins + card.totals[0].draws + card.totals[0].losses,
        12
    );
}
