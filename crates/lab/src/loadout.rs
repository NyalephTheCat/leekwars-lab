//! `lab loadout …`: loadout files, real-leek import, random builds, MAP-Elites search and
//! counter-picking (`lab-loadout`; `docs/loadout.md`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lab_arena::Suite;
use lab_ledger::Ledger;
use lab_loadout::counter::{CounterParams, CounterReport, counter_pick};
use lab_loadout::eval::{Evaluator, load_ai};
use lab_loadout::generate::random;
use lab_loadout::import::{self, Imported};
use lab_loadout::search::{self, ConfirmParams, Confirmation, Search, SearchParams, State};
use lab_loadout::store::{self, NewRun, RunKind, ScoreRow};
use lab_loadout::{Archetype, ItemPolicy, Items, Loadout, Policy, Rng, describe, validate};
use serde_json::{Value, json};

use super::{RunArgs, print};

#[derive(Subcommand)]
pub enum LoadoutAction {
    /// Check loadout files (TOML or JSON) against the game rules.
    Validate {
        /// Loadout files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
        /// Items players cannot own (boss and event items) are errors, not warnings.
        #[arg(long)]
        obtainable: bool,
        #[command(flatten)]
        data: DataArg,
    },
    /// Loadouts of real leeks: a fight record (every leek, or `--leek`), a `leek/get`
    /// response, an official loadout (`--level`), or a fight corpus folder (aggregate
    /// validation of every distinct leek).
    Import {
        /// The input file or corpus folder.
        input: PathBuf,
        /// Only this entity id of a fight record.
        #[arg(long)]
        leek: Option<i64>,
        /// Level of an official loadout (the format has none).
        #[arg(long)]
        level: Option<u16>,
        /// Write the loadouts here (a folder: one TOML file each; for a corpus: a JSON-lines
        /// report of every leek). Default: print them.
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        data: DataArg,
    },
    /// Random valid loadouts.
    Random {
        /// Level.
        #[arg(long)]
        level: u16,
        /// Archetype (default: drawn at random for each loadout).
        #[arg(long)]
        archetype: Option<Archetype>,
        /// How many.
        #[arg(long, default_value_t = 1)]
        count: usize,
        /// Seed.
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Allow boss and event items.
        #[arg(long)]
        any_items: bool,
        /// Write one TOML file per loadout in this folder (default: print them).
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        data: DataArg,
    },
    /// A loadout's final characteristics and descriptor, or another format of it.
    Show {
        /// The loadout file.
        file: PathBuf,
        /// `text`, `toml`, `json`, `official` (the game's import format) or `build` (a suite
        /// `[[builds]]` entry).
        #[arg(long, default_value = "text")]
        format: String,
        #[command(flatten)]
        data: DataArg,
    },
    /// MAP-Elites search of strong loadouts against an opponent pool (resumable), then a
    /// sequential confirmation of the top builds against the starting build.
    Search(Box<SearchArgs>),
    /// Counter-pick: which of my loadouts scores best against each opponent of a pool.
    Counter(Box<CounterArgs>),
    /// Recent search and counter-pick runs.
    Runs {
        /// How many.
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// The archive of a search, best first.
    Elites {
        /// Run id.
        run: i64,
        /// Only the best ones.
        #[arg(long)]
        top: Option<usize>,
        /// Write them as TOML files in this folder.
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Args, Clone)]
pub struct DataArg {
    /// Game data: a snapshot directory, a directory of snapshots or a get-all JSON file
    /// (default: $LEEKWARS_DATA, else $LEEKWARS_PRIVATE/data/game).
    #[arg(long, env = "LEEKWARS_DATA")]
    data: Option<PathBuf>,
}

#[derive(Args)]
pub struct SearchArgs {
    /// The AI driving both sides of every fight.
    #[arg(long)]
    ai: Option<String>,
    /// Level of the loadouts.
    #[arg(long)]
    level: Option<u16>,
    /// The opponent pool (a suite; its near-level builds).
    #[arg(long)]
    pool: Option<String>,
    /// Starting build (in generation 0, and the reference of the confirmation).
    #[arg(long)]
    start: Option<PathBuf>,
    /// Stop after this many fights (0: no limit).
    #[arg(long)]
    budget: Option<u64>,
    /// Stop after this many generations.
    #[arg(long)]
    generations: Option<u32>,
    /// Random builds of generation 0.
    #[arg(long)]
    initial: Option<usize>,
    /// Offspring per generation.
    #[arg(long)]
    batch: Option<usize>,
    /// Opponents drawn per generation (0: the whole near-level pool).
    #[arg(long)]
    opponents: Option<usize>,
    /// Fight seeds per (candidate, opponent) per generation.
    #[arg(long)]
    seeds: Option<usize>,
    /// Run seed.
    #[arg(long)]
    seed: Option<u64>,
    /// Archetypes of generation 0 (default: all).
    #[arg(long, num_args = 1..)]
    archetype: Vec<Archetype>,
    /// Allow boss and event items.
    #[arg(long)]
    any_items: bool,
    /// Resume this run (its parameters; `--generations` and `--budget` can raise its limits).
    #[arg(long)]
    resume: Option<i64>,
    /// Confirm this many top builds against the start (0: none).
    #[arg(long, default_value_t = 3)]
    top: usize,
    /// At most this many head-to-head pairs per confirmation.
    #[arg(long, default_value_t = 1000)]
    confirm_pairs: u32,
    /// Write the top builds as TOML files in this folder.
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Args)]
pub struct CounterArgs {
    /// The AI driving both sides of every fight.
    #[arg(long)]
    ai: String,
    /// My loadouts; the first is the base (the one worn now).
    #[arg(long, num_args = 1.., required = true)]
    mine: Vec<PathBuf>,
    /// The opponent pool (a suite; its builds near the base's level).
    #[arg(long)]
    pool: String,
    /// Fight seeds per (loadout, opponent): half choose, half judge.
    #[arg(long, default_value_t = 8)]
    seeds: usize,
    /// Keep each loadout's own capital (a restat potion per change in the game); default:
    /// only items change, on the base's capital.
    #[arg(long)]
    with_capital: bool,
    /// Seed of the fights.
    #[arg(long, default_value_t = 11)]
    seed: u64,
    /// Opponents within this many levels of the base.
    #[arg(long, default_value_t = 20)]
    level_gap: i32,
    #[command(flatten)]
    run: RunArgs,
}

