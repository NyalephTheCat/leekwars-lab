//! AIs read from git revisions: a throwaway repository with a toy AI over a few commits.
//! Reading revisions needs `git` (skipped without it); storing them, PostgreSQL (skipped
//! without it).

use std::path::Path;
use std::process::Command;

use lab_ledger::cluster::TempCluster;
use lab_ledger::git::{self, RepoConfig};
use lab_ledger::{GateStatus, Ledger, NewGate};
use serde_json::json;

fn has_git() -> bool {
    Command::new("git")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git")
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
}

fn write(repo: &Path, path: &str, text: &str) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn commit(repo: &Path, message: &str, date: &str) {
    git(repo, &["add", "-A"]);
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["commit", "-q", "-m", message])
        .env("GIT_AUTHOR_NAME", "lab")
        .env("GIT_AUTHOR_EMAIL", "lab@example.invalid")
        .env("GIT_COMMITTER_NAME", "lab")
        .env("GIT_COMMITTER_EMAIL", "lab@example.invalid")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repository whose AI lives in `ai/`, over four commits:
/// 1. `ai/main.ls` + `ai/lib/u.ls` + `ai/README.md` + `docs/notes.md` (tag `v1`);
/// 2. only `docs/notes.md` and `ai/README.md` change;
/// 3. `ai/lib/u.ls` changes (tag `v2`);
/// 4. `ai/lib/u.ls` goes back to its first content.
fn toy_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    write(dir, "ai/main.ls", "include('lib/u.ls')\nsay(u)\n");
    write(dir, "ai/lib/u.ls", "var u = 1\n");
    write(dir, "ai/README.md", "toy\n");
    write(dir, "ai/.hidden.ls", "hidden\n");
    write(dir, "docs/notes.md", "one\n");
    commit(dir, "First AI", "2026-01-01T10:00:00+00:00");
    git(dir, &["tag", "v1"]);
    write(dir, "docs/notes.md", "two\n");
    write(dir, "ai/README.md", "toy, documented\n");
    commit(dir, "Notes only", "2026-01-02T10:00:00+00:00");
    write(dir, "ai/lib/u.ls", "var u = 2\n");
    commit(dir, "Change u", "2026-01-03T10:00:00+00:00");
    git(dir, &["tag", "v2"]);
    write(dir, "ai/lib/u.ls", "var u = 1\n");
    commit(dir, "Revert u", "2026-01-04T10:00:00+00:00");
}

fn config(dir: &Path) -> RepoConfig {
    RepoConfig::locate("toy", &dir.join("ai"), "main.ls").unwrap()
}

