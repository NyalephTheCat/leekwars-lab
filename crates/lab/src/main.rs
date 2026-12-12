//! `lab`: the command line of the Leek Wars lab (unofficial). A thin front-end over
//! `lab-ledger` and `lab-arena`; see `docs/cli.md`.

mod boss;
mod fight;
mod jobs;
mod loadout;
mod plan;
mod print;
mod profile;
mod tune;
mod versions;

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use lab_arena::stats::{Pentanomial, Sprt, TestParams, score_from_elo};
use lab_arena::{Arena, Cores, GameData, MatchOptions, Mode, SuiteFile};
use lab_ledger::cluster::{Cluster, DATABASE, Status};
use lab_ledger::{AiBundle, FightQuery, Ledger, StoredFight, Versions};
use leekwars_batch::{Cancel, Progress};
use serde_json::json;

#[derive(Parser)]
#[command(
    name = "lab",
    version,
    about = "Leek Wars lab: AI matches, scorecards and ratings over a PostgreSQL ledger (unofficial)"
)]
struct Cli {
    /// Ledger connection (`postgresql://…` or `host=… dbname=…`); default: the user-level
    /// cluster, started on demand.
    #[arg(long, global = true, env = "LEEKWARS_LAB_DB")]
    db: Option<String>,
    /// Print JSON instead of text.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// The user-level ledger cluster (~/.local/share/leekwars/pg, port 5433).
    Db {
        #[command(subcommand)]
        action: DbAction,
    },
    /// AI bundles.
    Ai {
        #[command(subcommand)]
        action: AiAction,
    },
    /// Suites.
    Suite {
        #[command(subcommand)]
        action: SuiteAction,
    },
    /// A few fights of A against B, shown one by one (debugging): AI errors, operations,
    /// debug lines; AIs from the ledger or folders on disk.
    Fight(Box<fight::FightArgs>),
    /// Sequential match of A against B: paired fights until the test decides.
    Match(MatchArgs),
    /// Scorecard of an AI against opponents, per fight type.
    Scorecard(ScorecardArgs),
    /// Round robin: win-rate matrix and Bradley–Terry ratings.
    Matrix(MatrixArgs),
    /// Query the ledger.
    Results {
        #[command(subcommand)]
        action: ResultsAction,
    },
    /// Tune an AI's `@tune` constants (SPSA or CEM over paired fights, then a confirmation
    /// match on held-out pairs); `lab tune status|show|resume|export` manage runs.
    Tune(Box<tune::TuneArgs>),
    /// Leek loadouts: validate, import real leeks, random builds, MAP-Elites search,
    /// counter-picking.
    Loadout {
        #[command(subcommand)]
        action: loadout::LoadoutAction,
    },
    /// Play queued jobs of other machines' `--distributed` commands (this build's engine
    /// version only) until stopped (Ctrl-C).
    Worker(jobs::WorkerArgs),
    /// The distributed job queue: list, status (jobs and workers), cancel, retry, purge.
    Jobs {
        #[command(subcommand)]
        action: jobs::JobsAction,
    },
    /// Plan an account's changes under its means: item costs (owned, crafted, bought),
    /// feasibility of a proposal, constrained search per leek, pool test of a candidate.
    Plan {
        #[command(subcommand)]
        action: plan::PlanAction,
    },
    /// Regression gate: a revision of a registered AI against its last accepted version on
    /// each suite; accepted versions form its lineage (`--status`, `--accept`).
    Gate(Box<versions::GateArgs>),
    /// Boss fights: an account's leeks against a boss's mobs (win rates, item search).
    Boss {
        #[command(subcommand)]
        action: boss::BossAction,
    },
    /// Operation profile of an AI over a suite's fights: the functions and source lines that
    /// spend its operations, per run and per turn (interpreter).
    Profile(Box<profile::ProfileArgs>),
}

#[derive(Subcommand)]
enum DbAction {
    /// Create the cluster (idempotent).
    Init,
    /// Start the server and create the ledger database (idempotent).
    Start,
    /// Stop the server (idempotent).
    Stop,
    /// Whether it runs, and the schema version.
    Status,
    /// A `postgresql://` URL for other machines (through an SSH tunnel to port 5433).
    Url,
}

