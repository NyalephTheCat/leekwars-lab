//! A tiny tuning run end to end on a throwaway PostgreSQL cluster (skipped without
//! PostgreSQL): a toy AI whose `@tune` constant makes it flee almost every turn is tuned by
//! SPSA (self-play) on the public duel suite, interrupted, resumed, and confirmed stronger
//! than the original on held-out pairs; an uninterrupted run with the same seed gives the same
//! tuned bundle.

use std::path::Path;

use lab_arena::{Arena, GameData, Mode, SuiteFile, Verdict};
use lab_ledger::cluster::TempCluster;
use lab_ledger::{AiBundle, Ledger, TuneStatus};
use lab_tune::{
    CemConfig, Confirm, Method, SpsaConfig, Tunables, TuneEvent, TuneOutcome, TuneSetup, Tuner,
};
use leekwars_batch::Cancel;

/// Attacks with probability AGGRESSION each turn, else backs away: 0.05 is obviously wrong.
const TOY: &str = r#"// @version:4
global AGGRESSION = 0.05 // @tune 0 1
var e = getNearestEnemy()
if (rand() < AGGRESSION) {
    var ws = getWeapons()
    if (getWeapon() == null && count(ws) > 0) setWeapon(ws[0])
    moveToward(e)
    for (var i = 0; i < 8; i++) {
        if (useWeapon(e) != USE_SUCCESS) break
    }
} else {
    moveAwayFrom(e, 1)
}
"#;

fn data() -> GameData {
    GameData::load(Path::new("../../tests/fixtures/game-data.json")).unwrap()
}

fn setup() -> TuneSetup {
    TuneSetup {
        ai: "toy".into(),
        suite: "duel-public".into(),
        params: Vec::new(),
        opponents: Vec::new(),
        method: Method::Spsa(SpsaConfig {
            lr: 0.1,
            ..SpsaConfig::default()
        }),
        pairs: 8,
        budget: 12 * 16,
        seed: 7,
        confirm: Some(Confirm {
            test: lab_arena::stats::TestParams {
                sprt: lab_arena::stats::Sprt {
                    elo0: 0.0,
                    elo1: 10.0,
                    alpha: 0.05,
                    beta: 0.05,
                },
                two_sided: true,
                mirror: None,
            },
            max_pairs: 400,
        }),
    }
}

/// Plays a run; cancels after iteration `stop_after` when given.
fn drive(
    ledger: &mut Ledger,
    data: &GameData,
    run: Option<i64>,
    stop_after: Option<u32>,
    threads: usize,
) -> TuneOutcome {
    drive_setup(ledger, data, &setup(), run, stop_after, threads)
}

fn drive_setup(
    ledger: &mut Ledger,
    data: &GameData,
    setup: &TuneSetup,
    run: Option<i64>,
    stop_after: Option<u32>,
    threads: usize,
) -> TuneOutcome {
    let cancel = Cancel::new();
    let mut arena = Arena::new(ledger, data, threads, Mode::Interpreter, cancel.clone()).unwrap();
    let mut tuner = Tuner::new(&mut arena, &data.version, 8);
    let id = match run {
        Some(id) => id,
        None => tuner.create(setup).unwrap(),
    };
    tuner
        .drive(id, &mut |e| {
            if let TuneEvent::Iteration { k, .. } = e
                && Some(k) == stop_after
            {
                cancel.cancel();
            }
        })
        .unwrap()
}

/// A ledger with the toy AI and the public duel suite.
fn ledger(pg: &TempCluster) -> (Ledger, lab_ledger::AiRecord) {
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let bundle = AiBundle {
        files: [("main.ls".to_owned(), TOY.to_owned())].into(),
        entry: "main.ls".into(),
        version: 4,
        strict: false,
    };
    let (toy, _) = ledger.put_ai(&bundle, Some("toy"), None).unwrap();
    let suite = SuiteFile::read(Path::new("../../suites/duel-public.toml"))
        .unwrap()
        .resolve(None)
        .unwrap();
    ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    (ledger, toy)
}

