//! Matches end to end on a throwaway PostgreSQL cluster (skipped without PostgreSQL): a
//! fighting AI against an idle one, determinism across thread counts, scorecards.

use std::collections::BTreeMap;
use std::path::Path;

use lab_arena::runner::a_points;
use lab_arena::stats::TestParams;
use lab_arena::{Arena, Cores, GameData, MatchOptions, Mode, SuiteFile, Verdict};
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
            cores: Default::default(),
            same_after: None,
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
        cores: Default::default(),
        same_after: None,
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

#[test]
fn profile_of_an_ai() {
    let Some(pg) = TempCluster::or_skip("profile_of_an_ai") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let phased = "function phase_aim() { return getNearestEnemy() }\n\
        function phase_shoot(e) { while (useWeapon(e) == USE_SUCCESS) {} }\n\
        var e = phase_aim()\nsetWeapon(37)\nmoveToward(e)\nphase_shoot(e)\n";
    add_ai(&mut ledger, "phased", phased);
    add_ai(&mut ledger, "fighter", FIGHTER);
    let suite = SuiteFile::from_toml(SUITE).unwrap().resolve(None).unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    let data = data();
    let mut arena = Arena::new(&mut ledger, &data, 2, Mode::Jit, Cancel::new()).unwrap();
    let a = arena.load_ai("phased").unwrap();
    let b = arena.load_ai("fighter").unwrap();
    let (_, suite) = arena.load_suite("test-duel").unwrap();
    let options = lab_arena::ProfileOptions {
        fights: 3,
        entity: lab_arena::EntityChoice::Mine,
        phases: Vec::new(),
    };
    let r = arena.profile(&a, &b, &suite, &options).unwrap();
    assert_eq!((r.fights, r.failed, r.leeks), (3, 0, 3));
    // Every operation attributed: the fights recorded the same own-turn operations.
    assert!(r.turn_runs.runs > 0);
    assert_eq!(r.recorded_turn_ops, r.turn_runs.ops);
    assert_eq!(r.total_ops, r.turn_runs.ops);
    assert_eq!(
        r.functions.iter().map(|f| f.self_ops).sum::<i64>(),
        r.total_ops
    );
    assert_eq!(r.lines.iter().map(|l| l.self_ops).sum::<i64>(), r.total_ops);
    let run = r.functions.iter().find(|f| f.name == "<run>").unwrap();
    assert_eq!(run.inclusive_ops, r.total_ops);
    // Phases, in order of definition, each once per turn.
    let names: Vec<&str> = r.phases.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["phase_aim", "phase_shoot"]);
    assert!(r.phases.iter().all(|p| p.turns == r.per_turn.turns));
    let shoot = r
        .lines
        .iter()
        .find(|l| l.function == "phase_shoot")
        .unwrap();
    assert_eq!(shoot.line, 2);
    assert_eq!(
        shoot.source.as_deref(),
        Some("function phase_shoot(e) { while (useWeapon(e) == USE_SUCCESS) {} }")
    );
    assert!(r.per_turn.max <= 1_000_000 && r.per_turn.mean > 0.0);
    // The second leek of a one-leek side: nothing profiled.
    let options = lab_arena::ProfileOptions {
        entity: lab_arena::EntityChoice::Nth(1),
        ..options
    };
    let r = arena.profile(&a, &b, &suite, &options).unwrap();
    assert_eq!((r.leeks, r.total_ops), (0, 0));
}