#[derive(Subcommand)]
enum AiAction {
    /// Bundle every file of an AI folder into the ledger.
    Add {
        /// The AI's root folder.
        path: PathBuf,
        /// Entry file, relative to the folder.
        #[arg(long, default_value = "main.ls")]
        entry: String,
        /// Name to point at this bundle (default: the folder's name).
        #[arg(long)]
        name: Option<String>,
        /// LeekScript version (default: `// @version:N` of the entry file, else 4).
        #[arg(long)]
        version: Option<u8>,
        /// Strict mode (default: `// @strict` in the entry file).
        #[arg(long)]
        strict: Option<bool>,
    },
    /// List AIs.
    List,
    /// Git repositories whose revisions are AIs: `<name>@<rev>` (`sprout@HEAD~3`, `sprout@v1`,
    /// `sprout@worktree`, `sprout@accepted`).
    Repo {
        #[command(subcommand)]
        action: versions::RepoAction,
    },
    /// Commits changing a registered AI's files, with their bundles, gates and matches.
    Versions(versions::VersionsArgs),
}

#[derive(Subcommand)]
enum SuiteAction {
    /// Resolve a suite file (draw its builds) and store that version.
    Add {
        /// The suite file (TOML).
        file: PathBuf,
        /// Root of relative corpus paths (default: $LEEKWARS_PRIVATE).
        #[arg(long, env = "LEEKWARS_PRIVATE")]
        private: Option<PathBuf>,
    },
    /// List suite versions.
    List,
    /// Show a suite (name: latest version, or hash prefix, or #id).
    Show {
        /// The suite.
        suite: String,
    },
}

#[derive(Args, Clone)]
struct RunArgs {
    /// Run AIs with the Cranelift JIT.
    #[arg(long, conflicts_with = "plugin")]
    jit: bool,
    /// Run AIs from native plugins compiled ahead of time (cached).
    #[arg(long)]
    plugin: bool,
    /// Worker threads (default: all CPUs).
    #[arg(long, default_value_t = 0)]
    threads: usize,
    /// Game data: a snapshot directory, a directory of snapshots or a get-all JSON file
    /// (default: $LEEKWARS_DATA, else $LEEKWARS_PRIVATE/data/game).
    #[arg(long, env = "LEEKWARS_DATA")]
    data: Option<PathBuf>,
    /// Pairs per round (default: 4 per thread, at least 16; 128 with --distributed).
    #[arg(long)]
    round: Option<u32>,
    /// Play the fights on `lab worker` processes (any machine reaching the ledger, same
    /// engine build) instead of local threads; results are the same.
    #[arg(long)]
    distributed: bool,
    /// Pairs per job with --distributed.
    #[arg(long, default_value_t = 4, requires = "distributed")]
    job_pairs: u32,
}

#[derive(Args)]
struct MatchArgs {
    /// AI A (the one evaluated).
    a: String,
    /// AI B (the reference).
    b: String,
    /// Suite.
    #[arg(long)]
    suite: String,
    #[command(flatten)]
    run: RunArgs,
    /// Stop after this many fights even if undecided.
    #[arg(long, default_value_t = 20_000)]
    max_fights: u32,
    /// Elo difference A − B under H0.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    elo0: f64,
    /// Elo difference A − B under H1.
    #[arg(long, default_value_t = 20.0, allow_hyphen_values = true)]
    elo1: f64,
    /// H0 and H1 as A's expected score instead (e.g. `--p0 0.5 --p1 0.55`).
    #[arg(long, requires = "p1", conflicts_with_all = ["elo0", "elo1"])]
    p0: Option<f64>,
    /// See `--p0`.
    #[arg(long, requires = "p0")]
    p1: Option<f64>,
    /// False positive rate.
    #[arg(long, default_value_t = 0.05)]
    alpha: f64,
    /// False negative rate.
    #[arg(long, default_value_t = 0.05)]
    beta: f64,
    /// Only test whether A is better (classic SPRT), not which one is.
    #[arg(long)]
    one_sided: bool,
    /// No test: play exactly this many pairs.
    #[arg(long)]
    fixed: Option<u32>,
    /// Cores of every leek A controls instead of its build's (whichever side A plays).
    #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
    cores_a: Option<i32>,
    /// Cores of every leek B controls instead of its build's.
    #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
    cores_b: Option<i32>,
}

