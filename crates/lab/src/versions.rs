//! `lab ai repo`, `lab ai versions` and `lab gate`: AIs read from git revisions and the
//! regression gate of an AI's accepted lineage (docs/versions.md).

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lab_arena::gate::{Gate, GateEvent, GateParams, run_gate};
use lab_ledger::git::{self, GitRef, RepoConfig};
use lab_ledger::{GateStatus, Ledger};
use serde_json::json;

use crate::{RunArgs, arena, load_data, print, round};

#[derive(Subcommand)]
pub enum RepoAction {
    /// Register (or update) a git repository whose revisions are AIs: `<name>@<rev>`.
    Add {
        /// Name (`sprout` → `sprout@HEAD`, `sprout@v1`…).
        name: String,
        /// The repository, or the AI's folder inside one (its root).
        path: PathBuf,
        /// Entry file, relative to the AI's folder.
        #[arg(long, default_value = "main.ls")]
        entry: String,
        /// Patterns of the AI's files relative to its folder (`*`, `?`, `**`); repeat or
        /// separate with commas. Default: `**/*.ls`.
        #[arg(long, value_delimiter = ',')]
        include: Vec<String>,
        /// LeekScript version (default: `// @version:N` of the entry file, else 4).
        #[arg(long)]
        version: Option<u8>,
        /// Strict mode (default: `// @strict` in the entry file).
        #[arg(long)]
        strict: Option<bool>,
    },
    /// List registered repositories.
    List,
    /// Unregister a repository (its bundles, results and accepted lineage stay).
    Remove {
        /// Name.
        name: String,
    },
}

#[derive(Args)]
pub struct VersionsArgs {
    /// A registered repository.
    name: String,
    /// Start from this revision.
    #[arg(long, default_value = "HEAD")]
    from: String,
    /// How many commits.
    #[arg(long, default_value_t = 30)]
    limit: usize,
    /// Read and store the bundle of every commit listed.
    #[arg(long)]
    bundle: bool,
}

#[derive(Args)]
pub struct GateArgs {
    /// The AI (a registered repository).
    name: String,
    /// The candidate revision.
    #[arg(long, default_value = "HEAD")]
    rev: String,
    /// Suites, played in this order (repeat or separate with commas).
    #[arg(
        long,
        alias = "suite",
        value_delimiter = ',',
        num_args = 1..,
        required_unless_present_any = ["status", "accept"]
    )]
    suites: Vec<String>,
    /// Regression bound: a suite fails when the candidate is weaker by this many Elo.
    #[arg(long, default_value_t = -5.0, allow_hyphen_values = true)]
    elo0: f64,
    /// Gain bound: a suite counts as better when the candidate is stronger by this many Elo.
    #[arg(long, default_value_t = 5.0, allow_hyphen_values = true)]
    elo1: f64,
    /// False positive rate of each test.
    #[arg(long, default_value_t = 0.05)]
    alpha: f64,
    /// False negative rate of each test.
    #[arg(long, default_value_t = 0.05)]
    beta: f64,
    /// Fights per suite at most (undecided beyond).
    #[arg(long, default_value_t = 20_000)]
    max_fights: u32,
    /// A suite is `same` (neither better nor worse) once this many pairs were all perfect
    /// mirrors: the candidate and the baseline played identical fights (0: never).
    #[arg(long, default_value_t = 24)]
    same_pairs: u32,
    /// Accept the revision without playing (set the baseline by hand).
    #[arg(long, conflicts_with = "status")]
    accept: bool,
    /// Note recorded with --accept.
    #[arg(long, requires = "accept")]
    note: Option<String>,
    /// Show the accepted lineage and recent gates.
    #[arg(long)]
    status: bool,
    /// Gates shown with --status.
    #[arg(long, default_value_t = 10)]
    limit: i64,
    #[command(flatten)]
    run: RunArgs,
}

