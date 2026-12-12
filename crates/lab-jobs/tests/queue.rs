//! Job queue semantics on a throwaway PostgreSQL cluster (skipped without PostgreSQL): claim
//! exclusivity under concurrent workers, lease expiry and retry, at most one result per job,
//! engine version refusal, and game data handed to workers through the ledger.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use lab_arena::GameData;
use lab_jobs::data::DataCache;
use lab_ledger::cluster::TempCluster;
use lab_ledger::{
    AiBundle, DataVersion, EngineVersion, FightRow, JobFilter, JobState, Ledger, MatchKind, NewJob,
    NewMatch, NewWorker,
};
use serde_json::json;

/// What every job of these tests refers to.
struct Setup {
    ai_a: i64,
    ai_b: i64,
    suite_id: i32,
    data: i32,
    engine: i32,
    other_engine: i32,
    match_id: i64,
}

fn setup(ledger: &mut Ledger) -> Setup {
    let ai = |ledger: &mut Ledger, code: &str| {
        let bundle = AiBundle {
            files: [("main.ls".to_owned(), code.to_owned())].into(),
            entry: "main.ls".into(),
            version: 4,
            strict: false,
        };
        ledger.put_ai(&bundle, None, None).unwrap().0.id
    };
    let ai_a = ai(ledger, "var a = 1");
    let ai_b = ai(ledger, "var b = 2");
    let (suite, _) = ledger
        .put_suite("s", "abcdef01", "solo", &json!({}), None)
        .unwrap();
    let data = ledger
        .data_version_id(&DataVersion {
            master_version: "test".into(),
            data_sha256: "00".repeat(32),
            fetched_at: None,
        })
        .unwrap();
    let engine = ledger
        .engine_version_id(&EngineVersion {
            components: json!({ "engine": "one" }),
        })
        .unwrap();
    let other_engine = ledger
        .engine_version_id(&EngineVersion {
            components: json!({ "engine": "two" }),
        })
        .unwrap();
    let match_id = ledger
        .create_match(&NewMatch {
            kind: MatchKind::Fixed,
            ai_a,
            ai_b,
            suite_id: suite.id,
            data_version_id: data,
            engine_version_id: engine,
            ai_mode: "jit".into(),
            threads: 0,
            params: json!({}),
        })
        .unwrap();
    Setup {
        ai_a,
        ai_b,
        suite_id: suite.id,
        data,
        engine,
        other_engine,
        match_id,
    }
}

fn job(s: &Setup, first_pair: i32, engine: i32, max_attempts: i32) -> NewJob {
    NewJob {
        match_id: Some(s.match_id),
        ai_a: s.ai_a,
        ai_b: s.ai_b,
        suite_id: s.suite_id,
        first_pair,
        pairs: 2,
        ai_mode: "jit".into(),
        data_version_id: s.data,
        engine_version_id: engine,
        priority: 0,
        max_attempts,
    }
}

fn worker(ledger: &mut Ledger, engine: i32, name: &str) -> i64 {
    ledger
        .register_worker(&NewWorker {
            name: name.into(),
            pid: 1,
            engine_version_id: engine,
            threads: 1,
        })
        .unwrap()
}

fn rows(s: &Setup, first_pair: i32, winner: i16) -> Vec<FightRow> {
    (0..4)
        .map(|k| {
            let swapped = k % 2 == 1;
            FightRow {
                pair_index: first_pair + k / 2,
                swapped,
                seed: 7,
                fight_type: "solo".into(),
                ai_side1: if swapped { s.ai_b } else { s.ai_a },
                ai_side2: if swapped { s.ai_a } else { s.ai_b },
                winner,
                turns: 3,
                ops: [1, 2],
                runs: [1, 1],
                max_ops: [1, 2],
                errors: [0, 0],
                duration_us: 10,
                ranks: None,
                chests: None,
            }
        })
        .collect()
}

fn state(ledger: &mut Ledger, id: i64) -> JobState {
    ledger.job_progress(&[id]).unwrap()[0].state
}