#[derive(Args)]
struct ScorecardArgs {
    /// The AI.
    ai: String,
    /// Opponents (repeat, list, or separate with commas).
    #[arg(long, num_args = 1.., required = true, value_delimiter = ',')]
    vs: Vec<String>,
    /// Suites (one per fight type, usually).
    #[arg(long, num_args = 1.., required = true, value_delimiter = ',')]
    suite: Vec<String>,
    /// Pairs per (suite, opponent).
    #[arg(long, default_value_t = 50)]
    pairs: u32,
    /// Play nothing: aggregate the fights already in the ledger.
    #[arg(long)]
    from_ledger: bool,
    /// Aggregate fights of different data or engine versions (with --from-ledger).
    #[arg(long)]
    allow_mixed: bool,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Args)]
struct MatrixArgs {
    /// The AIs.
    #[arg(num_args = 2.., required = true)]
    ais: Vec<String>,
    /// Suite.
    #[arg(long)]
    suite: String,
    /// Pairs per couple of AIs.
    #[arg(long, default_value_t = 50)]
    pairs: u32,
    /// Play nothing: use the fights already in the ledger.
    #[arg(long)]
    from_ledger: bool,
    /// Aggregate fights of different data or engine versions (with --from-ledger).
    #[arg(long)]
    allow_mixed: bool,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Subcommand)]
enum ResultsAction {
    /// Recent matches.
    Matches {
        /// Only matches of this AI.
        #[arg(long)]
        ai: Option<String>,
        /// How many.
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// One match, with its fights on request.
    Match {
        /// Match id.
        id: i64,
        /// List its fights.
        #[arg(long)]
        fights: bool,
    },
    /// A against B over every stored fight (refused across data or engine versions unless
    /// --allow-mixed).
    Summary {
        /// AI A.
        a: String,
        /// AI B.
        b: String,
        /// Only this suite.
        #[arg(long)]
        suite: Option<String>,
        /// Aggregate different data or engine versions anyway.
        #[arg(long)]
        allow_mixed: bool,
    },
    /// Stored scorecards of an AI.
    Scorecards {
        /// The AI.
        ai: String,
    },
    /// Engine versions seen by the ledger (and the one of this build).
    Engines,
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    match cli.command {
        Command::Db { action } => db(action, cli.db.as_deref(), json),
        Command::Ai { action } => ai(action, &mut connect(cli.db.as_deref())?, json),
        Command::Suite { action } => suite(action, &mut connect(cli.db.as_deref())?, json),
        Command::Match(args) => run_match(args, &mut connect(cli.db.as_deref())?, json),
        Command::Scorecard(args) => scorecard(args, &mut connect(cli.db.as_deref())?, json),
        Command::Matrix(args) => matrix(args, &mut connect(cli.db.as_deref())?, json),
        Command::Results { action } => results(action, &mut connect(cli.db.as_deref())?, json),
        Command::Tune(args) => tune::tune(*args, &mut connect(cli.db.as_deref())?, json),
        Command::Loadout { action } => loadout::loadout(action, cli.db.as_deref(), json),
        Command::Worker(args) => jobs::worker(args, &conn_string(cli.db.as_deref())?, json),
        Command::Jobs { action } => jobs::jobs(action, &mut connect(cli.db.as_deref())?, json),
        Command::Plan { action } => plan::plan(action, cli.db.as_deref(), json),
        Command::Gate(args) => versions::gate(*args, &mut connect(cli.db.as_deref())?, json),
        Command::Boss { action } => boss::boss(action, &mut connect(cli.db.as_deref())?, json),
        Command::Fight(args) => fight::fight(*args, &mut connect(cli.db.as_deref())?, json),
        Command::Profile(args) => profile::profile(*args, &mut connect(cli.db.as_deref())?, json),
    }
}

/// Connects to `--db`, or to the user-level cluster (started if it is stopped).
fn connect(db: Option<&str>) -> Result<Ledger> {
    Ledger::connect(&conn_string(db)?).context("connecting to the ledger")
}

/// `--db`, or the user-level cluster's connection (started if it is stopped).
fn conn_string(db: Option<&str>) -> Result<String> {
    if let Some(conn) = db {
        return Ok(conn.to_owned());
    }
    let cluster = Cluster::user()?;
    match cluster.status()? {
        Status::Missing => bail!(
            "no ledger cluster in {} (run `lab db init && lab db start`, or pass --db)",
            cluster.root().display()
        ),
        Status::Stopped => {
            eprintln!("starting the ledger cluster ({})", cluster.root().display());
            cluster.start()?;
        }
        Status::Running => {}
    }
    Ok(cluster.conn_string(DATABASE))
}

fn db(action: DbAction, db: Option<&str>, json: bool) -> Result<()> {
    let cluster = Cluster::user()?;
    let root = cluster.root().display().to_string();
    let (done, what) = match action {
        DbAction::Init => (cluster.init()?, "initialised"),
        DbAction::Start => (cluster.start()?, "started"),
        DbAction::Stop => (cluster.stop()?, "stopped"),
        DbAction::Status => {
            let status = cluster.status()?;
            let schema = if status == Status::Running {
                let conn = db.map_or_else(|| cluster.conn_string(DATABASE), str::to_owned);
                Ledger::connect(&conn)
                    .and_then(|mut l| l.schema_version())
                    .ok()
            } else {
                None
            };
            if json {
                print::json(&json!({
                    "root": root, "port": cluster.port(), "status": status.to_string(),
                    "schema_version": schema,
                }));
            } else {
                println!("ledger cluster {root} (port {}): {status}", cluster.port());
                if let Some(v) = schema {
                    println!("schema version {v}");
                }
            }
            return Ok(());
        }
        DbAction::Url => {
            let url = cluster.url(DATABASE)?;
            if json {
                print::json(&json!({ "url": url, "local": cluster.conn_string(DATABASE) }));
            } else {
                println!("{url}");
            }
            return Ok(());
        }
    };
    if json {
        print::json(&json!({ "root": root, "changed": done, "action": what }));
    } else if done {
        println!("ledger cluster {root}: {what}");
    } else {
        println!("ledger cluster {root}: already {what}");
    }
    Ok(())
}

fn ai(action: AiAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        AiAction::Add {
            path,
            entry,
            name,
            version,
            strict,
        } => {
            let path = path
                .canonicalize()
                .with_context(|| format!("{}", path.display()))?;
            let name = name.unwrap_or_else(|| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "ai".to_owned())
            });
            let bundle = AiBundle::from_dir(&path, &entry, version, strict)?;
            let source = path.display().to_string();
            let (record, created) = ledger.put_ai(&bundle, Some(&name), Some(&source))?;
            if json {
                print::json(&json!({ "ai": record, "created": created }));
            } else {
                println!(
                    "{} {name} → {} ({} files, {} bytes, LeekScript {}{})",
                    if created { "added" } else { "unchanged" },
                    &record.hash[..16],
                    record.files,
                    record.size,
                    record.version,
                    if record.strict { ", strict" } else { "" },
                );
            }
        }
        AiAction::List => {
            let ais = ledger.ais()?;
            if json {
                print::json(&ais);
            } else {
                print::ais(&ais);
            }
        }
        AiAction::Repo { action } => versions::repo(action, ledger, json)?,
        AiAction::Versions(args) => versions::versions(args, ledger, json)?,
    }
    Ok(())
}

