//! `lab fight`: play a few fights between two AIs and show them (debugging).
//!
//! The pairs are the suite's (the same as `lab match` plays), each played twice with the sides
//! swapped. An AI is a ledger AI (`verdant`, `sprout@HEAD~1`) or a folder read from disk as it
//! is (`DIR` or `DIR:entry.ls`), so a working tree can be tried without registering it.
//! Results can be saved as JSON lines (one scenario result per fight, as `leekwars-scenario`
//! writes them) for other tools. Matches and Elo come from `lab match`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use lab_arena::Suite;
use lab_ledger::Ledger;
use leekwars_scenario::{Ai, FightResult, RunOptions, Scenario};
use serde_json::Value;

use crate::{arena, load_data};

#[derive(Args)]
pub struct FightArgs {
    /// AI A: a ledger AI (`name`, `name@REV`) or a folder (`DIR` or `DIR:entry.ls`).
    a: String,
    /// AI B, in the same forms.
    b: String,
    /// Suite the pairs come from.
    #[arg(long)]
    suite: String,
    /// Pairs played (each twice, sides swapped).
    #[arg(long, default_value_t = 2)]
    pairs: u32,
    /// First pair index.
    #[arg(long, default_value_t = 0)]
    first: u32,
    /// Cores of every leek (default: the builds').
    #[arg(long)]
    cores: Option<i32>,
    /// A register of A's leeks, `KEY=VALUE` (repeatable).
    #[arg(long = "register-a", value_name = "KEY=VALUE")]
    register_a: Vec<String>,
    /// A register of B's leeks, `KEY=VALUE` (repeatable).
    #[arg(long = "register-b", value_name = "KEY=VALUE")]
    register_b: Vec<String>,
    /// Print A's debug lines (`debug`, `debugW`).
    #[arg(long)]
    debug: bool,
    /// AI errors shown per fight.
    #[arg(long, default_value_t = 6)]
    errors: usize,
    /// Write the fights' results here, one JSON object per line.
    #[arg(long, value_name = "FILE")]
    save: Option<PathBuf>,
    /// Write the fights' scenarios here, one JSON object per line (for `leekwars-scenario`
    /// runners, the Java oracle included).
    #[arg(long, value_name = "FILE")]
    scenarios: Option<PathBuf>,
    /// LeekScript version of folder AIs.
    #[arg(long, default_value_t = 4)]
    version: u8,
    /// Run the AIs with the Cranelift JIT (same results).
    #[arg(long)]
    jit: bool,
    /// Threads (default: up to 4).
    #[arg(long, default_value_t = 0)]
    threads: usize,
    /// Game data: a snapshot directory, a directory of snapshots or a get-all JSON file
    /// (default: $LEEKWARS_DATA, else $LEEKWARS_PRIVATE/data/game).
    #[arg(long, env = "LEEKWARS_DATA")]
    data: Option<PathBuf>,
}

/// One AI of the fight and how it is shown.
struct Contestant {
    label: String,
    ai: Ai,
}