#[test]
fn concurrent_claims_never_share_a_job() {
    let Some(pg) = TempCluster::or_skip("concurrent_claims_never_share_a_job") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let s = setup(&mut ledger);
    let jobs: Vec<NewJob> = (0..60).map(|i| job(&s, 2 * i, s.engine, 3)).collect();
    let ids = ledger.enqueue_jobs(&jobs).unwrap();
    // Queuing the same pairs again adds nothing.
    assert_eq!(ledger.enqueue_jobs(&jobs[..5]).unwrap(), ids[..5]);

    let conn = pg.conn_string();
    let claimed: Vec<Vec<i64>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|w| {
                let conn = conn.clone();
                let engine = s.engine;
                scope.spawn(move || {
                    let mut ledger = Ledger::connect(&conn).unwrap();
                    let id = worker(&mut ledger, engine, &format!("w{w}"));
                    let mut mine = Vec::new();
                    loop {
                        let got = ledger.claim_jobs(id, engine, 3, None, 60.0).unwrap();
                        if got.is_empty() {
                            break mine;
                        }
                        mine.extend(got.iter().map(|j| j.lease.job_id));
                    }
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let all: Vec<i64> = claimed.iter().flatten().copied().collect();
    let unique: BTreeSet<i64> = all.iter().copied().collect();
    assert_eq!(all.len(), 60, "every job claimed once");
    assert_eq!(unique, ids.iter().copied().collect());
    assert!(claimed.iter().filter(|c| !c.is_empty()).count() >= 2);
}

#[test]
fn expired_leases_are_retried_and_results_written_once() {
    let Some(pg) = TempCluster::or_skip("expired_leases_are_retried_and_results_written_once")
    else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let s = setup(&mut ledger);
    let id = ledger.enqueue_jobs(&[job(&s, 0, s.engine, 2)]).unwrap()[0];
    let w1 = worker(&mut ledger, s.engine, "lost");
    let w2 = worker(&mut ledger, s.engine, "alive");

    // w1 claims with a short lease and goes silent; nobody else can claim meanwhile.
    let first = ledger.claim_jobs(w1, s.engine, 1, None, 0.3).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].lease.attempt, 1);
    assert!(
        ledger
            .claim_jobs(w2, s.engine, 1, None, 60.0)
            .unwrap()
            .is_empty()
    );
    std::thread::sleep(Duration::from_millis(500));

    // Expired: w2 gets it, as a second attempt.
    let second = ledger.claim_jobs(w2, s.engine, 1, None, 60.0).unwrap();
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].lease.job_id, id);
    assert_eq!(second[0].lease.attempt, 2);

    // w1 comes back late: its result is refused; w2's is stored; a second write is refused.
    assert!(
        !ledger
            .complete_job(&first[0].lease, &rows(&s, 0, 2))
            .unwrap()
    );
    assert_eq!(
        ledger.heartbeat(w1, 60.0).unwrap(),
        0,
        "w1 holds nothing now"
    );
    assert!(
        ledger
            .complete_job(&second[0].lease, &rows(&s, 0, 1))
            .unwrap()
    );
    assert!(
        !ledger
            .complete_job(&second[0].lease, &rows(&s, 0, 0))
            .unwrap()
    );
    assert!(!ledger.fail_job(&second[0].lease, "late").unwrap());
    assert_eq!(state(&mut ledger, id), JobState::Done);
    assert_eq!(ledger.job_result(id).unwrap(), Some(rows(&s, 0, 1)));
    assert!(
        ledger
            .claim_jobs(w1, s.engine, 1, None, 60.0)
            .unwrap()
            .is_empty()
    );
    let w = ledger.workers(true).unwrap();
    let alive = w.iter().find(|w| w.id == w2).unwrap();
    assert_eq!((alive.jobs_done, alive.fights_done), (1, 4));
    assert_eq!(ledger.clear_job_results(s.match_id).unwrap(), 1);
    assert_eq!(ledger.job_result(id).unwrap(), None);
}