fn data_path(path: Option<&Path>) -> Result<PathBuf> {
    Ok(match path {
        Some(p) => p.to_path_buf(),
        None => match std::env::var_os("LEEKWARS_PRIVATE") {
            Some(p) => PathBuf::from(p).join("data/game"),
            None => bail!("no game data: pass --data or set LEEKWARS_DATA or LEEKWARS_PRIVATE"),
        },
    })
}

fn load_items(data: &DataArg) -> Result<Items> {
    Ok(Items::load(&data_path(data.data.as_deref())?)?)
}

/// Runs a `lab loadout` command; connects to the ledger only for runs.
pub fn loadout(action: LoadoutAction, db: Option<&str>, json: bool) -> Result<()> {
    match action {
        LoadoutAction::Validate {
            files,
            obtainable,
            data,
        } => validate_files(&files, obtainable, &load_items(&data)?, json),
        LoadoutAction::Import {
            input,
            leek,
            level,
            out,
            data,
        } => import_cmd(
            &input,
            leek,
            level,
            out.as_deref(),
            &load_items(&data)?,
            json,
        ),
        LoadoutAction::Random {
            level,
            archetype,
            count,
            seed,
            any_items,
            out,
            data,
        } => {
            let items = load_items(&data)?;
            let policy = ItemPolicy {
                obtainable_only: !any_items,
            };
            let mut rng = Rng::new(seed);
            let loadouts: Vec<Loadout> = (0..count)
                .map(|i| {
                    let mut l = random(level, archetype, &items, &policy, &mut rng);
                    l.name = format!("{}-{i}", l.name);
                    l
                })
                .collect();
            emit(&loadouts, out.as_deref(), json)
        }
        LoadoutAction::Show { file, format, data } => {
            let items = load_items(&data)?;
            let l = Loadout::read(&file, &items)?;
            match format.as_str() {
                "toml" => print!("{}", l.to_toml()),
                "json" => print::json(&l),
                "official" => print::json(&l.to_official(&items)),
                "build" => print!(
                    "[[builds]]\n{}",
                    toml_text(&l.to_build(&items)).context("build")?
                ),
                "text" => show(&l, &items, json),
                other => bail!("unknown format `{other}` (text, toml, json, official, build)"),
            }
            Ok(())
        }
        LoadoutAction::Search(args) => run_search(*args, &mut super::connect(db)?, json),
        LoadoutAction::Counter(args) => run_counter(*args, &mut super::connect(db)?, json),
        LoadoutAction::Runs { limit } => {
            let runs = store::runs(&mut super::connect(db)?, limit)?;
            if json {
                print::json(&runs);
            } else {
                for r in runs {
                    println!(
                        "#{:<4} {:<7} {:<9} level {:<3} ai {} · pool {} · {}{}",
                        r.id,
                        r.kind,
                        r.status,
                        r.level,
                        r.ai,
                        r.suite,
                        r.started_at.get(..16).unwrap_or(&r.started_at),
                        r.state
                            .get("generation")
                            .map(|g| format!(" · {g} generations, {} fights", r.state["fights"]))
                            .unwrap_or_default(),
                    );
                }
            }
            Ok(())
        }
        LoadoutAction::Elites { run, top, out } => {
            let mut ledger = super::connect(db)?;
            let mut rows = store::elites(&mut ledger, run)?;
            if let Some(k) = top {
                rows.truncate(k);
            }
            if let Some(dir) = &out {
                let loadouts: Vec<Loadout> = rows
                    .iter()
                    .enumerate()
                    .map(|(i, r)| Loadout {
                        name: format!("run{run}-{}-{}", i + 1, r.cell.replace('/', "-")),
                        ..r.loadout.clone()
                    })
                    .collect();
                emit(&loadouts, Some(dir), json)?;
            }
            if json {
                print::json(&rows);
            } else {
                for r in &rows {
                    println!(
                        "{:<24} {:.3} over {:>4} pairs (since generation {})",
                        r.cell,
                        r.score.fitness(),
                        r.pairs,
                        r.generation
                    );
                }
            }
            Ok(())
        }
    }
}