pub fn fight(args: FightArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let data = load_data(args.data.as_deref(), ledger, &[&args.suite])?;
    let run = crate::RunArgs {
        jit: args.jit,
        plugin: false,
        threads: 1,
        data: args.data.clone(),
        round: None,
        distributed: false,
        job_pairs: 4,
    };
    let mut arena = arena(ledger, &data, &run)?;
    let a = contestant(&mut arena, &args.a, args.version)?;
    let b = contestant(&mut arena, &args.b, args.version)?;
    let (_, suite) = arena.load_suite(&args.suite)?;
    let regs = [registers(&args.register_a)?, registers(&args.register_b)?];

    // The fights: pair k with A on side 1 ("k"), then on side 2 ("ks").
    let mut fights: Vec<(String, usize, Scenario)> = Vec::new();
    for k in args.first..args.first + args.pairs {
        let pair = suite.pair(k);
        for swap in [false, true] {
            let ais = if swap { [&b.ai, &a.ai] } else { [&a.ai, &b.ai] };
            let mut scenario = suite.scenario_with_cores(&pair, ais, [args.cores, args.cores]);
            let a_side = usize::from(swap);
            let id = format!("{k}{}", if swap { "s" } else { "" });
            scenario.id = Value::String(id.clone());
            for (side, r) in regs.iter().enumerate() {
                let side_of = if side == 0 { a_side } else { 1 - a_side };
                set_registers(&suite, &mut scenario, side_of, r);
            }
            fights.push((id, a_side, scenario));
        }
    }
    if !json {
        eprintln!(
            "{} vs {} on {} ({}): {} fights",
            a.label,
            b.label,
            suite.name,
            suite.fight_type.name(),
            fights.len()
        );
    }

    if let Some(path) = &args.scenarios {
        let mut out = String::new();
        for (_, _, scenario) in &fights {
            out.push_str(&serde_json::to_string(scenario)?);
            out.push('\n');
        }
        fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
    }
    let options = RunOptions { jit: args.jit };
    let threads = if args.threads == 0 { 4 } else { args.threads }.min(fights.len().max(1));
    let results = play(&fights, &data, &options, threads);

    if let Some(path) = &args.save {
        let mut out = String::new();
        for r in &results {
            match r {
                Ok(res) => out.push_str(&leekwars_scenario::to_json(res)),
                Err(e) => out.push_str(&serde_json::json!({ "error": e }).to_string()),
            }
            out.push('\n');
        }
        fs::write(path, out).with_context(|| format!("writing {}", path.display()))?;
    }

    let mut score = 0.0;
    let mut played = 0;
    let mut rows = Vec::new();
    for ((id, a_side, scenario), result) in fights.iter().zip(&results) {
        let res = match result {
            Ok(r) => r,
            Err(e) => {
                if json {
                    rows.push(serde_json::json!({ "id": id, "error": e }));
                } else {
                    println!("{id:>5} ERROR {e}");
                }
                continue;
            }
        };
        let mine = side_fids(&suite, scenario, *a_side);
        let pts = if res.winner < 0 {
            0.5
        } else if res.winner as usize == *a_side {
            1.0
        } else {
            0.0
        };
        score += pts;
        played += 1;
        let mut max_ops: [i64; 2] = [0, 0];
        for [_, fid, ops] in &res.turn_ops {
            let s = usize::from(!mine.contains(fid));
            max_ops[s] = max_ops[s].max(*ops);
        }
        let (errors, debug) = log_lines(res, &mine);
        if json {
            rows.push(serde_json::json!({
                "id": id, "a_side": a_side + 1, "winner": res.winner, "points": pts,
                "turns": res.duration, "max_ops": { "a": max_ops[0], "b": max_ops[1] },
                "errors": errors.iter().map(|(w, f, l)| serde_json::json!({"ai": w, "fid": f, "line": l})).collect::<Vec<_>>(),
            }));
            continue;
        }
        println!(
            "{id:>5} A=side{} winner={} pts={pts} turns={} maxops A={} B={}",
            a_side + 1,
            res.winner,
            res.duration,
            max_ops[0],
            max_ops[1]
        );
        for (who, fid, line) in errors.iter().take(args.errors) {
            let text = line.to_string();
            println!("   {who} err fid={fid}: {}", cut(&text, 400));
        }
        if errors.len() > args.errors {
            println!("   … {} more errors", errors.len() - args.errors);
        }
        if args.debug {
            for line in &debug {
                let text = line
                    .get(2)
                    .map_or_else(|| line.to_string(), Value::to_string);
                println!("   dbg {}", cut(&text, 300));
            }
        }
    }
    let rate = score / f64::from(played.max(1));
    if json {
        crate::print::json(&serde_json::json!({
            "a": a.label, "b": b.label, "suite": suite.name, "fights": rows,
            "score": score, "played": played, "rate": rate,
        }));
    } else {
        println!("A score {score}/{played} = {rate:.3}");
    }
    Ok(())
}

/// Plays the fights on `threads` threads, results in order.
fn play(
    fights: &[(String, usize, Scenario)],
    data: &lab_arena::GameData,
    options: &RunOptions,
    threads: usize,
) -> Vec<Result<FightResult, String>> {
    let mut results: Vec<Option<Result<FightResult, String>>> = Vec::new();
    results.resize_with(fights.len(), || None);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let slots = std::sync::Mutex::new(&mut results);
    std::thread::scope(|s| {
        for _ in 0..threads.max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((_, _, scenario)) = fights.get(i) else {
                        break;
                    };
                    let r = leekwars_scenario::run(scenario, &data.catalog, options)
                        .map_err(|e| e.to_string());
                    slots.lock().expect("results")[i] = Some(r);
                }
            });
        }
    });
    results
        .into_iter()
        .map(|r| r.expect("every fight played"))
        .collect()
}

/// A ledger AI, or a folder read from disk.
fn contestant(arena: &mut lab_arena::Arena<'_>, spec: &str, version: u8) -> Result<Contestant> {
    let (path, entry) = match spec.rsplit_once(':') {
        Some((p, e)) if e.ends_with(".ls") || e.ends_with(".leek") => (p, Some(e)),
        _ => (spec, None),
    };
    let dir = Path::new(path);
    if dir.is_dir() {
        let files = folder_files(dir)?;
        let entry = match entry {
            Some(e) => e.to_owned(),
            None => single_root(&files).with_context(|| {
                format!("{}: name the entry file as {path}:FILE.ls", dir.display())
            })?,
        };
        if !files.contains_key(&entry) {
            bail!("{}: no file {entry}", dir.display());
        }
        let label = format!("{}:{entry}", dir.display());
        let ai = Ai {
            entry: Some(entry),
            files,
            code: None,
            version,
            strict: false,
        };
        let source = ai.source().map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        if let Some(e) = leekwars_ls::compile(&source).error {
            bail!("{label} does not compile: {e}");
        }
        return Ok(Contestant { label, ai });
    }
    let loaded = arena.load_ai(spec)?;
    Ok(Contestant {
        label: loaded.label(),
        ai: loaded.ai,
    })
}