/// "4 per side", or "10 leeks" for a battle royale.
fn leeks_text(s: &lab_arena::Suite) -> String {
    match s.players {
        Some(n) if s.fight_type.is_royale() => format!("{n} leeks"),
        _ => format!("{} per side", s.team_size),
    }
}

fn suite(action: SuiteAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        SuiteAction::Add { file, private } => {
            let parsed = SuiteFile::read(&file)?;
            let suite = parsed.resolve(private.as_deref())?;
            let hash = suite.hash();
            let (record, created) = ledger.put_suite(
                &suite.name,
                &hash,
                suite.fight_type.name(),
                &suite.to_json(),
                Some(&file.display().to_string()),
            )?;
            if json {
                print::json(&json!({
                    "id": record.id, "name": record.name, "hash": record.hash,
                    "created": created, "builds": suite.builds.len(),
                    "provenance": suite.provenance,
                }));
            } else {
                println!(
                    "{} suite {} #{} {} ({}, {}, {} builds, pairing {:?})",
                    if created { "added" } else { "unchanged" },
                    record.name,
                    record.id,
                    &record.hash[..16],
                    suite.fight_type.name(),
                    leeks_text(&suite),
                    suite.builds.len(),
                    suite.pairing,
                );
            }
        }
        SuiteAction::List => {
            let suites = ledger.suites()?;
            if json {
                print::json(&suites);
            } else {
                print::suites(&suites);
            }
        }
        SuiteAction::Show { suite } => {
            let record = ledger.suite(&suite)?;
            if json {
                print::json(&record);
            } else {
                let s = lab_arena::Suite::from_json(&record.content)?;
                println!(
                    "suite {} #{} {}\n  {}\n  {} · {} · context {} · {} turns · seed {} · pairing {:?}",
                    s.name,
                    record.id,
                    record.hash,
                    s.description,
                    s.fight_type.name(),
                    leeks_text(&s),
                    s.context,
                    s.max_turns,
                    s.seed,
                    s.pairing
                );
                if let Some(p) = &s.provenance {
                    println!("  drawn: {p}");
                }
                let levels: Vec<i32> = s.builds.iter().map(|b| b.level).collect();
                println!(
                    "  {} builds, levels {}–{}",
                    s.builds.len(),
                    levels.iter().min().unwrap_or(&0),
                    levels.iter().max().unwrap_or(&0)
                );
            }
        }
    }
    Ok(())
}

