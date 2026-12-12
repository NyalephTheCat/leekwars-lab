//! `lab profile`: where an AI spends its operations over a suite's fights.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::Args;
use lab_arena::profile::{FunctionRow, LineRow, ProfileReport};
use lab_arena::{EntityChoice, ProfileOptions};
use lab_ledger::Ledger;

use crate::{RunArgs, arena, load_data, print};

#[derive(Args)]
pub struct ProfileArgs {
    /// The AI profiled.
    ai: String,
    /// Suite.
    #[arg(long)]
    suite: String,
    /// The opponent (default: the AI itself).
    #[arg(long)]
    vs: Option<String>,
    /// Fights played: pairs in order, the AI on side 1 then on side 2.
    #[arg(long, default_value_t = 20)]
    fights: u32,
    /// The AI's leeks profiled: `mine` (all of them) or `k` (its k-th leek, from 1).
    #[arg(long, default_value = "mine")]
    entity: String,
    /// Functions and lines shown.
    #[arg(long, default_value_t = 40)]
    top: usize,
    /// Show the hottest source lines too.
    #[arg(long)]
    lines: bool,
    /// Phase functions to follow per turn (default: every function named `phase_*`).
    #[arg(long, value_delimiter = ',')]
    phases: Vec<String>,
    /// Write the whole report (every function and line) as JSON to this file.
    #[arg(long, value_name = "FILE")]
    out: Option<PathBuf>,
    #[command(flatten)]
    run: RunArgs,
}

pub fn profile(args: ProfileArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    if args.run.distributed {
        bail!("profiles are taken locally (no --distributed)");
    }
    let entity = match args.entity.as_str() {
        "mine" | "all" => EntityChoice::Mine,
        k => match k.parse::<usize>() {
            Ok(n) if n >= 1 => EntityChoice::Nth(n - 1),
            _ => bail!("--entity: `mine` or a leek number from 1, not `{k}`"),
        },
    };
    let data = load_data(args.run.data.as_deref(), ledger, &[&args.suite])?;
    let mut arena = arena(ledger, &data, &args.run)?;
    let a = arena.load_ai(&args.ai)?;
    let b = match &args.vs {
        Some(r) => arena.load_ai(r)?,
        None => a.clone(),
    };
    let (_, suite) = arena.load_suite(&args.suite)?;
    if !json {
        eprintln!(
            "profiling {} vs {} on {} ({}) · {} fights · {} threads",
            a.label(),
            b.label(),
            suite.name,
            suite.fight_type.name(),
            args.fights,
            arena.threads(),
        );
    }
    let options = ProfileOptions {
        fights: args.fights,
        entity,
        phases: args.phases.clone(),
    };
    let report = arena.profile(&a, &b, &suite, &options)?;
    if !json {
        eprintln!();
    }
    if let Some(path) = &args.out {
        let text = serde_json::to_string_pretty(&report)?;
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    if json {
        print::json(&report);
    } else {
        print_report(&report, args.top, args.lines);
    }
    Ok(())
}

fn pct(x: f64) -> String {
    format!("{:.1}%", 100.0 * x)
}

/// A name cut to `n` characters (its end kept).
fn fit(s: &str, n: usize) -> String {
    let count = s.chars().count();
    if count <= n {
        s.to_owned()
    } else {
        let tail: String = s.chars().skip(count - (n - 1)).collect();
        format!("…{tail}")
    }
}

fn print_report(r: &ProfileReport, top: usize, lines: bool) {
    println!(
        "profile of {} vs {} on {} ({}): {} fights{}, {} leeks, {:.1} s",
        r.ai,
        r.opponent,
        r.suite,
        r.fight_type,
        r.fights,
        if r.failed > 0 {
            format!(" ({} failed)", r.failed)
        } else {
            String::new()
        },
        r.leeks,
        r.elapsed_s
    );
    println!(
        "operations: {} total · turns {} runs {} ops · summons {} / {} · awakenings {} / {} · hooks {} / {}",
        r.total_ops,
        r.turn_runs.runs,
        r.turn_runs.ops,
        r.summon_runs.runs,
        r.summon_runs.ops,
        r.awakening_runs.runs,
        r.awakening_runs.ops,
        r.hook_runs.runs,
        r.hook_runs.ops,
    );
    println!(
        "own turns as the fights recorded them: {} ops (+{}: fatal errors' log charges, beforeFight)",
        r.recorded_turn_ops,
        r.recorded_turn_ops - r.turn_runs.ops
    );
    let d = &r.per_turn;
    println!(
        "per turn: mean {:.0} · p50 {} · p95 {} · max {} · budget {:.0} (mean {} · p95 {} · max {}) · {} turns out of operations",
        d.mean,
        d.p50,
        d.p95,
        d.max,
        d.budget,
        pct(d.mean_share),
        pct(d.p95_share),
        pct(d.max_share),
        d.exhausted,
    );
    println!();
    print_functions(&r.functions, top);
    if r.phases.is_empty() {
        println!();
        println!("phases: none (name a turn's steps `phase_*`, or pass --phases f,g)");
    } else {
        println!();
        println!(
            "{:<40} {:>7} {:>10} {:>10} {:>10} {:>7}",
            "phase (inclusive per turn)", "turns", "mean", "p95", "max", "share"
        );
        for p in &r.phases {
            println!(
                "{:<40} {:>7} {:>10.0} {:>10} {:>10} {:>7}",
                fit(&p.name, 40),
                p.turns,
                p.mean,
                p.p95,
                p.max,
                pct(p.share)
            );
        }
    }
    if lines {
        println!();
        print_lines(&r.lines, top);
    }
}

fn print_functions(functions: &[FunctionRow], top: usize) {
    println!(
        "{:<40} {:>12} {:>6} {:>12} {:>6} {:>10} {:>10} {:>10} {:>9}  defined",
        "function", "self", "%", "inclusive", "%", "self/turn", "incl/turn", "incl p95", "calls/t"
    );
    for f in functions.iter().take(top) {
        let at = if f.line == 0 {
            String::new()
        } else {
            format!("{}:{}", f.file, f.line)
        };
        println!(
            "{:<40} {:>12} {:>6} {:>12} {:>6} {:>10.0} {:>10.0} {:>10} {:>9.1}  {at}",
            fit(&f.name, 40),
            f.self_ops,
            pct(f.self_share),
            f.inclusive_ops,
            pct(f.inclusive_share),
            f.self_per_turn,
            f.inclusive_per_turn,
            f.inclusive_p95_turn,
            f.calls_per_turn,
        );
    }
    if functions.len() > top {
        println!("… {} more functions", functions.len() - top);
    }
}

fn print_lines(lines: &[LineRow], top: usize) {
    println!(
        "{:<28} {:>12} {:>6} {:>12} {:>10}  {:<28} source",
        "line", "self", "%", "inclusive", "hits", "function"
    );
    for l in lines.iter().take(top) {
        let source = l.source.as_deref().map(|s| fit(s, 70)).unwrap_or_default();
        println!(
            "{:<28} {:>12} {:>6} {:>12} {:>10}  {:<28} {source}",
            fit(&format!("{}:{}", l.file, l.line), 28),
            l.self_ops,
            pct(l.self_share),
            l.inclusive_ops,
            l.hits,
            fit(&l.function, 28),
        );
    }
}