/// The LeekScript files of a folder (relative paths), without hidden, build and tool folders.
fn folder_files(dir: &Path) -> Result<BTreeMap<String, String>> {
    const SKIP: [&str; 4] = ["tools", "target", "build", "node_modules"];
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).with_context(|| format!("reading {}", d.display()))? {
            let e = e?;
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if p.is_dir() {
                if !SKIP.contains(&name.as_str()) {
                    stack.push(p);
                }
            } else if name.ends_with(".ls") || name.ends_with(".leek") {
                let rel = p.strip_prefix(dir)?.to_string_lossy().replace('\\', "/");
                out.insert(rel, fs::read_to_string(&p)?);
            }
        }
    }
    if out.is_empty() {
        bail!("{}: no .ls file", dir.display());
    }
    Ok(out)
}

/// The only file no other file includes.
fn single_root(files: &BTreeMap<String, String>) -> Result<String> {
    let mut included = BTreeSet::new();
    for text in files.values() {
        let mut rest = text.as_str();
        while let Some(i) = rest.find("include(") {
            rest = &rest[i + "include(".len()..];
            let arg = rest.trim_start();
            if let Some(q) = arg.chars().next().filter(|c| *c == '"' || *c == '\'')
                && let Some(end) = arg[1..].find(q)
            {
                let name = &arg[1..1 + end];
                let base = name.rsplit('/').next().unwrap_or(name);
                included.insert(base.to_owned());
            }
        }
    }
    let roots: Vec<&String> = files
        .keys()
        .filter(|f| !included.contains(f.rsplit('/').next().unwrap_or(f)))
        .collect();
    match roots.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("every file is included by another"),
        many => bail!(
            "several files are not included by others: {}",
            many.iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn registers(specs: &[String]) -> Result<BTreeMap<String, Value>> {
    specs
        .iter()
        .map(|s| match s.split_once('=') {
            Some((k, v)) if !k.is_empty() => Ok((k.to_owned(), Value::String(v.to_owned()))),
            _ => bail!("--register-a/-b: KEY=VALUE, not `{s}`"),
        })
        .collect()
}

/// Whether team `t` of the scenario is on `side` (battle royales alternate the slots).
fn on_side(suite: &Suite, t: usize, side: usize) -> bool {
    if suite.fight_type.is_royale() {
        t % 2 == side
    } else {
        t == side
    }
}

/// Fight ids (entity order) of the leeks of `side`; chests are nobody's.
fn side_fids(suite: &Suite, scenario: &Scenario, side: usize) -> BTreeSet<i64> {
    let mut fid = 0;
    let mut out = BTreeSet::new();
    for (t, team) in scenario.teams.iter().enumerate() {
        for e in &team.entities {
            if e.chest.is_none() && on_side(suite, t, side) {
                out.insert(fid);
            }
            fid += 1;
        }
    }
    out
}

fn set_registers(
    suite: &Suite,
    scenario: &mut Scenario,
    side: usize,
    regs: &BTreeMap<String, Value>,
) {
    if regs.is_empty() {
        return;
    }
    for (t, team) in scenario.teams.iter_mut().enumerate() {
        if !on_side(suite, t, side) {
            continue;
        }
        for e in &mut team.entities {
            if e.chest.is_none() {
                let mine = e.registers.get_or_insert_with(BTreeMap::new);
                mine.extend(regs.iter().map(|(k, v)| (k.clone(), v.clone())));
            }
        }
    }
}

/// AI errors of both sides (error and system warning/error lines) and A's debug lines.
fn log_lines(res: &FightResult, mine: &BTreeSet<i64>) -> (Vec<(char, i64, Value)>, Vec<Value>) {
    use leekwars_ls::kinds;
    let mut errors = Vec::new();
    let mut debug = Vec::new();
    for (fid, lines) in &res.ai_logs {
        let Ok(fid) = fid.parse::<i64>() else {
            continue;
        };
        let who = if mine.contains(&fid) { 'A' } else { 'B' };
        for line in lines {
            match line.get(1).and_then(Value::as_i64) {
                Some(kinds::ERROR | kinds::SSTANDARD | kinds::SWARNING | kinds::SERROR) => {
                    errors.push((who, fid, line.clone()));
                }
                Some(kinds::STANDARD | kinds::WARNING) if who == 'A' => debug.push(line.clone()),
                _ => {}
            }
        }
    }
    (errors, debug)
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let head: String = s.chars().take(n).collect();
        format!("{head}…")
    }
}