/// The game data of a run.
/// The game data of a command playing `suites` (ledger references): in a directory of
/// snapshots, the one they require (`data = …`) if they agree on one, else the latest.
fn load_data<S: AsRef<str>>(
    path: Option<&Path>,
    ledger: &mut Ledger,
    suites: &[S],
) -> Result<GameData> {
    let path = match path {
        Some(p) => p.to_path_buf(),
        None => match std::env::var_os("LEEKWARS_PRIVATE") {
            Some(p) => PathBuf::from(p).join("data/game"),
            None => bail!("no game data: pass --data or set LEEKWARS_DATA or LEEKWARS_PRIVATE"),
        },
    };
    let mut pins = std::collections::BTreeSet::new();
    for s in suites {
        let record = ledger.suite(s.as_ref())?;
        pins.insert(lab_arena::Suite::from_json(&record.content)?.data);
    }
    // Suites requiring different data, or some none: the latest (load_suite says which fails).
    let pin = match (pins.len(), pins.first()) {
        (1, Some(Some(v))) => Some(v.as_str()),
        _ => None,
    };
    Ok(GameData::load_pinned(&path, pin)?)
}

fn mode(run: &RunArgs) -> Result<Mode> {
    Ok(if run.plugin {
        let base = match std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => {
                PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".cache")
            }
        };
        Mode::Plugin {
            cache: base.join("leekwars/lab/plugins"),
        }
    } else if run.jit {
        Mode::Jit
    } else {
        Mode::Interpreter
    })
}

/// Ctrl-C cancels the running batch (a second one exits).
fn cancel_on_ctrl_c() -> Cancel {
    let cancel = Cancel::new();
    let token = cancel.clone();
    let _ = ctrlc::set_handler(move || {
        if token.is_cancelled() {
            std::process::exit(130);
        }
        eprintln!("\ncancelling: finishing the fights in progress (Ctrl-C again to quit)");
        token.cancel();
    });
    cancel
}

/// A progress line on stderr when it is a terminal (at most 5 updates per second).
fn progress_printer() -> Option<impl Fn(Progress) + Sync + Send> {
    if !std::io::stderr().is_terminal() {
        return None;
    }
    let start = Instant::now();
    let last = AtomicU64::new(0);
    Some(move |p: Progress| {
        let now = start.elapsed().as_millis() as u64;
        let prev = last.load(Ordering::Relaxed);
        if (now >= prev + 200 || p.done == p.total)
            && last
                .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            eprint!("\r  round: {}/{} fights   ", p.done, p.total);
        }
    })
}

fn arena<'a>(ledger: &'a mut Ledger, data: &'a GameData, run: &RunArgs) -> Result<Arena<'a>> {
    if run.distributed {
        // Fights run on the workers: one local thread is enough.
        let mut arena = Arena::new(ledger, data, 1, mode(run)?, cancel_on_ctrl_c())?;
        arena.set_remote(jobs::distributed(data, run.job_pairs)?);
        return Ok(arena);
    }
    let mut arena = Arena::new(ledger, data, run.threads, mode(run)?, cancel_on_ctrl_c())?;
    if let Some(p) = progress_printer() {
        arena.set_progress(p);
    }
    Ok(arena)
}

fn round(run: &RunArgs, threads: usize) -> u32 {
    run.round.unwrap_or_else(|| {
        if run.distributed {
            128
        } else {
            u32::try_from(threads * 4).unwrap_or(64).max(16)
        }
    })
}