fn toml_text<T: serde::Serialize>(v: &T) -> Result<String> {
    Ok(toml::to_string(v)?)
}

fn show(l: &Loadout, items: &Items, json: bool) {
    let v = validate(l, items, &Policy::default());
    let d = describe(l, items);
    if json {
        print::json(&json!({ "loadout": l, "validation": v, "descriptor": d, "cell": d.cell() }));
        return;
    }
    println!(
        "{} · level {} · capital {}/{} · cell {d}",
        l.name, l.level, v.capital_assigned, v.capital_available
    );
    println!(
        "  {}",
        v.stats
            .iter()
            .map(|(s, x)| format!("{s} {x}"))
            .collect::<Vec<_>>()
            .join(" · ")
    );
    let names = |kind, ids: &[i32]| {
        ids.iter()
            .map(|&i| items.name(kind, i))
            .collect::<Vec<_>>()
            .join(", ")
    };
    println!(
        "  weapons: {}",
        names(lab_loadout::Kind::Weapon, &l.weapons)
    );
    println!("  chips: {}", names(lab_loadout::Kind::Chip, &l.chips));
    let comps: Vec<i32> = l.components.iter().map(|c| c.item).collect();
    println!(
        "  components: {}",
        names(lab_loadout::Kind::Component, &comps)
    );
    for i in &v.issues {
        println!("  {:?}: {i}", i.severity());
    }
}