#[test]
fn cores_overrides_follow_each_ai() {
    let Some(pg) = TempCluster::or_skip("cores_overrides_follow_each_ai") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    // Spends 1.5 M operations a turn when its budget allows, runs out otherwise.
    add_ai(
        &mut ledger,
        "burner",
        "var n = 0\nwhile (getOperations() < 1500000) { n++ }\n",
    );
    let suite = SuiteFile::from_toml(SUITE).unwrap().resolve(None).unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    let data = data();
    let mut arena = Arena::new(&mut ledger, &data, 2, Mode::Jit, Cancel::new()).unwrap();
    // The same AI on both sides, told apart by its cores only.
    let a = arena.load_ai("burner").unwrap();
    let b = arena.load_ai("burner").unwrap();
    let (rec, suite) = arena.load_suite("test-duel").unwrap();
    let options = MatchOptions {
        test: None,
        max_pairs: 2,
        round: 2,
        cores: Cores {
            a: Some(3),
            b: Some(1),
        },
        same_after: None,
    };
    let report = arena
        .run_match(&a, &b, &rec, &suite, &options, &mut |_| {})
        .unwrap();
    assert_eq!(report.cores, options.cores);
    // B runs out of its 1 M operations every turn (an error each), A never does.
    assert!(report.a_max_ops >= 1_500_000, "{report:?}");
    assert!(report.b_max_ops < 1_100_000, "{report:?}");
    assert_eq!(report.a_errors, 0);
    assert_eq!(
        report.b_errors as f64,
        report.avg_turns * report.fights as f64
    );
    let m = arena.ledger().match_by_id(report.match_id).unwrap();
    assert_eq!(m.params["cores"], serde_json::json!({"a": 3, "b": 1}));
    // Both sides of every pair: A's leek spends more whichever side it plays.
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
    assert_eq!(fights.len(), 4);
    for f in &fights {
        let (a_side, b_side) = if f.fight.swapped { (1, 0) } else { (0, 1) };
        assert!(f.fight.max_ops[a_side] >= 1_500_000, "{f:?}");
        assert!(f.fight.max_ops[b_side] < 1_100_000, "{f:?}");
    }
    // Ledger-wide queries leave the match out.
    let all = arena
        .ledger()
        .fights(
            &FightQuery {
                ai: Some(a.record.id),
                ..Default::default()
            },
            Versions::Strict,
        )
        .unwrap();
    assert!(all.is_empty());
}

#[test]
fn identical_fights_end_a_gate_suite_as_same() {
    use lab_arena::gate::{Gate, GateParams, run_gate};
    use lab_arena::{SuiteOutcome, runner::mirrored};
    use lab_ledger::GateStatus;

    let Some(pg) = TempCluster::or_skip("identical_fights_end_a_gate_suite_as_same") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    add_ai(&mut ledger, "fighter", FIGHTER);
    // Another bundle making the same moves for the same operations.
    add_ai(
        &mut ledger,
        "commented",
        &format!("// a comment\n{FIGHTER}"),
    );
    // The same moves, more operations.
    add_ai(
        &mut ledger,
        "slower",
        &format!("var x = 0;\nfor (var i = 0; i < 10; i++) {{ x += i; }}\n{FIGHTER}"),
    );
    add_ai(&mut ledger, "idle", IDLE);
    let suite = SuiteFile::from_toml(SUITE).unwrap().resolve(None).unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    let data = data();
    let mut arena = Arena::new(&mut ledger, &data, 2, Mode::Jit, Cancel::new()).unwrap();
    let base = arena.load_ai("fighter").unwrap();
    let suites = [arena.load_suite("test-duel").unwrap()];
    let params = GateParams {
        max_pairs: 40,
        round: 16,
        same_pairs: 10,
        ..GateParams::default()
    };
    let gate = |arena: &mut Arena<'_>, candidate: &str, params: GateParams| {
        let cand = arena.load_ai(candidate).unwrap();
        let gate = Gate {
            name: "toy",
            candidate: &cand,
            candidate_rev: None,
            candidate_commit: None,
            baseline: &base,
            suites: &suites,
            params,
        };
        run_gate(arena, &gate, &mut |_| {}).unwrap()
    };

    // Identical fights: same after exactly `same_pairs` pairs (not a round of 16), all split.
    let same = gate(&mut arena, "commented", params);
    assert_eq!(same.suites[0].outcome, SuiteOutcome::Same, "{same:#?}");
    assert_eq!(same.suites[0].pentanomial.0, [0, 0, 10, 0, 0]);
    assert_eq!(same.status, GateStatus::Rejected);
    assert!(same.reason.starts_with("no gain: same on every suite"));
    let fights = arena
        .ledger()
        .fights(
            &FightQuery {
                match_ids: Some(same.match_ids.clone()),
                ..Default::default()
            },
            Versions::Strict,
        )
        .unwrap();
    assert_eq!(fights.len(), 20);
    let rows: Vec<_> = fights.into_iter().map(|f| f.fight).collect();
    assert!(
        rows.chunks(2)
            .all(|p| mirrored(&[p[0].clone(), p[1].clone()]))
    );

    // Same moves but not the same operations: not a mirror, the test runs to its limit.
    let slower = gate(&mut arena, "slower", params);
    assert_eq!(slower.suites[0].outcome, SuiteOutcome::Undecided);
    assert_eq!(slower.suites[0].estimate.pairs, 40);

    // Different moves: the test decides as usual.
    let worse = gate(
        &mut arena,
        "idle",
        GateParams {
            max_pairs: 400,
            ..params
        },
    );
    assert_eq!(worse.suites[0].outcome, SuiteOutcome::Worse);
    assert!(worse.suites[0].estimate.pairs > 10);
}