/// `$XDG_CACHE_HOME`, else `~/.cache`.
fn cache_dir() -> Result<PathBuf> {
    Ok(
        match std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => {
                PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".cache")
            }
        },
    )
}

fn run_match(args: MatchArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let data = load_data(args.run.data.as_deref(), ledger, &[&args.suite])?;
    let mut arena = arena(ledger, &data, &args.run)?;
    let a = arena.load_ai(&args.a)?;
    let b = arena.load_ai(&args.b)?;
    let (suite_rec, suite) = arena.load_suite(&args.suite)?;
    let (elo0, elo1) = match (args.p0, args.p1) {
        (Some(p0), Some(p1)) => (
            lab_arena::stats::elo_from_score(p0),
            lab_arena::stats::elo_from_score(p1),
        ),
        _ => (args.elo0, args.elo1),
    };
    let test = args.fixed.is_none().then_some(TestParams {
        sprt: Sprt {
            elo0,
            elo1,
            alpha: args.alpha,
            beta: args.beta,
        },
        two_sided: !args.one_sided,
        mirror: None,
    });
    let cores = Cores {
        a: args.cores_a,
        b: args.cores_b,
    };
    let options = MatchOptions {
        test,
        max_pairs: args.fixed.unwrap_or(args.max_fights / 2),
        round: round(&args.run, arena.threads()),
        cores,
        same_after: None,
    };
    if !json {
        eprintln!(
            "{} vs {} on {} ({}, {} builds{}) · {} threads · {} · data {} · engine {}",
            a.label(),
            b.label(),
            suite.name,
            suite.fight_type.name(),
            suite.builds.len(),
            if cores.is_none() {
                String::new()
            } else {
                format!(" · {}", cores.describe())
            },
            arena.threads(),
            mode(&args.run)?.name(),
            data.version.key(),
            arena.engine().description(),
        );
        if let Some(t) = &test {
            let (lo, hi) = t.sprt.bounds();
            eprintln!(
                "SPRT{} H0: {:+} Elo (score {:.3}) vs H1: {:+} Elo (score {:.3}), α={} β={}, LLR bounds [{lo:.2}, {hi:.2}]",
                if t.two_sided { " (two-sided)" } else { "" },
                elo0,
                score_from_elo(elo0),
                elo1,
                score_from_elo(elo1),
                args.alpha,
                args.beta,
            );
        }
    }
    let report = arena.run_match(&a, &b, &suite_rec, &suite, &options, &mut |p| {
        if !json {
            print::progress(p);
        }
    })?;
    if json {
        print::json(&report);
    } else {
        print::match_report(&report);
    }
    Ok(())
}

