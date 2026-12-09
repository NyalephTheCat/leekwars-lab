//! Git-versioned AIs and the regression gate end to end through the `lab` binary (skipped
//! without git or PostgreSQL): a throwaway repository with a toy AI over four commits, quick
//! fights on the public duel suite.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use lab_ledger::cluster::TempCluster;
use serde_json::Value;

const LAB: &str = env!("CARGO_BIN_EXE_lab");

const MAIN: &str = "// @version:4\ninclude(\"act.ls\")\nact()\n";

/// Backs away.
const IDLE: &str = "function act() {\n    moveAwayFrom(getNearestEnemy(), 1)\n}\n";

/// Always attacks.
const FIGHTER: &str = r#"function act() {
    var e = getNearestEnemy()
    var ws = getWeapons()
    if (getWeapon() == null && count(ws) > 0) setWeapon(ws[0])
    moveToward(e)
    for (var i = 0; i < 8; i++) {
        if (useWeapon(e) != USE_SUCCESS) break
    }
}
"#;

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn git(repo: &Path, args: &[&str]) -> String {
    git_at(repo, args, "2026-01-01T00:00:00+00:00")
}

/// `git` with author and committer dates.
fn git_at(repo: &Path, args: &[&str], date: &str) -> String {
    let out = Command::new("git")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_AUTHOR_NAME", "lab")
        .env("GIT_AUTHOR_EMAIL", "lab@example.invalid")
        .env("GIT_COMMITTER_NAME", "lab")
        .env("GIT_COMMITTER_EMAIL", "lab@example.invalid")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit(repo: &Path, files: &[(&str, &str)], message: &str) -> String {
    for (path, text) in files {
        std::fs::write(repo.join(path), text).unwrap();
    }
    git(repo, &["add", "-A"]);
    // One commit per day: labels name the oldest commit of a bundle.
    let day = git(repo, &["rev-list", "--all", "--count"])
        .parse::<u32>()
        .unwrap_or(0)
        + 1;
    let date = format!("2026-01-{day:02}T10:00:00+00:00");
    git_at(repo, &["commit", "-q", "-m", message], &date);
    git(repo, &["rev-parse", "HEAD"])
}

fn lab(db: &str, cache: &Path, args: &[&str]) -> Output {
    Command::new(LAB)
        .arg("--db")
        .arg(db)
        .arg("--json")
        .args(args)
        .env("XDG_CACHE_HOME", cache)
        .env_remove("LEEKWARS_LAB_DB")
        .output()
        .unwrap()
}

fn parse(out: &Output, what: &str) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "{what}: {e}: {}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

fn run(db: &str, cache: &Path, args: &[&str]) -> Value {
    let out = lab(db, cache, args);
    assert!(
        out.status.success(),
        "{} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
    parse(&out, &args.join(" "))
}

#[test]
fn git_versions_and_the_regression_gate() {
    if Command::new("git").arg("--version").output().is_err() {
        eprintln!("git_versions_and_the_regression_gate: no git, skipped");
        return;
    }
    let Some(pg) = TempCluster::or_skip("git_versions_and_the_regression_gate") else {
        return;
    };
    let db = pg.conn_string();
    let tmp = tempfile::tempdir().unwrap();
    let cache = tmp.path().join("cache");
    let repo = tmp.path().join("toy");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let c1 = commit(
        &repo,
        &[("main.ls", MAIN), ("act.ls", IDLE), ("README.md", "toy\n")],
        "Idle toy",
    );
    let _c2 = commit(&repo, &[("README.md", "toy AI\n")], "Document it");
    let c3 = commit(&repo, &[("act.ls", FIGHTER)], "Fight");
    git(&repo, &["tag", "v2"]);
    let c4 = commit(&repo, &[("act.ls", IDLE)], "Back to idle");
    let suite = root().join("suites/duel-public.toml");
    run(&db, &cache, &["suite", "add", suite.to_str().unwrap()]);
    let data = root().join("tests/fixtures/game-data.json");
    let data = data.to_str().unwrap();

    // Register: HEAD reads, with the repository's layout.
    let added = run(
        &db,
        &cache,
        &[
            "ai",
            "repo",
            "add",
            "toy",
            repo.to_str().unwrap(),
            "--entry",
            "main.ls",
        ],
    );
    assert_eq!(added["created"], true);
    assert_eq!(added["head"]["revision"]["commit"]["hash"], c4.as_str());
    assert_eq!(added["head"]["ai"]["files"], 2);

    // Versions: commits touching the AI's files, bundles on request; same files, same bundle.
    let versions = run(&db, &cache, &["ai", "versions", "toy", "--bundle"]);
    let commits = versions["commits"].as_array().unwrap();
    let listed: Vec<&str> = commits
        .iter()
        .map(|c| c["commit"].as_str().unwrap())
        .collect();
    assert_eq!(listed, [c4.as_str(), c3.as_str(), c1.as_str()]);
    assert_eq!(commits[0]["bundle"], commits[2]["bundle"]);
    assert_ne!(commits[0]["bundle"], commits[1]["bundle"]);
    assert_eq!(versions["worktree_dirty"], false);

    // A match between revisions, labelled by commit.
    let m = run(
        &db,
        &cache,
        &[
            "match",
            "toy@HEAD",
            "toy@HEAD~1",
            "--suite",
            "duel-public",
            "--fixed",
            "2",
            "--jit",
            "--data",
            data,
        ],
    );
    assert_eq!(m["a"], format!("toy@{}", &c1[..7]));
    assert_eq!(m["b"], format!("toy@{}", &c3[..7]));
    assert_eq!(m["fights"], 4);

    // A scorecard against several revisions (comma-separated) and a git: path.
    let path_ref = format!("git:{}@HEAD~3", repo.display());
    let card = run(
        &db,
        &cache,
        &[
            "scorecard",
            "toy@v2",
            "--vs",
            &format!("toy@HEAD,{path_ref}"),
            "--suite",
            "duel-public",
            "--pairs",
            "1",
            "--jit",
            "--data",
            data,
        ],
    );
    assert!(card["scorecard_id"].as_i64().is_some());

    // The gate: no baseline yet.
    let gate_args = |rev: &str| -> Vec<String> {
        [
            "gate",
            "toy",
            "--rev",
            rev,
            "--suites",
            "duel-public",
            "--max-fights",
            "2000",
            "--jit",
            "--data",
            data,
        ]
        .map(str::to_owned)
        .to_vec()
    };
    let none = lab(&db, &cache, &refs(&gate_args("HEAD")));
    assert!(!none.status.success());
    assert!(String::from_utf8_lossy(&none.stderr).contains("--accept"));

    // Baseline by hand: the first commit.
    let accepted = run(
        &db,
        &cache,
        &["gate", "toy", "--accept", "--rev", &c1[..10]],
    );
    assert_eq!(accepted["changed"], true);
    assert_eq!(accepted["accepted"]["commit"], c1.as_str());

    // The fighter is better: accepted, recorded with its match.
    let better = run(&db, &cache, &refs(&gate_args("v2")));
    assert_eq!(better["status"], "accepted", "{better:#}");
    assert_eq!(better["suites"][0]["outcome"], "better");
    let match_ids = better["match_ids"].as_array().unwrap();
    assert_eq!(match_ids.len(), 1);
    assert_eq!(better["accepted"]["match_ids"], better["match_ids"]);

    // Back to idle (the same bundle as the first commit): a regression, exit code 2.
    let out = lab(&db, &cache, &refs(&gate_args("HEAD")));
    assert_eq!(out.status.code(), Some(2));
    let worse = parse(&out, "gate HEAD");
    assert_eq!(worse["status"], "rejected");
    assert_eq!(worse["suites"][0]["outcome"], "worse");

    // The accepted version again: nothing to play.
    let same = run(&db, &cache, &refs(&gate_args(&c3)));
    assert_eq!(same["status"], "unchanged");

    // Status: the lineage newest first, and the gates.
    let status = run(&db, &cache, &["gate", "toy", "--status"]);
    let lineage = status["accepted"].as_array().unwrap();
    assert_eq!(lineage.len(), 2);
    assert_eq!(lineage[0]["commit"], c3.as_str());
    assert_eq!(lineage[0]["subject"], "Fight");
    assert_eq!(lineage[1]["commit"], c1.as_str());
    let gates: Vec<&str> = status["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["status"].as_str().unwrap())
        .collect();
    assert_eq!(gates, ["unchanged", "rejected", "accepted"]);
    // `toy@accepted` names the current baseline.
    let accepted_now = run(
        &db,
        &cache,
        &[
            "match",
            "toy@accepted",
            "toy@HEAD",
            "--suite",
            "duel-public",
            "--fixed",
            "1",
            "--jit",
            "--data",
            data,
        ],
    );
    assert_eq!(accepted_now["a"], format!("toy@{}", &c3[..7]));
    let versions = run(&db, &cache, &["ai", "versions", "toy"]);
    assert_eq!(versions["commits"][1]["current"], true);
    assert_eq!(versions["commits"][1]["last_gate"]["status"], "unchanged");

    // Uncommitted changes are their own version.
    std::fs::write(repo.join("act.ls"), FIGHTER).unwrap();
    let versions = run(&db, &cache, &["ai", "versions", "toy"]);
    assert_eq!(versions["worktree_dirty"], true);
    let list = run(&db, &cache, &["ai", "list"]);
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|a| a["source"] == format!("toy@{}", &c3[..7]))
    );
}