#[test]
fn spsa_tunes_a_hesitant_ai_and_confirms_it() {
    let Some(pg) = TempCluster::or_skip("spsa_tunes_a_hesitant_ai_and_confirms_it") else {
        return;
    };
    let (mut ledger, toy) = ledger(&pg);
    let data = data();

    // Interrupted after iteration 4, then resumed on another thread count.
    let first = drive(&mut ledger, &data, None, Some(4), 3);
    assert_eq!(first.status, TuneStatus::Cancelled);
    let id = first.run_id;
    assert_eq!(ledger.tune_iterations(id).unwrap().len(), 5);
    let resumed = drive(&mut ledger, &data, Some(id), None, 2);
    assert_eq!(resumed.status, TuneStatus::Confirmed);

    let iterations = ledger.tune_iterations(id).unwrap();
    assert_eq!(iterations.len(), 12);
    assert!(iterations.iter().all(|i| i.fights == 16));
    let candidates = ledger.tune_candidates(id, 0).unwrap();
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].score + candidates[1].score, 1.0);

    // The tuned constant moved far from 0.05, and only the literal changed.
    let tuned = resumed.tuned.clone().unwrap();
    let aggression = tuned["AGGRESSION"].as_f64().unwrap();
    assert!(aggression > 0.3, "tuned to {aggression}");
    let tuned_bundle = ledger.ai_bundle(resumed.tuned_ai_id.unwrap()).unwrap();
    let t = Tunables::discover(&tuned_bundle).unwrap();
    assert_eq!(t.params[0].initial, aggression);
    assert_eq!(
        tuned_bundle.files["main.ls"],
        TOY.replace(
            "AGGRESSION = 0.05",
            &format!("AGGRESSION = {}", t.params[0].text)
        )
    );

    // Confirmed stronger than the original, on held-out pairs.
    let confirmation = resumed.confirmation.unwrap();
    assert_eq!(confirmation.verdict, Some(Verdict::AStronger));
    assert_eq!(confirmation.b_hash, toy.hash);
    let m = ledger.match_by_id(confirmation.match_id).unwrap();
    assert_eq!(m.params["first_pair"], lab_tune::HOLDOUT_FIRST_PAIR);
    let run = ledger.tune_run(id).unwrap();
    assert_eq!(run.status, TuneStatus::Confirmed);
    assert_eq!(run.confirm_match_id, Some(confirmation.match_id));

    // Resuming a finished run does nothing.
    let again = drive(&mut ledger, &data, Some(id), None, 1);
    assert_eq!(again.status, TuneStatus::Confirmed);
    assert_eq!(ledger.tune_iterations(id).unwrap().len(), 12);

    // Deterministic: the same seed without interruption gives the same tuned bundle.
    let straight = drive(&mut ledger, &data, None, None, 4);
    assert_eq!(straight.status, TuneStatus::Confirmed);
    assert_eq!(straight.tuned_ai_id, resumed.tuned_ai_id);
    assert_eq!(straight.tuned, Some(tuned));
}

#[test]
fn cem_against_the_original() {
    let Some(pg) = TempCluster::or_skip("cem_against_the_original") else {
        return;
    };
    let (mut ledger, toy) = ledger(&pg);
    let data = data();
    let cem = CemConfig {
        population: 4,
        ..CemConfig::for_dimension(1)
    };
    let setup = TuneSetup {
        method: Method::Cem(cem),
        opponents: vec!["toy".into()],
        budget: 4 * 4 * 16,
        confirm: None,
        ..setup()
    };
    let out = drive_setup(&mut ledger, &data, &setup, None, None, 2);
    assert_eq!(out.status, TuneStatus::Tuned);
    assert!(out.confirmation.is_none());
    let id = out.run_id;
    assert_eq!(ledger.tune_iterations(id).unwrap().len(), 4);
    let c = ledger.tune_candidates(id, 0).unwrap();
    assert_eq!(c.len(), 4);
    assert_eq!(c[0].label, "mean");
    // Every candidate played the original on the same pairs.
    for cand in &c {
        let m = ledger.match_by_id(cand.match_ids[0]).unwrap();
        assert_eq!((m.ai_b, m.params["first_pair"].as_u64()), (toy.id, None));
    }
    let c3 = ledger.tune_candidates(id, 3).unwrap();
    let m = ledger.match_by_id(c3[0].match_ids[0]).unwrap();
    assert_eq!(m.params["first_pair"], 3 * 8);
    let aggression = out.tuned.unwrap()["AGGRESSION"].as_f64().unwrap();
    assert!(aggression > 0.1, "tuned to {aggression}");
}