fn validate_files(files: &[PathBuf], obtainable: bool, items: &Items, json: bool) -> Result<()> {
    let policy = Policy {
        obtainable_only: obtainable,
    };
    let mut invalid = 0;
    let mut out = Vec::new();
    for f in files {
        let l = Loadout::read(f, items)?;
        let v = validate(&l, items, &policy);
        if !v.is_valid() {
            invalid += 1;
        }
        if json {
            out.push(json!({ "file": f, "valid": v.is_valid(), "validation": v }));
        } else {
            println!(
                "{}: {} (level {}, capital {}/{}, {} weapons, {} chips / {} RAM, {} component slots)",
                f.display(),
                if v.is_valid() { "valid" } else { "INVALID" },
                l.level,
                v.capital_assigned,
                v.capital_available,
                l.weapons.len(),
                l.chips.len(),
                v.stats[leekwars_data::Stat::Ram],
                v.component_slots,
            );
            for i in &v.issues {
                println!("  {}: {i}", format!("{:?}", i.severity()).to_lowercase());
            }
        }
    }
    if json {
        print::json(&out);
    }
    if invalid > 0 {
        bail!("{invalid} of {} loadouts are invalid", files.len());
    }
    Ok(())
}

/// Writes loadouts as TOML files in `dir`, or prints them.
fn emit(loadouts: &[Loadout], dir: Option<&Path>, json: bool) -> Result<()> {
    match dir {
        Some(dir) => {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
            for l in loadouts {
                let name = if l.name.is_empty() {
                    l.hash()[..12].to_owned()
                } else {
                    l.name.clone()
                };
                let path = dir.join(format!("{name}.toml"));
                std::fs::write(&path, l.to_toml()).with_context(|| path.display().to_string())?;
                if !json {
                    eprintln!("wrote {}", path.display());
                }
            }
        }
        None if json => print::json(&loadouts),
        None => {
            for l in loadouts {
                println!("{}", l.to_toml());
            }
        }
    }
    Ok(())
}

fn import_cmd(
    input: &Path,
    leek: Option<i64>,
    level: Option<u16>,
    out: Option<&Path>,
    items: &Items,
    json: bool,
) -> Result<()> {
    if input.is_dir() {
        return import_corpus(input, out, items, json);
    }
    let text = std::fs::read_to_string(input).with_context(|| input.display().to_string())?;
    let value: Value = serde_json::from_str(&text).with_context(|| input.display().to_string())?;
    let imported: Vec<Imported> = if import::is_official(&value) {
        let Some(level) = level else {
            bail!("an official loadout has no level: pass --level");
        };
        let loadout = import::from_official(&value, level, items)?;
        let real = loadout.stats(items);
        vec![Imported {
            source: input.display().to_string(),
            loadout,
            real,
            residual: Default::default(),
        }]
    } else if import::is_fight_record(&value) {
        import::from_record(&value, items)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .filter(|i| leek.is_none_or(|id| i.source.ends_with(&format!("entity {id}"))))
            .collect()
    } else {
        let id = value.get("id").and_then(Value::as_i64).unwrap_or(0);
        vec![import::from_leek(&value, items, &format!("leek {id}"))?]
    };
    if imported.is_empty() {
        bail!("no equipped leek in {}", input.display());
    }
    for i in &imported {
        let v = validate(&i.loadout, items, &Policy::default());
        if !json {
            eprintln!(
                "{}: level {}, {}{}",
                i.source,
                i.loadout.level,
                if v.is_valid() { "valid" } else { "INVALID" },
                if i.exact() {
                    String::new()
                } else {
                    format!(
                        "; not explained by the rules: {}",
                        import::describe_residual(&i.residual)
                    )
                }
            );
            for issue in v.errors() {
                eprintln!("  error: {issue}");
            }
        }
    }
    let loadouts: Vec<Loadout> = imported.into_iter().map(|i| i.loadout).collect();
    emit(&loadouts, out, json)
}

