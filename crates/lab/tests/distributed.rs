//! A distributed match end to end (skipped without PostgreSQL): the `lab` binary as the
//! coordinator (`lab match --distributed`) and three `lab worker` processes on a throwaway
//! cluster, on the public duel suite (and two workers on the public battle-royale suite). The match must give exactly what the same match gives
//! locally: verdict, counts and every stored fight row (but its wall time).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use lab_ledger::cluster::TempCluster;
use lab_ledger::{FightQuery, FightRow, JobFilter, JobState, Ledger, Versions};
use serde_json::Value;

const LAB: &str = env!("CARGO_BIN_EXE_lab");

/// Always attacks.
const FIGHTER: &str = r#"// @version:4
var e = getNearestEnemy()
var ws = getWeapons()
if (getWeapon() == null && count(ws) > 0) setWeapon(ws[0])
moveToward(e)
for (var i = 0; i < 8; i++) {
    if (useWeapon(e) != USE_SUCCESS) break
}
"#;

/// Attacks one turn in four, else backs away.
const HESITANT: &str = r#"// @version:4
var e = getNearestEnemy()
if (rand() < 0.25) {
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

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn lab(db: &str, cache: &Path) -> Command {
    let mut c = Command::new(LAB);
    c.arg("--db")
        .arg(db)
        .arg("--json")
        .env("XDG_CACHE_HOME", cache)
        .env_remove("LEEKWARS_LAB_DB");
    c
}

fn json(out: Output, what: &str) -> Value {
    assert!(
        out.status.success(),
        "{what} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{what}: {e}: {}", String::from_utf8_lossy(&out.stdout)))
}

fn run(db: &str, cache: &Path, args: &[&str]) -> Value {
    json(lab(db, cache).args(args).output().unwrap(), &args.join(" "))
}

fn add_ai(db: &str, cache: &Path, dir: &Path, name: &str, code: &str) {
    let d = dir.join(name);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join("main.ls"), code).unwrap();
    run(
        db,
        cache,
        &["ai", "add", d.to_str().unwrap(), "--name", name],
    );
}

/// Fight rows of a match, wall time zeroed.
fn rows(ledger: &mut Ledger, match_id: i64) -> Vec<FightRow> {
    ledger
        .fights(
            &FightQuery {
                match_ids: Some(vec![match_id]),
                ..FightQuery::default()
            },
            Versions::Strict,
        )
        .unwrap()
        .into_iter()
        .map(|f| FightRow {
            duration_us: 0,
            ..f.fight
        })
        .collect()
}