#[test]
fn heartbeats_keep_leases_and_lost_jobs_fail_after_their_attempts() {
    let Some(pg) = TempCluster::or_skip("heartbeats_keep_leases_and_lost_jobs_fail") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let s = setup(&mut ledger);
    let ids = ledger
        .enqueue_jobs(&[job(&s, 0, s.engine, 1), job(&s, 2, s.engine, 1)])
        .unwrap();
    let w1 = worker(&mut ledger, s.engine, "w1");
    let w2 = worker(&mut ledger, s.engine, "w2");
    let held = ledger.claim_jobs(w1, s.engine, 2, None, 0.3).unwrap();
    assert_eq!(held.len(), 2);
    // A heartbeat extends both leases: nothing to claim after the first lease would expire.
    assert_eq!(ledger.heartbeat(w1, 60.0).unwrap(), 2);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        ledger
            .claim_jobs(w2, s.engine, 2, None, 60.0)
            .unwrap()
            .is_empty()
    );

    // Released (a worker stopping): claimable again, the claim not counted.
    assert!(ledger.release_job(&held[0].lease).unwrap());
    let again = ledger.claim_jobs(w2, s.engine, 2, None, 0.2).unwrap();
    assert_eq!(again.len(), 1);
    assert_eq!((again[0].lease.job_id, again[0].lease.attempt), (ids[0], 1));

    // Lost on its only attempt: failed at the next claim, never claimed again.
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        ledger
            .claim_jobs(w1, s.engine, 2, None, 60.0)
            .unwrap()
            .is_empty()
    );
    assert_eq!(state(&mut ledger, ids[0]), JobState::Failed);
    let listed = ledger
        .jobs(
            &JobFilter {
                states: vec![JobState::Failed],
                ..JobFilter::default()
            },
            10,
        )
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0]
            .error
            .as_deref()
            .unwrap()
            .contains("lease expired")
    );

    // Retried by hand: pending with its attempts reset.
    let filter = JobFilter {
        ids: vec![ids[0]],
        ..JobFilter::default()
    };
    assert_eq!(ledger.retry_jobs(&filter).unwrap(), 1);
    let retried = ledger.claim_jobs(w2, s.engine, 2, None, 60.0).unwrap();
    assert_eq!(
        (retried[0].lease.job_id, retried[0].lease.attempt),
        (ids[0], 1)
    );

    // Cancelled while running: the worker's result is refused.
    assert_eq!(ledger.cancel_jobs(&filter).unwrap(), 1);
    assert!(
        !ledger
            .complete_job(&retried[0].lease, &rows(&s, 0, 1))
            .unwrap()
    );
    assert_eq!(state(&mut ledger, ids[0]), JobState::Cancelled);
    assert_eq!(ledger.purge_jobs(&filter).unwrap(), 1);
    assert_eq!(ledger.job_progress(&ids).unwrap().len(), 1);
}

#[test]
fn workers_refuse_other_engine_versions() {
    let Some(pg) = TempCluster::or_skip("workers_refuse_other_engine_versions") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let s = setup(&mut ledger);
    ledger
        .enqueue_jobs(&[
            job(&s, 0, s.other_engine, 3),
            job(&s, 2, s.other_engine, 3),
            job(&s, 4, s.engine, 3),
        ])
        .unwrap();
    let w = worker(&mut ledger, s.engine, "w");
    let got = ledger.claim_jobs(w, s.engine, 10, None, 60.0).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].first_pair, 4);
    assert!(
        ledger
            .claim_jobs(w, s.engine, 10, None, 60.0)
            .unwrap()
            .is_empty()
    );
    let refused = ledger.refused_jobs(s.engine).unwrap();
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0].2, 2);
    let other = EngineVersion {
        components: json!({ "engine": "two" }),
    };
    assert_eq!(refused[0].0, other.key());
    // A worker of that other build takes them.
    let w2 = worker(&mut ledger, s.other_engine, "w2");
    assert_eq!(
        ledger
            .claim_jobs(w2, s.other_engine, 10, None, 60.0)
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn workers_load_game_data_from_the_ledger() {
    let Some(pg) = TempCluster::or_skip("workers_load_game_data_from_the_ledger") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let fixture = Path::new("../../tests/fixtures/game-data.json");
    let data = GameData::load(fixture).unwrap();
    let id = ledger.data_version_id(&data.version).unwrap();
    let cache = tempfile::tempdir().unwrap();
    let mut workers = DataCache::new(cache.path());
    // Not uploaded yet: a clear error.
    let e = workers.get(&mut ledger, id).unwrap_err().to_string();
    assert!(e.contains("no game data in the ledger"), "{e}");
    // Wrong bytes are refused; the right ones stored once.
    assert!(ledger.put_data_blob(id, b"{}").is_err());
    let bytes = lab_jobs::data::data_bytes(&data).unwrap();
    ledger.put_data_blob(id, &bytes).unwrap();
    ledger.put_data_blob(id, &bytes).unwrap();
    let mut workers = DataCache::new(cache.path());
    let loaded = workers.get(&mut ledger, id).unwrap();
    assert_eq!(loaded.version, data.version);
    let file = cache
        .path()
        .join(format!("{}.json", data.version.data_sha256));
    assert_eq!(std::fs::read(file).unwrap(), bytes);
}