/// Validates every distinct leek of a corpus; prints aggregate numbers only (details, which
/// are private, go to `--out`).
fn import_corpus(dir: &Path, out: Option<&Path>, items: &Items, json: bool) -> Result<()> {
    let all = import::from_corpus(dir, items)?;
    let mut exact_valid = 0;
    let mut by_issue: std::collections::BTreeMap<String, usize> = Default::default();
    let mut residual_stats: std::collections::BTreeMap<String, usize> = Default::default();
    let mut lines = Vec::new();
    for i in &all {
        let v = validate(&i.loadout, items, &Policy::default());
        if v.is_valid() && i.exact() {
            exact_valid += 1;
        }
        for e in v.errors() {
            let kind = serde_json::to_value(e)
                .ok()
                .and_then(|x| x.get("issue").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            *by_issue.entry(kind).or_default() += 1;
        }
        for (s, x) in i.residual.iter() {
            if x != 0 {
                *residual_stats.entry(s.to_string()).or_default() += 1;
            }
        }
        if out.is_some() {
            lines.push(
                json!({
                    "source": i.source, "exact": i.exact(),
                    "residual": import::describe_residual(&i.residual),
                    "valid": v.is_valid(),
                    "errors": v.errors().map(ToString::to_string).collect::<Vec<_>>(),
                    "loadout": i.loadout,
                })
                .to_string(),
            );
        }
    }
    let unknown = all
        .iter()
        .filter(|i| !import::unknown_items(&i.loadout, items).is_empty())
        .count();
    let summary = json!({
        "leeks": all.len(),
        "valid_and_exact": exact_valid,
        "inexact": all.iter().filter(|i| !i.exact()).count(),
        "errors_by_kind": by_issue,
        "residual_by_stat": residual_stats,
        "with_unknown_items": unknown,
    });
    if let Some(path) = out {
        std::fs::write(path, lines.join("\n") + "\n")
            .with_context(|| path.display().to_string())?;
    }
    if json {
        print::json(&summary);
    } else {
        println!(
            "{} distinct leeks: {} valid and reproduced exactly; {} with characteristics the \
             rules do not explain (by characteristic: {:?}); errors by kind: {:?}; {} with items \
             unknown to the data",
            all.len(),
            exact_valid,
            summary["inexact"],
            residual_stats,
            by_issue,
            unknown
        );
    }
    Ok(())
}

/// Game data, items and the evaluator's prerequisites.
struct Ctx {
    data: lab_arena::GameData,
    items: Items,
}

fn ctx(run: &RunArgs) -> Result<Ctx> {
    if run.distributed {
        bail!("loadout searches do not run distributed yet (docs/jobs.md); drop --distributed");
    }
    let path = data_path(run.data.as_deref())?;
    Ok(Ctx {
        data: lab_arena::GameData::load(&path)?,
        items: Items::load(&path)?,
    })
}

fn load_pool(ledger: &mut Ledger, reference: &str, ctx: &Ctx) -> Result<(i32, Suite)> {
    let record = ledger.suite(reference)?;
    let suite = Suite::from_json(&record.content)?;
    if let Some(required) = &suite.data
        && *required != ctx.data.version.master_version
    {
        bail!(
            "suite `{}` needs game data {required}, loaded {}",
            suite.name,
            ctx.data.version.master_version
        );
    }
    Ok((record.id, suite))
}

fn evaluator<'a>(
    ctx: &'a Ctx,
    ledger: &mut Ledger,
    ai: &str,
    suite: &Suite,
    run: &RunArgs,
) -> Result<Evaluator<'a>> {
    let ai = load_ai(ledger, ai)?;
    let mut eval = Evaluator::new(
        &ctx.data.catalog,
        ai,
        &super::mode(run)?,
        run.threads,
        suite,
        super::cancel_on_ctrl_c(),
    )?;
    if let Some(p) = super::progress_printer() {
        eval.set_progress(p);
    }
    Ok(eval)
}

fn versions(ledger: &mut Ledger, ctx: &Ctx) -> Result<(i32, i32)> {
    Ok((
        ledger.data_version_id(&ctx.data.version)?,
        ledger.engine_version_id(&lab_arena::engine_version())?,
    ))
}