#[test]
fn distributed_match_equals_local_match() {
    let Some(pg) = TempCluster::or_skip("distributed_match_equals_local_match") else {
        return;
    };
    let db = pg.conn_string();
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    add_ai(&db, &cache, tmp.path(), "fighter", FIGHTER);
    add_ai(&db, &cache, tmp.path(), "hesitant", HESITANT);
    let suite = root().join("suites/duel-public.toml");
    run(&db, &cache, &["suite", "add", suite.to_str().unwrap()]);
    let data = root().join("tests/fixtures/game-data.json");
    let common = [
        "match",
        "fighter",
        "hesitant",
        "--suite",
        "duel-public",
        "--jit",
        "--max-fights",
        "300",
        "--round",
        "6",
        "--data",
        data.to_str().unwrap(),
    ];

    let local = run(&db, &cache, &[&common[..], &["--threads", "2"]].concat());

    // Distributed: the coordinator queues jobs of 2 pairs; three workers play them.
    let coordinator = lab(&db, &cache)
        .args([&common[..], &["--distributed", "--job-pairs", "2"]].concat())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let workers: Vec<Child> = (0..3)
        .map(|i| {
            lab(&db, &cache)
                .args(["worker", "--threads", "2", "--name", &format!("w{i}")])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let distributed = json(coordinator.wait_with_output().unwrap(), "distributed match");
    // Ctrl-C: workers give their jobs back and exit cleanly.
    for w in &workers {
        let status = Command::new("kill")
            .args(["-INT", &w.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }
    let stats: Vec<Value> = workers
        .into_iter()
        .map(|w| json(w.wait_with_output().unwrap(), "worker"))
        .collect();

    for key in [
        "status",
        "verdict",
        "pairs",
        "fights",
        "wins",
        "draws",
        "losses",
        "pentanomial",
        "estimate",
        "llr",
        "a_ops_per_turn",
        "b_ops_per_turn",
        "data_version",
        "engine_version",
    ] {
        assert_eq!(local[key], distributed[key], "{key}");
    }
    assert_eq!(local["status"], "decided");
    assert_eq!(distributed["threads"], 0);

    let mut ledger = Ledger::connect(&db).unwrap();
    let a = rows(&mut ledger, local["match_id"].as_i64().unwrap());
    let match_id = distributed["match_id"].as_i64().unwrap();
    let b = rows(&mut ledger, match_id);
    assert_eq!(a.len() as u64, local["fights"].as_u64().unwrap());
    assert_eq!(a, b, "same fights, locally and on workers");
    let m = ledger.match_by_id(match_id).unwrap();
    assert_eq!(m.params["distributed"], true);

    // Every job of the match is finished; results were moved into the fights; work queued
    // ahead of the decision was cancelled or discarded; nothing failed.
    let jobs = ledger
        .jobs(
            &JobFilter {
                match_id: Some(match_id),
                ..JobFilter::default()
            },
            1000,
        )
        .unwrap();
    assert!(jobs.iter().all(|j| j.state.is_finished()), "{jobs:?}");
    assert!(jobs.iter().all(|j| j.state != JobState::Failed));
    let done: i64 = jobs
        .iter()
        .filter(|j| j.state == JobState::Done)
        .map(|j| i64::from(j.pairs))
        .sum();
    assert!(done as u64 >= local["pairs"].as_u64().unwrap());
    for j in &jobs {
        assert_eq!(ledger.job_result(j.id).unwrap(), None);
    }
    let fights: u64 = stats.iter().map(|s| s["fights"].as_u64().unwrap()).sum();
    assert!(fights >= 2 * done as u64, "{stats:?}");
    assert!(
        stats
            .iter()
            .filter(|s| s["jobs"].as_u64().unwrap() > 0)
            .count()
            >= 2,
        "work shared between workers: {stats:?}"
    );
    let workers = ledger.workers(true).unwrap();
    assert_eq!(workers.len(), 3);
    assert!(workers.iter().all(|w| w.stopped_at.is_some()));

    // The queue commands.
    let status = run(&db, &cache, &["jobs", "status", "--all"]);
    assert_eq!(status["workers"].as_array().unwrap().len(), 3);
    let m = match_id.to_string();
    let listed = run(
        &db,
        &cache,
        &["jobs", "list", "--match", &m, "--limit", "1000"],
    );
    assert_eq!(listed.as_array().unwrap().len(), jobs.len());
    let purged = run(&db, &cache, &["jobs", "purge", "--match", &m, "--workers"]);
    assert_eq!(purged["jobs"].as_u64().unwrap(), jobs.len() as u64);
    assert_eq!(purged["workers"], 3);
    let empty = run(&db, &cache, &["jobs", "list", "--match", &m]);
    assert!(empty.as_array().unwrap().is_empty());
}

#[test]
fn distributed_royale_equals_local_royale() {
    let Some(pg) = TempCluster::or_skip("distributed_royale_equals_local_royale") else {
        return;
    };
    let db = pg.conn_string();
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    add_ai(&db, &cache, tmp.path(), "fighter", FIGHTER);
    add_ai(&db, &cache, tmp.path(), "hesitant", HESITANT);
    let suite = root().join("suites/royale-public.toml");
    run(&db, &cache, &["suite", "add", suite.to_str().unwrap()]);
    let data = root().join("tests/fixtures/game-data.json");
    let common = [
        "match",
        "fighter",
        "hesitant",
        "--suite",
        "royale-public",
        "--jit",
        "--fixed",
        "4",
        "--round",
        "2",
        "--data",
        data.to_str().unwrap(),
    ];
    let local = run(&db, &cache, &[&common[..], &["--threads", "2"]].concat());
    let coordinator = lab(&db, &cache)
        .args([&common[..], &["--distributed", "--job-pairs", "1"]].concat())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let workers: Vec<Child> = (0..2)
        .map(|i| {
            lab(&db, &cache)
                .args(["worker", "--threads", "2", "--name", &format!("r{i}")])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let distributed = json(
        coordinator.wait_with_output().unwrap(),
        "distributed royale",
    );
    for w in &workers {
        let status = Command::new("kill")
            .args(["-INT", &w.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
    }
    for w in workers {
        json(w.wait_with_output().unwrap(), "worker");
    }
    for key in [
        "fight_type",
        "pairs",
        "wins",
        "draws",
        "losses",
        "pentanomial",
        "scores",
        "royale",
        "estimate",
    ] {
        assert_eq!(local[key], distributed[key], "{key}");
    }
    assert_eq!(local["fight_type"], "battle_royale");
    assert_eq!(local["royale"]["players"], 8);
    let mut ledger = Ledger::connect(&db).unwrap();
    let a = rows(&mut ledger, local["match_id"].as_i64().unwrap());
    let b = rows(&mut ledger, distributed["match_id"].as_i64().unwrap());
    assert_eq!(a.len(), 8);
    assert!(
        a.iter()
            .all(|f| f.ranks.as_ref().is_some_and(|r| r.len() == 8))
    );
    assert_eq!(a, b, "same royales and ranks, locally and on workers");
}