fn scorecard(args: ScorecardArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let versions = if args.allow_mixed {
        Versions::AllowMixed
    } else {
        Versions::Strict
    };
    let ai = ledger.ai(&args.ai)?;
    let mut opponents = Vec::new();
    for o in &args.vs {
        opponents.push(ledger.ai(o)?);
    }
    let mut suites = Vec::new();
    for s in &args.suite {
        suites.push(ledger.suite(s)?);
    }
    let fights: Vec<StoredFight>;
    let match_ids: Vec<i64>;
    if args.from_ledger {
        let all = ledger.fights(
            &FightQuery {
                ai: Some(ai.id),
                ..Default::default()
            },
            Versions::AllowMixed,
        )?;
        fights = lab_ledger::dedup_fights(all)
            .into_iter()
            .filter(|f| {
                suites.iter().any(|s| s.id == f.suite_id)
                    && opponents.iter().any(|o| {
                        f.fight.side_of(o.id).is_some() && f.fight.side_of(ai.id).is_some()
                    })
            })
            .collect();
        if versions == Versions::Strict {
            lab_ledger::check_versions(&fights)?;
        }
        let mut ids: Vec<i64> = fights.iter().map(|f| f.match_id).collect();
        ids.dedup();
        match_ids = ids;
    } else {
        let refs: Vec<String> = suites.iter().map(|s| format!("#{}", s.id)).collect();
        let data = load_data(args.run.data.as_deref(), ledger, &refs)?;
        let mut arena = arena(ledger, &data, &args.run)?;
        let a = arena.load_ai(&format!("#{}", ai.id))?;
        let mut ids = Vec::new();
        for s in &suites {
            let (suite_rec, suite) = arena.load_suite(&format!("#{}", s.id))?;
            for o in &opponents {
                let b = arena.load_ai(&format!("#{}", o.id))?;
                let options = MatchOptions {
                    test: None,
                    max_pairs: args.pairs,
                    round: round(&args.run, arena.threads()),
                    cores: Default::default(),
                    same_after: None,
                };
                let report = arena.run_match(&a, &b, &suite_rec, &suite, &options, &mut |_| {})?;
                if !json {
                    eprintln!(
                        "\r  {} vs {} on {}: {} fights, {:.0} fights/s{}",
                        report.a,
                        report.b,
                        report.suite,
                        report.fights,
                        report.fights_per_s,
                        " ".repeat(20)
                    );
                }
                ids.push(report.match_id);
            }
        }
        drop(arena);
        fights = ledger.fights(
            &FightQuery {
                match_ids: Some(ids.clone()),
                ..Default::default()
            },
            Versions::Strict,
        )?;
        match_ids = ids;
    }
    let suite_names: BTreeMap<i32, String> =
        suites.iter().map(|s| (s.id, s.name.clone())).collect();
    let labels: BTreeMap<i64, String> = opponents.iter().map(|o| (o.id, o.label())).collect();
    let card = lab_arena::scorecard(
        (ai.id, &ai.label(), &ai.hash),
        &fights,
        &suite_names,
        &labels,
    );
    let version_ids = match (&card.data_versions[..], &card.engine_versions[..]) {
        ([d], [e]) => Some(ledger.version_ids(d, e)?),
        _ => None,
    };
    let content = serde_json::to_value(&card)?;
    let id = ledger.put_scorecard(ai.id, version_ids, &match_ids, &content)?;
    if json {
        print::json(&json!({ "scorecard_id": id, "scorecard": card }));
    } else {
        print::scorecard(&card);
        println!("stored as scorecard #{id}");
    }
    Ok(())
}