fn run_search(args: SearchArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let ctx = ctx(&args.run)?;
    let (data_id, engine_id) = versions(ledger, &ctx)?;
    // A new run takes its parameters from the arguments; a resumed one from the ledger.
    let (run_id, ai_ref, suite_ref, mut params, start, resumed) = if let Some(id) = args.resume {
        let r = store::run(ledger, id)?;
        if r.kind != "search" {
            bail!("run #{id} is a {} run", r.kind);
        }
        if (r.data_version_id, r.engine_version_id) != (data_id, engine_id) {
            bail!(
                "run #{id} was played with data {} and engine {}; this build has {} and {}: \
                 results would not be comparable (B-005)",
                r.data_version,
                r.engine_version,
                ctx.data.version.key(),
                lab_arena::engine_version().key()
            );
        }
        let params: SearchParams = serde_json::from_value(r.params["search"].clone())
            .context("stored search parameters")?;
        let start: Option<Loadout> = serde_json::from_value(r.params["start"].clone()).ok();
        let state: State = serde_json::from_value(r.state.clone()).unwrap_or_default();
        store::reopen_run(ledger, id)?;
        (
            id,
            format!("#{}", r.ai_id),
            format!("#{}", r.suite_id),
            params,
            start,
            Some(state),
        )
    } else {
        let (Some(ai), Some(level), Some(pool)) = (&args.ai, args.level, &args.pool) else {
            bail!("a new search needs --ai, --level and --pool (or --resume RUN)");
        };
        let start = match &args.start {
            Some(f) => {
                let l = Loadout::read(f, &ctx.items)?;
                let v = validate(&l, &ctx.items, &Policy::default());
                if !v.is_valid() {
                    let errors: Vec<String> = v.errors().map(ToString::to_string).collect();
                    bail!(
                        "{}: invalid start loadout: {}",
                        f.display(),
                        errors.join("; ")
                    );
                }
                Some(l)
            }
            None => None,
        };
        let d = SearchParams::default();
        let params = SearchParams {
            level,
            seed: args.seed.unwrap_or(d.seed),
            initial: args.initial.unwrap_or(d.initial),
            batch: args.batch.unwrap_or(d.batch),
            opponents: args.opponents.unwrap_or(d.opponents),
            seeds: args.seeds.unwrap_or(d.seeds),
            archetypes: if args.archetype.is_empty() {
                d.archetypes.clone()
            } else {
                args.archetype.clone()
            },
            policy: ItemPolicy {
                obtainable_only: !args.any_items,
            },
            ..d
        };
        (0, ai.clone(), pool.clone(), params, start, None)
    };
    if let Some(g) = args.generations {
        params.generations = g;
    }
    if let Some(b) = args.budget {
        params.budget = b;
    }
    if let Some(s) = &start
        && s.level != params.level
    {
        bail!(
            "the start loadout is level {}, the search {}",
            s.level,
            params.level
        );
    }
    let (suite_id, suite) = load_pool(ledger, &suite_ref, &ctx)?;
    let mut eval = evaluator(&ctx, ledger, &ai_ref, &suite, &args.run)?;
    let ai_id = eval.ai().record.id;
    let (ai_label, threads) = (eval.ai().label(), eval.threads());
    let run_id = if resumed.is_some() {
        run_id
    } else {
        store::create_run(
            ledger,
            &NewRun {
                kind: RunKind::Search,
                ai_id,
                suite_id,
                level: params.level,
                data_version_id: data_id,
                engine_version_id: engine_id,
                params: json!({ "search": params, "start": start }),
            },
        )?
    };
    let mut search = Search::new(params, &mut eval, &ctx.items, &suite.builds, start.clone())?;
    if let Some(state) = resumed {
        let rows = store::elites(ledger, run_id)?;
        search.restore(&rows, state)?;
    }
    if !json {
        eprintln!(
            "loadout search #{run_id}: level {} · ai {} · pool {} ({} near-level builds) · {} threads · data {}",
            search.params.level,
            ai_label,
            suite.name,
            search.pool().len(),
            threads,
            ctx.data.version.key(),
        );
    }
    let status = search::run(ledger, run_id, &mut search, &mut |r| {
        if !json {
            eprintln!(
                "\rgeneration {:>3}: {} candidates, {} elites re-scored · +{} cells, {} replaced · {} cells · best {} · {} fights{}",
                r.generation,
                r.candidates,
                r.incumbents,
                r.new_cells,
                r.replaced,
                r.cells,
                r.best
                    .as_ref()
                    .map(|(c, f)| format!("{c} {f:.3}"))
                    .unwrap_or_default(),
                r.fights,
                " ".repeat(10),
            );
        }
    })?;
    // Confirmation of the top builds against the start (or the best initial build).
    let mut confirmations: Vec<Confirmation> = Vec::new();
    let reference = start.clone().or_else(|| {
        search
            .archive
            .values()
            .filter(|e| e.generation == 0)
            .max_by(|a, b| a.score.fitness().total_cmp(&b.score.fitness()))
            .map(|e| e.loadout.clone())
    });
    if status == "done"
        && let Some(reference) = &reference
    {
        let top: Vec<(String, Loadout)> = search
            .top(args.top)
            .into_iter()
            .filter(|(_, e)| e.loadout.hash() != reference.hash())
            .map(|(c, e)| (c.to_owned(), e.loadout.clone()))
            .collect();
        let pool = search.pool().to_vec();
        let confirm = ConfirmParams {
            max_pairs: args.confirm_pairs,
            round: super::round(&args.run, threads),
            seed: search.params.seed ^ 0xC0FF_EE00,
            ..ConfirmParams::default()
        };
        for (cell, l) in &top {
            let Some(c) = search::confirm(
                search.evaluator(),
                &ctx.items,
                cell,
                l,
                reference,
                &pool,
                &confirm,
            )?
            else {
                break;
            };
            if !json {
                let e = c.head_to_head.estimate();
                eprintln!(
                    "\rconfirm {cell}: {} · head-to-head {:.3} ({:+.0} ± {:.0} Elo, {} pairs) · pool {:.3} vs start {:.3}{}",
                    c.verdict
                        .map(|v| v.describe("elite", "start"))
                        .unwrap_or_else(|| "undecided".into()),
                    e.score,
                    e.elo,
                    e.elo_error(),
                    e.pairs,
                    c.pool.fitness(),
                    c.start_pool.fitness(),
                    " ".repeat(10),
                );
            }
            let rows = [
                (c.loadout.clone(), Some("start".to_owned()), c.head_to_head),
                (c.loadout.clone(), None, c.pool),
                (reference.clone(), None, c.start_pool),
            ]
            .map(|(loadout, opponent, score)| ScoreRow {
                generation: -1,
                loadout,
                opponent,
                score,
            });
            let state = serde_json::to_value(search.state)?;
            store::save_generation(ledger, run_id, &state, &[], &rows)?;
            confirmations.push(c);
        }
    }
    let summary = search::summary(&search, &confirmations);
    store::finish_run(ledger, run_id, status, &summary)?;
    if let Some(dir) = &args.out {
        let loadouts: Vec<Loadout> = search
            .top(args.top.max(1))
            .into_iter()
            .enumerate()
            .map(|(i, (c, e))| Loadout {
                name: format!("run{run_id}-{}-{}", i + 1, c.replace('/', "-")),
                ..e.loadout.clone()
            })
            .collect();
        emit(&loadouts, Some(dir), json)?;
    }
    if json {
        print::json(&json!({ "run": run_id, "status": status, "summary": summary }));
    } else {
        println!(
            "search #{run_id} {status}: {} generations, {} fights, {} cells",
            search.state.generation,
            search.state.fights,
            search.archive.len()
        );
        for (c, e) in search.top(5) {
            println!(
                "  {c:<24} {:.3} over {} pairs  {}",
                e.score.fitness(),
                e.score.pairs(),
                e.loadout.hash().get(..12).unwrap_or_default()
            );
        }
    }
    Ok(())
}