pub fn repo(action: RepoAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        RepoAction::Add {
            name,
            path,
            entry,
            include,
            version,
            strict,
        } => {
            let mut cfg = RepoConfig::locate(&name, &path, &entry)
                .with_context(|| format!("{}", path.display()))?;
            if !include.is_empty() {
                cfg.include = include;
            }
            cfg.version = version;
            cfg.strict = strict;
            let created = ledger.put_repo(&cfg)?;
            // Check that HEAD reads (a repository without the entry yet only warns).
            let head = ledger.resolve_git(&GitRef::Named {
                name: name.clone(),
                rev: "HEAD".into(),
            });
            if json {
                print::json(&json!({
                    "repo": cfg, "created": created,
                    "head": head.as_ref().ok().map(|(ai, rev)| json!({"ai": ai, "revision": rev})),
                    "head_error": head.as_ref().err().map(ToString::to_string),
                }));
            } else {
                println!(
                    "{} {name} → {} (entry {}, files {})",
                    if created { "registered" } else { "updated" },
                    cfg.root_path().display(),
                    cfg.entry,
                    cfg.include.join(", "),
                );
                match head {
                    Ok((ai, Some(rev))) => println!(
                        "  {name}@HEAD = {} {} · bundle {} ({} files, {} bytes)",
                        rev.commit.short(),
                        rev.commit.subject,
                        &ai.hash[..16],
                        ai.files,
                        ai.size
                    ),
                    Ok(_) => {}
                    Err(e) => eprintln!("  warning: {name}@HEAD does not read: {e}"),
                }
            }
        }
        RepoAction::List => {
            let repos = ledger.repos()?;
            if json {
                print::json(&repos);
            } else {
                for r in &repos {
                    println!(
                        "{:<16} {}  entry {} · files {}{}",
                        r.name,
                        r.root_path().display(),
                        r.entry,
                        r.include.join(", "),
                        r.version
                            .map(|v| format!(" · LeekScript {v}"))
                            .unwrap_or_default()
                    );
                }
            }
        }
        RepoAction::Remove { name } => {
            let removed = ledger.remove_repo(&name)?;
            if json {
                print::json(&json!({ "name": name, "removed": removed }));
            } else if removed {
                println!("unregistered {name}");
            } else {
                println!("{name} was not registered");
            }
        }
    }
    Ok(())
}

pub fn versions(args: VersionsArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let cfg = ledger.repo(&args.name)?;
    let commits = git::history(&cfg, &args.from, args.limit)?;
    if args.bundle {
        for c in &commits {
            let (bundle, revision) = git::read_revision(&cfg, &c.hash)
                .with_context(|| format!("{}@{}", args.name, c.short()))?;
            ledger.put_git_bundle(&cfg, true, &bundle, &revision)?;
        }
    }
    let hashes: Vec<String> = commits.iter().map(|c| c.hash.clone()).collect();
    let bundles = ledger.commit_bundles(&cfg, &hashes)?;
    let accepted = ledger.accepted(&args.name)?;
    let current = accepted.first().map(|a| a.ai_id);
    let dirty = git::worktree_dirty(&cfg).unwrap_or(false);
    let mut rows = Vec::new();
    for c in &commits {
        let ai = match bundles.get(&c.hash) {
            Some(&id) => Some(ledger.ai_by_id(id)?),
            None => None,
        };
        let (gate, matches) = match &ai {
            Some(ai) => (
                ledger.gates(None, Some(ai.id), 1)?.into_iter().next(),
                ledger.match_count(ai.id)?,
            ),
            None => (None, 0),
        };
        let was_accepted = ai
            .as_ref()
            .is_some_and(|ai| accepted.iter().any(|a| a.ai_id == ai.id));
        rows.push(json!({
            "commit": c.hash, "date": c.date, "subject": c.subject,
            "ai_id": ai.as_ref().map(|a| a.id), "bundle": ai.as_ref().map(|a| a.hash.clone()),
            "label": ai.as_ref().map(lab_ledger::AiRecord::label),
            "accepted": was_accepted,
            "current": ai.as_ref().is_some_and(|a| Some(a.id) == current),
            "last_gate": gate.as_ref().map(|g| json!({"id": g.id, "status": g.status})),
            "matches": matches,
        }));
    }
    if json {
        print::json(&json!({
            "repo": cfg, "worktree_dirty": dirty, "accepted": accepted.first(), "commits": rows,
        }));
        return Ok(());
    }
    println!(
        "{} · {} · entry {} · files {}",
        cfg.name,
        cfg.root_path().display(),
        cfg.entry,
        cfg.include.join(", ")
    );
    match accepted.first() {
        Some(a) => println!(
            "accepted: {} ({}){}",
            a.ai_label,
            &a.ai_hash[..12],
            a.gate_id
                .map(|g| format!(" by gate #{g}"))
                .unwrap_or_else(|| " by hand".into())
        ),
        None => println!(
            "accepted: none (set a baseline: lab gate {} --accept --rev <rev>)",
            cfg.name
        ),
    }
    if dirty {
        println!(
            "worktree: uncommitted changes to the AI's files ({}@worktree)",
            cfg.name
        );
    }
    println!(
        "  {:<8} {:<10} {:<13} {:<16} {:>7}  subject",
        "commit", "date", "bundle", "last gate", "matches"
    );
    for (c, r) in commits.iter().zip(&rows) {
        let mark = if r["current"].as_bool() == Some(true) {
            '*'
        } else if r["accepted"].as_bool() == Some(true) {
            '+'
        } else {
            ' '
        };
        let bundle = r["bundle"]
            .as_str()
            .map_or_else(|| "-".to_owned(), |h| h[..12].to_owned());
        let gate = r["last_gate"].as_object().map_or_else(
            || "-".to_owned(),
            |g| format!("#{} {}", g["id"], g["status"].as_str().unwrap_or("?")),
        );
        println!(
            "{mark} {:<8} {:<10} {:<13} {:<16} {:>7}  {}",
            c.short(),
            c.date.get(..10).unwrap_or(&c.date),
            bundle,
            gate,
            r["matches"],
            c.subject
        );
    }
    println!("(* accepted now, + accepted before; - no bundle yet: --bundle reads them all)");
    Ok(())
}