fn matrix(args: MatrixArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let mut ais = Vec::new();
    for r in &args.ais {
        ais.push(ledger.ai(r)?);
    }
    let suite_rec = ledger.suite(&args.suite)?;
    let ids: Vec<(i64, String)> = ais.iter().map(|a| (a.id, a.label())).collect();
    let fights = if args.from_ledger {
        let all = ledger.fights(
            &FightQuery {
                suite_id: Some(suite_rec.id),
                ..Default::default()
            },
            Versions::AllowMixed,
        )?;
        let among: Vec<StoredFight> = lab_ledger::dedup_fights(all)
            .into_iter()
            .filter(|f| {
                ids.iter().any(|(i, _)| *i == f.fight.ai_side1)
                    && ids.iter().any(|(i, _)| *i == f.fight.ai_side2)
            })
            .collect();
        if !args.allow_mixed {
            lab_ledger::check_versions(&among)?;
        }
        among
    } else {
        let data = load_data(
            args.run.data.as_deref(),
            ledger,
            &[format!("#{}", suite_rec.id)],
        )?;
        let mut arena = arena(ledger, &data, &args.run)?;
        let (rec, suite) = arena.load_suite(&format!("#{}", suite_rec.id))?;
        let loaded = ais
            .iter()
            .map(|a| arena.load_ai(&format!("#{}", a.id)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut match_ids = Vec::new();
        for i in 0..loaded.len() {
            for j in (i + 1)..loaded.len() {
                let options = MatchOptions {
                    test: None,
                    max_pairs: args.pairs,
                    round: round(&args.run, arena.threads()),
                    cores: Default::default(),
                    same_after: None,
                };
                let r =
                    arena.run_match(&loaded[i], &loaded[j], &rec, &suite, &options, &mut |_| {})?;
                if !json {
                    eprintln!(
                        "\r  {} vs {}: score {:.3}, {} fights, {:.0} fights/s{}",
                        r.a,
                        r.b,
                        r.estimate.score,
                        r.fights,
                        r.fights_per_s,
                        " ".repeat(20)
                    );
                }
                match_ids.push(r.match_id);
            }
        }
        drop(arena);
        ledger.fights(
            &FightQuery {
                match_ids: Some(match_ids),
                ..Default::default()
            },
            Versions::Strict,
        )?
    };
    let m = lab_arena::matrix(&ids, &fights);
    if json {
        print::json(&m);
    } else {
        print::matrix(&m);
    }
    Ok(())
}

fn results(action: ResultsAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        ResultsAction::Matches { ai, limit } => {
            let ai = ai.map(|a| ledger.ai(&a)).transpose()?;
            let matches = ledger.matches(ai.map(|a| a.id), limit)?;
            if json {
                print::json(&matches);
            } else {
                print::matches(&matches);
            }
        }
        ResultsAction::Match { id, fights } => {
            let m = ledger.match_by_id(id)?;
            let rows = if fights {
                ledger.fights(
                    &FightQuery {
                        match_ids: Some(vec![id]),
                        ..Default::default()
                    },
                    Versions::Strict,
                )?
            } else {
                Vec::new()
            };
            if json {
                print::json(&json!({ "match": m, "fights": rows }));
            } else {
                print::match_record(&m);
                if fights {
                    print::fights(&rows);
                }
            }
        }
        ResultsAction::Summary {
            a,
            b,
            suite,
            allow_mixed,
        } => {
            let a = ledger.ai(&a)?;
            let b = ledger.ai(&b)?;
            let suite_id = suite.map(|s| ledger.suite(&s)).transpose()?.map(|s| s.id);
            let versions = if allow_mixed {
                Versions::AllowMixed
            } else {
                Versions::Strict
            };
            let fights = ledger.fights(
                &FightQuery {
                    ai: Some(a.id),
                    opponent: Some(b.id),
                    suite_id,
                    match_ids: None,
                },
                versions,
            )?;
            let fights = lab_ledger::dedup_fights(fights);
            let mut pairs: BTreeMap<(i64, i32), (f64, u8)> = BTreeMap::new();
            let (mut w, mut d, mut l) = (0u64, 0u64, 0u64);
            let mut royale = false;
            for f in &fights {
                let Some(side) = f.fight.side_of(a.id) else {
                    continue;
                };
                royale |= f.fight.ranks.is_some();
                let points = f.fight.side_points(side);
                match lab_arena::runner::outcome(points) {
                    std::cmp::Ordering::Greater => w += 1,
                    std::cmp::Ordering::Less => l += 1,
                    std::cmp::Ordering::Equal => d += 1,
                }
                let e = pairs.entry((f.match_id, f.fight.pair_index)).or_default();
                e.0 += points;
                e.1 += 1;
            }
            let complete = pairs.values().filter(|(_, n)| *n == 2).map(|(p, _)| *p);
            let est = if royale {
                let mut scores = lab_arena::ScoreSample::default();
                complete.for_each(|p| scores.add(p / 2.0));
                scores.estimate()
            } else {
                let mut penta = Pentanomial::default();
                complete.for_each(|p| penta.add(p));
                penta.estimate()
            };
            if json {
                print::json(&json!({
                    "a": a.label(), "b": b.label(), "fights": fights.len(),
                    "wins": w, "draws": d, "losses": l, "estimate": est,
                }));
            } else {
                println!(
                    "{} vs {}: {} fights, +{w} ={d} -{l}, score {:.3}, Elo {:+.1} [{:+.1}, {:+.1}] over {} pairs",
                    a.label(),
                    b.label(),
                    fights.len(),
                    est.score,
                    est.elo,
                    est.elo_low,
                    est.elo_high,
                    est.pairs
                );
            }
        }
        ResultsAction::Scorecards { ai } => {
            let ai = ledger.ai(&ai)?;
            let cards = ledger.scorecards(ai.id)?;
            if json {
                print::json(&cards);
            } else {
                for c in &cards {
                    println!(
                        "scorecard #{} · {} · data {} · engine {} · matches {:?}",
                        c.id,
                        c.created_at,
                        c.data_version.as_deref().unwrap_or("mixed"),
                        c.engine_version.as_deref().unwrap_or("mixed"),
                        c.match_ids
                    );
                    if let Ok(card) =
                        serde_json::from_value::<lab_arena::Scorecard>(c.content.clone())
                    {
                        print::scorecard(&card);
                    }
                }
            }
        }
        ResultsAction::Engines => {
            let current = lab_arena::engine_version();
            let all = ledger.engine_versions()?;
            if json {
                print::json(&json!({
                    "current": { "key": current.key(), "components": current.components },
                    "ledger": all.iter().map(|(k, d)| json!({"key": k, "description": d})).collect::<Vec<_>>(),
                }));
            } else {
                println!("this build: {} {}", current.key(), current.description());
                for (k, d) in all {
                    println!("  {k}  {d}");
                }
            }
        }
    }
    Ok(())
}