fn run_counter(args: CounterArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let ctx = ctx(&args.run)?;
    let (data_id, engine_id) = versions(ledger, &ctx)?;
    let mine: Vec<Loadout> = args
        .mine
        .iter()
        .map(|f| Loadout::read(f, &ctx.items))
        .collect::<Result<_, _>>()?;
    for (f, l) in args.mine.iter().zip(&mine) {
        let v = validate(l, &ctx.items, &Policy::default());
        for e in v.errors() {
            eprintln!("warning: {}: {e}", f.display());
        }
    }
    let (suite_id, suite) = load_pool(ledger, &args.pool, &ctx)?;
    let mut eval = evaluator(&ctx, ledger, &args.ai, &suite, &args.run)?;
    let params = CounterParams {
        seeds: args.seeds,
        with_capital: args.with_capital,
        seed: args.seed,
        level_gap: args.level_gap,
    };
    let run_id = store::create_run(
        ledger,
        &NewRun {
            kind: RunKind::Counter,
            ai_id: eval.ai().record.id,
            suite_id,
            level: mine[0].level,
            data_version_id: data_id,
            engine_version_id: engine_id,
            params: json!({ "counter": params, "mine": mine }),
        },
    )?;
    let Some(report) = counter_pick(&mut eval, &ctx.items, &mine, &suite.builds, &params)? else {
        store::finish_run(ledger, run_id, "cancelled", &Value::Null)?;
        bail!("cancelled");
    };
    let rows: Vec<ScoreRow> = report
        .candidates
        .iter()
        .zip(&report.matrix)
        .flat_map(|(c, row)| {
            report.opponents.iter().zip(row).map(|(o, s)| ScoreRow {
                generation: 0,
                loadout: c.loadout.clone(),
                opponent: Some(o.name.clone()),
                score: *s,
            })
        })
        .collect();
    store::save_generation(ledger, run_id, &json!({}), &[], &rows)?;
    let summary = counter_summary(&report);
    store::finish_run(ledger, run_id, "done", &summary)?;
    if json {
        print::json(&json!({ "run": run_id, "report": report, "summary": summary }));
    } else {
        print_counter(run_id, &report);
    }
    Ok(())
}