pub fn gate(args: GateArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    if args.status {
        return status(&args, ledger, json);
    }
    let reference = GitRef::Named {
        name: args.name.clone(),
        rev: args.rev.clone(),
    };
    let (candidate, revision) = ledger
        .resolve_git(&reference)
        .with_context(|| format!("{}@{}", args.name, args.rev))?;
    let commit = revision.as_ref().map(|r| r.commit.hash.clone());
    let baseline = ledger.accepted(&args.name)?.into_iter().next();
    if args.accept {
        if baseline.as_ref().is_some_and(|b| b.ai_id == candidate.id) {
            if json {
                print::json(&json!({ "accepted": baseline, "changed": false }));
            } else {
                println!(
                    "{}@{} ({}) is already the accepted version",
                    args.name,
                    args.rev,
                    candidate.label()
                );
            }
            return Ok(());
        }
        let note = args.note.as_deref().unwrap_or("set by hand");
        let rec = ledger.accept(
            &args.name,
            candidate.id,
            commit.as_deref(),
            None,
            &[],
            Some(note),
        )?;
        if json {
            print::json(&json!({ "accepted": rec, "changed": true }));
        } else {
            println!(
                "accepted {} ({}) as the baseline of {}{}",
                rec.ai_label,
                &rec.ai_hash[..12],
                args.name,
                revision
                    .map(|r| format!(": {} {}", r.commit.short(), r.commit.subject))
                    .unwrap_or_default()
            );
        }
        return Ok(());
    }
    let Some(baseline) = baseline else {
        bail!(
            "no accepted version of `{0}` yet: set a baseline with `lab gate {0} --accept --rev <rev>`",
            args.name
        );
    };
    let params = GateParams {
        elo0: args.elo0,
        elo1: args.elo1,
        alpha: args.alpha,
        beta: args.beta,
        max_pairs: (args.max_fights / 2).max(1),
        round: 0,
        same_pairs: args.same_pairs,
    };
    params.validate()?;
    let data = load_data(args.run.data.as_deref(), ledger, &args.suites)?;
    let mut arena = arena(ledger, &data, &args.run)?;
    let cand = arena.load_ai(&format!("#{}", candidate.id))?;
    let base = arena.load_ai(&format!("#{}", baseline.ai_id))?;
    let mut suites = Vec::new();
    for s in &args.suites {
        suites.push(arena.load_suite(s)?);
    }
    let params = GateParams {
        round: round(&args.run, arena.threads()),
        ..params
    };
    if !json {
        eprintln!(
            "gate {}: {} ({}) against accepted {} ({}) on {} · {} · data {} · engine {}",
            args.name,
            cand.label(),
            args.rev,
            base.label(),
            &base.record.hash[..12],
            args.suites.join(", "),
            arena.mode().name(),
            data.version.key(),
            arena.engine().key(),
        );
        eprintln!(
            "per suite: better if ≥ {:+} Elo, worse if ≤ {:+} Elo (α={} β={}), at most {} fights{}",
            params.elo1,
            params.elo0,
            params.alpha,
            params.beta,
            args.max_fights,
            if params.same_pairs > 0 {
                format!(", same after {} identical pairs", params.same_pairs)
            } else {
                String::new()
            }
        );
    }
    let gate = Gate {
        name: &args.name,
        candidate: &cand,
        candidate_rev: Some(&args.rev),
        candidate_commit: commit.as_deref(),
        baseline: &base,
        suites: &suites,
        params,
    };
    let report = run_gate(&mut arena, &gate, &mut |e| {
        if json {
            return;
        }
        match e {
            GateEvent::Progress { progress, .. } => print::progress(progress),
            GateEvent::Suite(r) => eprintln!(
                "  {}: {} · {} pairs · Elo {:+.1} [{:+.1}, {:+.1}] · match #{}",
                r.suite,
                r.outcome.as_str(),
                r.estimate.pairs,
                r.estimate.elo,
                r.estimate.elo_low,
                r.estimate.elo_high,
                r.match_id
            ),
        }
    })?;
    drop(arena);
    if json {
        print::json(&report);
    } else {
        println!(
            "gate #{} {}: {} — {}",
            report.gate_id,
            report.name,
            report.status.as_str().to_uppercase(),
            report.reason
        );
        for r in &report.suites {
            println!(
                "  {:<24} {:<9} {:>6} pairs  Elo {:+6.1} [{:+.1}, {:+.1}]  match #{}",
                r.suite,
                r.outcome.as_str(),
                r.estimate.pairs,
                r.estimate.elo,
                r.estimate.elo_low,
                r.estimate.elo_high,
                r.match_id
            );
        }
        if !report.suites.is_empty() {
            println!(
                "  {:<24} {:<9} {:>6} pairs  Elo {:+6.1} [{:+.1}, {:+.1}]",
                "overall",
                "",
                report.overall.pairs,
                report.overall.elo,
                report.overall.elo_low,
                report.overall.elo_high
            );
        }
        if let Some(a) = &report.accepted {
            println!(
                "{} ({}) is the new accepted version of {}",
                a.ai_label,
                &a.ai_hash[..12],
                report.name
            );
        }
    }
    let code = match report.status {
        GateStatus::Accepted | GateStatus::Unchanged => 0,
        GateStatus::Rejected => 2,
        _ => 3,
    };
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

fn status(args: &GateArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let accepted = ledger.accepted(&args.name)?;
    let gates = ledger.gates(Some(&args.name), None, args.limit)?;
    if json {
        print::json(&json!({ "name": args.name, "accepted": accepted, "gates": gates }));
        return Ok(());
    }
    if accepted.is_empty() {
        println!(
            "{}: no accepted version (set one with `lab gate {} --accept --rev <rev>`)",
            args.name, args.name
        );
    } else {
        println!("{}: accepted lineage, newest first", args.name);
    }
    for (i, a) in accepted.iter().enumerate() {
        println!(
            "{} {:<20} {} {} {:<10} {}{}",
            if i == 0 { '*' } else { ' ' },
            a.ai_label,
            &a.ai_hash[..12],
            a.accepted_at.get(..16).unwrap_or(&a.accepted_at),
            a.gate_id
                .map_or_else(|| "by hand".to_owned(), |g| format!("gate #{g}")),
            a.subject.as_deref().unwrap_or(""),
            if a.match_ids.is_empty() {
                String::new()
            } else {
                format!(" · matches {:?}", a.match_ids)
            }
        );
    }
    if !gates.is_empty() {
        println!("recent gates:");
    }
    for g in &gates {
        let reason = g
            .summary
            .as_ref()
            .and_then(|s| s["reason"].as_str())
            .unwrap_or("");
        println!(
            "  #{:<4} {} {:<12} {} vs {} · {}{}",
            g.id,
            g.started_at.get(..16).unwrap_or(&g.started_at),
            g.status,
            g.candidate_label,
            g.baseline_label.as_deref().unwrap_or("-"),
            reason,
            if g.match_ids.is_empty() {
                String::new()
            } else {
                format!(" · matches {:?}", g.match_ids)
            }
        );
    }
    Ok(())
}
