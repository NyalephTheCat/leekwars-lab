//! `lab tune`: tuning of an AI's `@tune` constants (lab-tune), its runs and exports.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use lab_arena::stats::{Sprt, TestParams};
use lab_ledger::{Ledger, TuneRunRecord, TuneStatus};
use lab_tune::{
    CemConfig, Confirm, Method, SpsaConfig, Tunables, TuneConfig, TuneEvent, TuneOutcome,
    TuneSetup, Tuner,
};
use serde_json::json;

use crate::{RunArgs, print};

/// `lab tune <AI> --suite S …` starts a run; `lab tune status|show|resume|export` manage runs.
#[derive(Args)]
#[command(args_conflicts_with_subcommands = true, subcommand_negates_reqs = true)]
pub struct TuneArgs {
    #[command(subcommand)]
    action: Option<TuneAction>,
    #[command(flatten)]
    start: StartArgs,
}

#[derive(Subcommand)]
enum TuneAction {
    /// The `@tune` parameters of an AI (nothing is played).
    Params {
        /// The AI (name, hash prefix or #id).
        ai: String,
    },
    /// Tuning runs, newest first.
    Status {
        /// Only runs of this AI.
        #[arg(long)]
        ai: Option<String>,
        /// How many.
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// A run: parameters, trajectory, tuned values, confirmation.
    Show {
        /// Run id (`12` or `#12`).
        run: String,
        /// Also list every candidate of every iteration.
        #[arg(long)]
        candidates: bool,
    },
    /// Continue an interrupted run (cancelled, failed, or tuned but not confirmed).
    Resume {
        /// Run id.
        run: String,
        #[command(flatten)]
        run_args: RunArgs,
    },
    /// Write the tuned AI's files into a new folder (never into an AI's source folder).
    Export {
        /// Run id.
        run: String,
        /// Target folder (must not exist or be empty).
        #[arg(long)]
        out: PathBuf,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum MethodArg {
    /// Simultaneous perturbation stochastic approximation.
    Spsa,
    /// Cross-entropy method.
    Cem,
}

#[derive(Args)]
struct StartArgs {
    /// The AI to tune (name, hash prefix or #id).
    #[arg(required = true)]
    ai: Option<String>,
    /// Suite of the evaluations (and of the confirmation, on held-out pairs).
    #[arg(long, required = true)]
    suite: Option<String>,
    /// Optimiser.
    #[arg(long, value_enum, default_value = "spsa")]
    method: MethodArg,
    /// Fights of the tuning loop (the confirmation comes on top).
    #[arg(long, default_value_t = 4000)]
    budget: u64,
    /// Only these `@tune` parameters (comma-separated; default: all).
    #[arg(long, value_delimiter = ',')]
    params: Vec<String>,
    /// Opponents of the evaluations (comma-separated; default: SPSA plays θ+ against θ−,
    /// CEM plays the original AI).
    #[arg(long, value_delimiter = ',')]
    vs: Vec<String>,
    /// Pairs per evaluation match (default: SPSA 32, CEM 16).
    #[arg(long)]
    pairs: Option<u32>,
    /// Seed of the perturbations and samples.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// SPSA: first step (range units) for a score difference of 0.1.
    #[arg(long)]
    lr: Option<f64>,
    /// SPSA: initial perturbation (range units).
    #[arg(long)]
    perturbation: Option<f64>,
    /// CEM: candidates per iteration.
    #[arg(long)]
    population: Option<u32>,
    /// CEM: initial standard deviation (range units).
    #[arg(long)]
    sigma: Option<f64>,
    /// No confirmation match.
    #[arg(long)]
    no_confirm: bool,
    /// Confirmation: Elo of tuned − original under H0.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    elo0: f64,
    /// Confirmation: Elo of tuned − original under H1.
    #[arg(long, default_value_t = 10.0, allow_hyphen_values = true)]
    elo1: f64,
    /// Confirmation: false positive rate.
    #[arg(long, default_value_t = 0.05)]
    alpha: f64,
    /// Confirmation: false negative rate.
    #[arg(long, default_value_t = 0.05)]
    beta: f64,
    /// Confirmation: at most this many fights.
    #[arg(long, default_value_t = 20_000)]
    confirm_fights: u32,
    #[command(flatten)]
    run: RunArgs,
}

/// Runs `lab tune …`.
pub fn tune(args: TuneArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    match args.action {
        None => start(args.start, ledger, json),
        Some(TuneAction::Params { ai }) => params(ledger, &ai, json),
        Some(TuneAction::Status { ai, limit }) => status(ledger, ai.as_deref(), limit, json),
        Some(TuneAction::Show { run, candidates }) => show(ledger, run_id(&run)?, candidates, json),
        Some(TuneAction::Resume { run, run_args }) => {
            drive(ledger, &run_args, json, Plan::Resume(run_id(&run)?))
        }
        Some(TuneAction::Export { run, out }) => export(ledger, run_id(&run)?, &out, json),
    }
}

fn run_id(s: &str) -> Result<i64> {
    s.trim_start_matches('#')
        .parse()
        .with_context(|| format!("run `{s}`: expected a run id (`12` or `#12`)"))
}

enum Plan {
    Start(Box<TuneSetup>),
    Resume(i64),
}

fn start(a: StartArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let (Some(ai), Some(suite)) = (a.ai.clone(), a.suite.clone()) else {
        bail!("an AI and --suite are required");
    };
    let method = match a.method {
        MethodArg::Spsa => {
            let mut c = SpsaConfig::default();
            if let Some(lr) = a.lr {
                c.lr = lr;
            }
            if let Some(p) = a.perturbation {
                c.c = p;
            }
            Method::Spsa(c)
        }
        MethodArg::Cem => {
            // The dimension is known once the parameters are found; peek at them here.
            let rec = ledger.ai(&ai)?;
            let n = Tunables::discover(&ledger.ai_bundle(rec.id)?)?
                .select(&a.params)?
                .len();
            let mut c = CemConfig::for_dimension(n);
            if let Some(p) = a.population {
                c.population = p.max(2);
            }
            if let Some(s) = a.sigma {
                c.sigma0 = s;
            }
            Method::Cem(c)
        }
    };
    let confirm = (!a.no_confirm).then_some(Confirm {
        test: TestParams {
            sprt: Sprt {
                elo0: a.elo0,
                elo1: a.elo1,
                alpha: a.alpha,
                beta: a.beta,
            },
            two_sided: true,
            mirror: None,
        },
        max_pairs: a.confirm_fights / 2,
    });
    let pairs = a.pairs.unwrap_or(match a.method {
        MethodArg::Spsa => 32,
        MethodArg::Cem => 16,
    });
    let setup = TuneSetup {
        ai,
        suite,
        params: a.params,
        opponents: a.vs,
        method,
        pairs,
        budget: a.budget,
        seed: a.seed,
        confirm,
    };
    drive(ledger, &a.run, json, Plan::Start(Box::new(setup)))
}

fn drive(ledger: &mut Ledger, run: &RunArgs, json: bool, plan: Plan) -> Result<()> {
    let suite = match &plan {
        Plan::Start(setup) => setup.suite.clone(),
        Plan::Resume(id) => format!("#{}", ledger.tune_run(*id)?.suite_id),
    };
    let data = crate::load_data(run.data.as_deref(), ledger, &[suite])?;
    let mut arena = crate::arena(ledger, &data, run)?;
    let round = crate::round(run, arena.threads());
    let threads = arena.threads();
    let mode = arena.mode().name();
    let mut tuner = Tuner::new(&mut arena, &data.version, round);
    let id = match plan {
        Plan::Start(setup) => tuner.create(&setup)?,
        Plan::Resume(id) => id,
    };
    if !json {
        eprintln!(
            "tuning run #{id} · {threads} threads · {mode} · data {} (Ctrl-C stops; `lab tune resume {id}` continues)",
            data.version.key()
        );
    }
    let mut params = None;
    let outcome = tuner.drive(id, &mut |e| {
        if !json {
            event(&e, &mut params);
        }
    })?;
    drop(arena);
    if json {
        print::json(&outcome);
    } else {
        print_outcome(&outcome);
    }
    Ok(())
}

fn fmt_values(t: &Tunables, values: &[f64]) -> String {
    t.params
        .iter()
        .zip(values)
        .map(|(p, v)| format!("{}={}", p.name, p.format(*v)))
        .collect::<Vec<_>>()
        .join(" ")
}

fn event(e: &TuneEvent, tunables: &mut Option<Tunables>) {
    match e {
        TuneEvent::Started {
            run_id,
            done,
            iterations,
            fights_per_iteration,
            params,
        } => {
            eprintln!(
                "run #{run_id}: {} parameters, iterations {done}/{iterations}, {fights_per_iteration} fights each",
                params.len()
            );
            for p in &params.params {
                eprintln!(
                    "  {:<20} {:>10} in [{}, {}]{}{} ({}:{})",
                    p.name,
                    p.text,
                    p.min,
                    p.max,
                    p.step.map_or(String::new(), |s| format!(" step {s}")),
                    if p.scale == lab_tune::Scale::Log {
                        " log"
                    } else {
                        ""
                    },
                    p.file,
                    p.line
                );
            }
            *tunables = Some(params.clone());
        }
        TuneEvent::Iteration {
            k,
            iterations,
            values,
            scores,
        } => {
            let shown = tunables
                .as_ref()
                .map(|t| fmt_values(t, values))
                .unwrap_or_default();
            let scores = scores
                .iter()
                .map(|s| format!("{s:.3}"))
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!(
                "  iter {:>4}/{iterations} · scores {scores} · {shown}",
                k + 1
            );
        }
        TuneEvent::Tuned { label, values } => {
            eprintln!("tuned → {label}: {values}");
        }
        TuneEvent::Confirming(p) => print::progress(p),
        _ => {}
    }
}

fn print_outcome(o: &TuneOutcome) {
    println!("tuning run #{}: {}", o.run_id, o.status.as_str());
    if let (Some(label), Some(values)) = (&o.tuned_label, &o.tuned) {
        println!("  tuned AI {label}: {values}");
    }
    if let Some(r) = &o.confirmation {
        println!("confirmation (held-out pairs):");
        print::match_report(r);
    }
    if matches!(o.status, TuneStatus::Cancelled) {
        println!("  resume with `lab tune resume {}`", o.run_id);
    }
}

fn params(ledger: &mut Ledger, ai: &str, json: bool) -> Result<()> {
    let rec = ledger.ai(ai)?;
    let t = Tunables::discover(&ledger.ai_bundle(rec.id)?)?;
    if json {
        print::json(&t);
        return Ok(());
    }
    println!(
        "{} {}: {} @tune parameters",
        rec.label(),
        &rec.hash[..16],
        t.len()
    );
    println!(
        "  {:<20} {:>10} {:>10} {:>10} {:<7} {:<6} where",
        "name", "value", "min", "max", "kind", "scale"
    );
    for p in &t.params {
        println!(
            "  {:<20} {:>10} {:>10} {:>10} {:<7} {:<6} {}:{}{}",
            p.name,
            p.text,
            p.min,
            p.max,
            match p.kind {
                lab_tune::Kind::Integer => "integer",
                lab_tune::Kind::Real => "real",
            },
            match p.scale {
                lab_tune::Scale::Linear => "linear",
                lab_tune::Scale::Log => "log",
            },
            p.file,
            p.line,
            p.step.map_or(String::new(), |s| format!(" (step {s})"))
        );
    }
    Ok(())
}

fn status(ledger: &mut Ledger, ai: Option<&str>, limit: i64, json: bool) -> Result<()> {
    let ai = ai.map(|a| ledger.ai(a)).transpose()?;
    let runs = ledger.tune_runs(ai.map(|a| a.id), limit)?;
    if json {
        print::json(&runs);
        return Ok(());
    }
    println!(
        "{:<5} {:<16} {:<16} {:<5} {:<10} {:>9} {:>7}  verdict",
        "run", "ai", "suite", "meth", "status", "iter", "fights"
    );
    for r in &runs {
        println!(
            "{:<5} {:<16} {:<16} {:<5} {:<10} {:>9} {:>7}  {}",
            format!("#{}", r.id),
            r.ai_label,
            r.suite,
            r.method,
            r.status.as_str(),
            format!("{}/{}", r.iterations, planned(r)),
            r.fights,
            r.verdict.as_deref().or(r.error.as_deref()).unwrap_or("")
        );
    }
    Ok(())
}

fn planned(r: &TuneRunRecord) -> u32 {
    serde_json::from_value::<TuneConfig>(r.config.clone()).map_or(0, |c| c.iterations)
}

fn show(ledger: &mut Ledger, id: i64, candidates: bool, json: bool) -> Result<()> {
    let run = ledger.tune_run(id)?;
    let iterations = ledger.tune_iterations(id)?;
    let tunables: Tunables =
        serde_json::from_value(run.params.clone()).context("stored parameters")?;
    let mut cands = Vec::new();
    if candidates || json {
        for it in &iterations {
            cands.push(ledger.tune_candidates(id, it.iteration)?);
        }
    }
    if json {
        print::json(&json!({
            "run": run, "iterations": iterations, "candidates": cands,
        }));
        return Ok(());
    }
    println!(
        "tuning run #{} · {} · {} on {} · {} · status {}",
        run.id,
        run.created_at.get(..16).unwrap_or(&run.created_at),
        run.ai_label,
        run.suite,
        run.method,
        run.status.as_str()
    );
    println!(
        "  config {} · data {} · engine {} · {}",
        run.config, run.data_version, run.engine_version, run.ai_mode
    );
    if !run.opponents.is_empty() {
        println!("  opponents {:?}", run.opponents);
    }
    println!(
        "  {:<20} {:>10} {:>10} {:>10} {:>10}",
        "parameter", "min", "max", "original", "tuned"
    );
    for p in &tunables.params {
        let tuned = run
            .tuned
            .as_ref()
            .and_then(|t| t.get(&p.name))
            .map_or("-".to_owned(), ToString::to_string);
        println!(
            "  {:<20} {:>10} {:>10} {:>10} {:>10}",
            p.name, p.min, p.max, p.text, tuned
        );
    }
    println!("  {} iterations, {} fights", iterations.len(), run.fights);
    for (i, it) in iterations.iter().enumerate() {
        let current: Vec<f64> = it.state["theta"]
            .as_array()
            .or_else(|| it.state["mean"].as_array())
            .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect())
            .unwrap_or_default();
        let scores = match (it.summary.get("f_plus"), it.summary.get("scores")) {
            (Some(p), _) => format!(
                "{:.3}/{:.3}",
                p.as_f64().unwrap_or(0.0),
                it.summary["f_minus"].as_f64().unwrap_or(0.0)
            ),
            (None, Some(s)) => {
                let s: Vec<f64> = s
                    .as_array()
                    .map(|a| a.iter().filter_map(serde_json::Value::as_f64).collect())
                    .unwrap_or_default();
                format!(
                    "best {:.3} mean-candidate {:.3}",
                    s.iter().copied().fold(f64::MIN, f64::max),
                    s.first().copied().unwrap_or(0.0)
                )
            }
            _ => String::new(),
        };
        println!(
            "  {:>4} pairs {:>9}+ · {scores} · {}",
            it.iteration + 1,
            it.first_pair,
            fmt_values(&tunables, &tunables.values(&current))
        );
        if let Some(cs) = cands.get(i) {
            for c in cs {
                println!(
                    "         {:<10} #{:<6} score {:.3} · {}",
                    c.label, c.ai_id, c.score, c.values
                );
            }
        }
    }
    if let Some(m) = run.confirm_match_id {
        println!(
            "  confirmation: match #{m}: {}",
            run.verdict.as_deref().unwrap_or("-")
        );
    }
    if let Some(e) = &run.error {
        println!("  error: {e}");
    }
    Ok(())
}

/// `path` made absolute with its existing part canonicalised (symbolic links resolved), so it
/// compares with canonical source folders before it exists.
fn resolved(path: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(path)?;
    let mut existing = abs.as_path();
    let mut rest = Vec::new();
    while !existing.exists() {
        let Some(parent) = existing.parent() else {
            break;
        };
        rest.push(
            existing
                .file_name()
                .map(ToOwned::to_owned)
                .unwrap_or_default(),
        );
        existing = parent;
    }
    let mut out = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    for part in rest.iter().rev() {
        out.push(part);
    }
    Ok(out)
}

/// The first source folder that contains `target` or lies inside it.
fn overlapping(target: &Path, sources: &[String]) -> Option<PathBuf> {
    sources.iter().find_map(|src| {
        let src = Path::new(src);
        let src = src.canonicalize().unwrap_or_else(|_| src.to_path_buf());
        (target.starts_with(&src) || src.starts_with(target)).then_some(src)
    })
}

fn export(ledger: &mut Ledger, id: i64, out: &Path, json: bool) -> Result<()> {
    let run = ledger.tune_run(id)?;
    let Some(tuned_id) = run.tuned_ai_id else {
        bail!(
            "run #{id} has no tuned AI yet (status {}); `lab tune resume {id}` first",
            run.status.as_str()
        );
    };
    if out.exists() {
        if !out.is_dir() {
            bail!("{} is not a folder", out.display());
        }
        if std::fs::read_dir(out)?.next().is_some() {
            bail!("{} is not empty; export into a new folder", out.display());
        }
    }
    // Checked before anything is created: nothing is ever written inside an AI's folder.
    let target = resolved(out)?;
    if let Some(src) = overlapping(&target, &ledger.ai_source_paths()?) {
        bail!(
            "{} overlaps the source folder of an AI ({}); export elsewhere",
            target.display(),
            src.display()
        );
    }
    std::fs::create_dir_all(&target).with_context(|| target.display().to_string())?;
    let rec = ledger.ai_by_id(tuned_id)?;
    let bundle = ledger.ai_bundle(tuned_id)?;
    for (path, text) in &bundle.files {
        let file = target.join(path);
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&file, text).with_context(|| file.display().to_string())?;
    }
    // Hidden, so `lab ai add` of the folder gives back the same bundle hash.
    let meta = json!({
        "run": id, "ai": run.ai_label, "suite": run.suite, "method": run.method,
        "tuned_hash": rec.hash, "tuned": run.tuned, "verdict": run.verdict,
        "entry": bundle.entry, "version": bundle.version, "strict": bundle.strict,
    });
    std::fs::write(
        target.join(".lab-tune.json"),
        serde_json::to_string_pretty(&meta)?,
    )?;
    if json {
        print::json(&json!({ "out": target, "files": bundle.files.len(), "meta": meta }));
    } else {
        println!(
            "exported {} ({} files, entry {}) to {}",
            rec.label(),
            bundle.files.len(),
            bundle.entry,
            target.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_never_overlap_a_source_folder() {
        let dir = tempfile::tempdir().unwrap();
        let ai = dir.path().join("my-ai");
        std::fs::create_dir(&ai).unwrap();
        let sources = vec![ai.display().to_string()];
        // Not created yet, resolved through the existing part (symbolic links included).
        let inside = resolved(&ai.join("tuned/deeper")).unwrap();
        assert!(!inside.exists());
        assert!(overlapping(&inside, &sources).is_some());
        assert!(overlapping(&resolved(dir.path()).unwrap(), &sources).is_some());
        let beside = resolved(&dir.path().join("my-ai-tuned")).unwrap();
        assert!(overlapping(&beside, &sources).is_none());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&ai, dir.path().join("link")).unwrap();
            let via_link = resolved(&dir.path().join("link/x")).unwrap();
            assert!(overlapping(&via_link, &sources).is_some());
        }
    }
}