#[test]
fn revisions_read_without_checkout_and_dedupe() {
    if !has_git() {
        eprintln!("revisions_read_without_checkout_and_dedupe: no git, skipped");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    toy_repo(tmp.path());
    let cfg = config(tmp.path());
    assert_eq!(cfg.root, "ai");
    assert_eq!(cfg.path, tmp.path().canonicalize().unwrap());

    let (head, rev) = git::read_revision(&cfg, "HEAD").unwrap();
    assert_eq!(rev.commit.subject, "Revert u");
    assert!(!rev.dirty);
    // Only the AI's files: README, hidden files and files outside the root are left out.
    assert_eq!(
        head.files.keys().collect::<Vec<_>>(),
        ["lib/u.ls", "main.ls"]
    );
    let (v1, rev1) = git::read_revision(&cfg, "v1").unwrap();
    let (notes, _) = git::read_revision(&cfg, "HEAD~2").unwrap();
    let (v2, rev2) = git::read_revision(&cfg, "HEAD~1").unwrap();
    // Same AI files, same bundle.
    assert_eq!(v1.hash(), notes.hash());
    assert_eq!(v1.hash(), head.hash());
    assert_ne!(v1.hash(), v2.hash());
    assert_eq!(v2.files["lib/u.ls"], "var u = 2\n");
    assert!(rev1.commit.date.starts_with("2026-01-01T10:00:00"));
    assert_eq!(rev2.commit.subject, "Change u");
    assert!(git::read_revision(&cfg, "nope").is_err());
    assert!(git::read_revision(&cfg, "--output=x").is_err());

    // The history lists the commits changing the AI's files only.
    let history = git::history(&cfg, "HEAD", 10).unwrap();
    let subjects: Vec<&str> = history.iter().map(|c| c.subject.as_str()).collect();
    assert_eq!(subjects, ["Revert u", "Change u", "First AI"]);
    assert_eq!(git::history(&cfg, "HEAD", 1).unwrap().len(), 1);

    // The working tree: equal to HEAD, then dirty (the checkout is never touched).
    let (wt, wrev) = git::read_revision(&cfg, git::WORKTREE).unwrap();
    assert_eq!((wt.hash(), wrev.dirty), (head.hash(), false));
    write(tmp.path(), "ai/lib/new.ls", "var n = 3\n");
    write(tmp.path(), "docs/notes.md", "three\n");
    let (wt, wrev) = git::read_revision(&cfg, git::WORKTREE).unwrap();
    assert!(wrev.dirty);
    assert_eq!(wt.files["lib/new.ls"], "var n = 3\n");
    assert!(git::worktree_dirty(&cfg).unwrap());
    let (again, _) = git::read_revision(&cfg, "HEAD").unwrap();
    assert_eq!(again.hash(), head.hash());
}

#[test]
fn git_references_in_the_ledger() {
    if !has_git() {
        eprintln!("git_references_in_the_ledger: no git, skipped");
        return;
    }
    let Some(pg) = TempCluster::or_skip("git_references_in_the_ledger") else {
        return;
    };
    let mut ledger = Ledger::connect(&pg.conn_string()).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    toy_repo(tmp.path());

    // Unregistered name.
    assert!(ledger.ai("toy@HEAD").is_err());
    let cfg = config(tmp.path());
    assert!(ledger.put_repo(&cfg).unwrap());
    assert!(!ledger.put_repo(&cfg).unwrap());
    assert_eq!(ledger.repos().unwrap(), std::slice::from_ref(&cfg));

    let head = ledger.ai("toy@HEAD").unwrap();
    let v1 = ledger.ai("toy@v1").unwrap();
    let notes = ledger.ai("toy@HEAD~2").unwrap();
    let v2 = ledger.ai("toy@v2").unwrap();
    assert_eq!(head.id, v1.id);
    assert_eq!(notes.id, v1.id);
    assert_ne!(v2.id, v1.id);
    // Labelled by the oldest commit with those files.
    let first = git::resolve(&cfg.path, "v1").unwrap();
    assert_eq!(v1.label(), format!("toy@{}", first.short()));
    assert_eq!(v1.names, Vec::<String>::new());
    let sources = ledger.ai_sources(v1.id).unwrap();
    assert_eq!(sources.len(), 3);
    assert_eq!(sources[0].commit, first.hash);
    assert_eq!(sources[0].subject.as_deref(), Some("First AI"));
    assert_eq!(sources[0].repo.as_deref(), Some("toy"));
    // The same files through a path reference: the same bundle, the registered settings.
    let by_path = ledger
        .ai(&format!("git:{}@v1", tmp.path().join("ai").display()))
        .unwrap();
    assert_eq!(by_path.id, v1.id);
    // Bundles keep the repository layout and read back.
    let bundle = ledger.ai_bundle(v2.id).unwrap();
    assert_eq!(bundle.entry, "main.ls");
    assert_eq!(bundle.files["lib/u.ls"], "var u = 2\n");

    // Commits already read.
    let history = git::history(&cfg, "HEAD", 10).unwrap();
    let hashes: Vec<String> = history.iter().map(|c| c.hash.clone()).collect();
    let known = ledger.commit_bundles(&cfg, &hashes).unwrap();
    assert_eq!(known.len(), 3);
    assert_eq!(known[&hashes[1]], v2.id);

    // Working tree: a new bundle marked dirty.
    write(
        tmp.path(),
        "ai/main.ls",
        "include('lib/u.ls')\nsay(u + 1)\n",
    );
    let wt = ledger.ai("toy@worktree").unwrap();
    assert_ne!(wt.id, head.id);
    assert!(wt.label().ends_with("+dirty"), "{}", wt.label());

    // The accepted lineage.
    assert!(ledger.ai("toy@accepted").is_err());
    let a1 = ledger
        .accept("toy", v1.id, Some(&first.hash), None, &[], Some("by hand"))
        .unwrap();
    assert_eq!(a1.subject.as_deref(), Some("First AI"));
    assert_eq!(ledger.ai("toy@accepted").unwrap().id, v1.id);
    let gate = ledger
        .create_gate(&NewGate {
            name: "toy".into(),
            candidate: v2.id,
            candidate_rev: Some("v2".into()),
            candidate_commit: None,
            baseline: Some(v1.id),
            suite_ids: vec![],
            params: json!({}),
        })
        .unwrap();
    ledger
        .finish_gate(gate, GateStatus::Accepted, &[], &json!({"reason": "test"}))
        .unwrap();
    ledger
        .accept("toy", v2.id, None, Some(gate), &[], None)
        .unwrap();
    let lineage = ledger.accepted("toy").unwrap();
    assert_eq!(
        lineage.iter().map(|a| a.ai_id).collect::<Vec<_>>(),
        [v2.id, v1.id]
    );
    assert_eq!(lineage[0].gate_id, Some(gate));
    assert_eq!(ledger.ai("toy@accepted").unwrap().id, v2.id);
    let gates = ledger.gates(Some("toy"), None, 10).unwrap();
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0].status, "accepted");
    assert_eq!(
        gates[0].baseline_label.as_deref(),
        Some(v1.label().as_str())
    );
    assert_eq!(ledger.gates(None, Some(v1.id), 10).unwrap().len(), 0);

    // Unregistering keeps bundles and lineage.
    assert!(ledger.remove_repo("toy").unwrap());
    assert!(ledger.ai("toy@HEAD").is_err());
    assert_eq!(ledger.ai_by_id(v2.id).unwrap().id, v2.id);
    assert_eq!(ledger.accepted("toy").unwrap().len(), 2);
}