fn counter_summary(r: &CounterReport) -> Value {
    json!({
        "candidates": r.candidates.iter().map(|c| json!({
            "name": c.name, "loadout": c.loadout.hash(), "restat": c.restat, "notes": c.notes,
        })).collect::<Vec<_>>(),
        "per_archetype": r.per_archetype.iter().map(|p| json!({
            "archetype": p.archetype, "opponents": p.opponents,
            "pick": r.candidates[p.pick].name, "holdout": p.holdout, "base_holdout": p.base_holdout,
        })).collect::<Vec<_>>(),
        "best_single": r.candidates[r.best_single].name,
        "holdout": { "policy": r.holdout_policy, "single": r.holdout_single, "base": r.holdout_base },
    })
}

fn print_counter(run_id: i64, r: &CounterReport) {
    println!(
        "counter-pick #{run_id}: {} loadouts × {} opponents",
        r.candidates.len(),
        r.opponents.len()
    );
    for (i, c) in r.candidates.iter().enumerate() {
        println!(
            "  [{i}] {}{}{}",
            c.name,
            if i == 0 { " (base)" } else { "" },
            if c.restat { " (needs a restat)" } else { "" }
        );
        for n in &c.notes {
            println!("      {n}");
        }
    }
    print!("  {:<28}", "opponent (archetype)");
    for i in 0..r.candidates.len() {
        print!(" {:>6}", format!("[{i}]"));
    }
    println!("  best");
    for (j, o) in r.opponents.iter().enumerate() {
        print!("  {:<28}", format!("{} ({})", o.name, o.archetype));
        for row in &r.matrix {
            print!(" {:>6.3}", row[j].fitness());
        }
        println!("  [{}]", r.best_per_opponent[j]);
    }
    println!("  recommendation (chosen on half the seeds, scored on the other half):");
    for p in &r.per_archetype {
        println!(
            "    against {} ({} opponents): wear [{}] {} — {:.3} (base {:.3})",
            p.archetype, p.opponents, p.pick, r.candidates[p.pick].name, p.holdout, p.base_holdout
        );
    }
    println!(
        "  holdout: per-archetype picks {:.3} · best single [{}] {:.3} · base {:.3}",
        r.holdout_policy, r.best_single, r.holdout_single, r.holdout_base
    );
}
