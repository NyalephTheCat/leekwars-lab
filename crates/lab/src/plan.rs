//! `lab plan …`: changes to an account's leeks under its means (`lab-loadout` `avail` and
//! `plan`; `docs/plan.md`): what items cost, whether an account's proposal is feasible, a
//! constrained local search per leek, and the pool test of a candidate against the worn
//! loadout (stored in the ledger as a `validate` run).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lab_arena::Suite;
use lab_arena::stats::{Sprt, TestParams};
use lab_ledger::Ledger;
use lab_loadout::avail::{self, AccountCheck, Inventory, LeekChange, Prices};
use lab_loadout::eval::{Evaluator, load_ai};
use lab_loadout::plan::{self, Freedom, ImproveParams, PoolTestParams};
use lab_loadout::search::near_level;
use lab_loadout::store::{self, NewRun, RunKind, ScoreRow};
use lab_loadout::{Items, Loadout, Policy, validate};
use serde::Deserialize;
use serde_json::{Value, json};

use super::RunArgs;

#[derive(Subcommand)]
pub enum PlanAction {
    /// What one copy of each item costs an account (owned, crafted or bought).
    Acquire {
        /// The account's inventory JSON (`{"habs", "crystals", "items": {"<id>": n}}`).
        #[arg(long)]
        inventory: PathBuf,
        /// Item ids or names.
        items: Vec<String>,
        #[command(flatten)]
        prices: PriceArgs,
        #[command(flatten)]
        data: DataArg,
    },
    /// Whether an account's proposal (every leek's loadout now and proposed) is allowed and
    /// affordable: rules per leek, copies across leeks, singletons, crafts, purchases and
    /// restat potions from one budget.
    Check {
        /// The account file (TOML: `inventory`, `[[leeks]]` with `name`, `current`,
        /// `target`).
        account: PathBuf,
        #[command(flatten)]
        prices: PriceArgs,
        #[command(flatten)]
        data: DataArg,
    },
    /// A damage-profile build for one leek of an account (strength, magic, science, hybrid):
    /// damage capital to the profile, damage weapons and chips re-picked among what the
    /// account has or can get; prints it and the account's cost.
    Profile {
        /// The account file.
        account: PathBuf,
        /// The leek (its `name` in the account file).
        #[arg(long)]
        leek: String,
        /// strength, magic, science or hybrid.
        #[arg(long)]
        profile: String,
        /// Move the damage capital (a restat); otherwise only the unspent capital.
        #[arg(long)]
        restat: bool,
        /// Keep the items.
        #[arg(long)]
        keep_items: bool,
        /// Spend the unspent capital on this characteristic first (`tp`, `mp`, `life`…).
        #[arg(long)]
        unspent_to: Option<String>,
        /// Write the build here (TOML).
        #[arg(long)]
        out: Option<PathBuf>,
        #[command(flatten)]
        prices: PriceArgs,
        #[command(flatten)]
        data: DataArg,
    },
    /// Alterations for every leek of an account: the account's alteration items spent on the
    /// components of each leek's target (in file order, one shared stock), every attempt
    /// assumed to succeed; writes each altered loadout and prints what goes where.
    Alter {
        /// The account file.
        account: PathBuf,
        /// Only these leeks (default: all).
        #[arg(long)]
        leek: Vec<String>,
        /// Write `<leek>.toml` files here.
        #[arg(long)]
        out_dir: PathBuf,
        #[command(flatten)]
        data: DataArg,
    },
    /// Forge plan for an account: alteration attempts on the worn components of its leeks,
    /// valued by expected pool Elo with the server's preview odds (`component/alteration-preview`
    /// responses read from `--previews`), sequenced under one stock of alteration items.
    /// `--candidates-out` writes the first attempts worth previewing.
    Forge(Box<ForgeArgs>),
    /// Constrained local search for one leek of an account: unspent capital, items the
    /// account has or can get, and capital moves with `--restat`.
    Improve(Box<ImproveArgs>),
    /// Sequential pool test of a candidate loadout against the worn one (stored as a
    /// `validate` run).
    Test(Box<TestArgs>),
}

#[derive(Args, Clone)]
pub struct DataArg {
    /// Game data: a snapshot directory, a directory of snapshots or a get-all JSON file
    /// (default: $LEEKWARS_DATA, else $LEEKWARS_PRIVATE/data/game).
    #[arg(long, env = "LEEKWARS_DATA")]
    data: Option<PathBuf>,
}

#[derive(Args, Clone)]
pub struct PriceArgs {
    /// Habs one crystal is worth when choosing how to pay.
    #[arg(long, default_value_t = 50_000)]
    habs_per_crystal: u64,
    /// Never craft.
    #[arg(long)]
    no_craft: bool,
    /// Never buy.
    #[arg(long)]
    no_buy: bool,
    /// The market's listing (a `market/get-item-templates` response); default: the game
    /// data's `market` and `buyable` flags.
    #[arg(long)]
    market: Option<PathBuf>,
}

impl PriceArgs {
    pub(crate) fn prices(&self) -> Result<Prices> {
        Ok(Prices {
            habs_per_crystal: self.habs_per_crystal,
            craft: !self.no_craft,
            buy: !self.no_buy,
            listing: match &self.market {
                Some(p) => Some(Prices::read_listing(p)?),
                None => None,
            },
        })
    }
}

#[derive(Args)]
pub struct ImproveArgs {
    /// The account file.
    account: PathBuf,
    /// The leek to improve (its `name` in the account file).
    #[arg(long)]
    leek: String,
    /// The AI driving both sides.
    #[arg(long)]
    ai: String,
    /// The opponent pool (a suite).
    #[arg(long)]
    pool: String,
    /// The AI driving the opponents (default: `--ai`).
    #[arg(long)]
    opponent_ai: Option<String>,
    /// Opponents within this many levels.
    #[arg(long, default_value_t = 10)]
    level_gap: i32,
    /// Allow moving capital (a restat potion).
    #[arg(long)]
    restat: bool,
    /// Keep the items (capital only).
    #[arg(long)]
    no_items: bool,
    /// Rounds.
    #[arg(long, default_value_t = 12)]
    rounds: u32,
    /// Neighbours per round.
    #[arg(long, default_value_t = 10)]
    neighbours: usize,
    /// Opponents per round.
    #[arg(long, default_value_t = 12)]
    opponents: usize,
    /// Seeds per opponent per round.
    #[arg(long, default_value_t = 1)]
    seeds: usize,
    /// Stop after this many fights (0: no limit).
    #[arg(long, default_value_t = 0)]
    budget: u64,
    /// Run seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the best loadout here (TOML).
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    prices: PriceArgs,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Args)]
pub struct TestArgs {
    /// The AI driving both sides.
    #[arg(long)]
    ai: String,
    /// The opponent pool (a suite).
    #[arg(long)]
    pool: String,
    /// The loadout worn now.
    #[arg(long)]
    base: PathBuf,
    /// The candidate.
    #[arg(long)]
    candidate: PathBuf,
    /// The AI driving the opponents (default: `--ai`).
    #[arg(long)]
    opponent_ai: Option<String>,
    /// Opponents within this many levels.
    #[arg(long, default_value_t = 10)]
    level_gap: i32,
    /// Pool Elo gain under H0.
    #[arg(long, default_value_t = 0.0, allow_hyphen_values = true)]
    elo0: f64,
    /// Pool Elo gain under H1.
    #[arg(long, default_value_t = 20.0, allow_hyphen_values = true)]
    elo1: f64,
    /// Type I error.
    #[arg(long, default_value_t = 0.05)]
    alpha: f64,
    /// Type II error.
    #[arg(long, default_value_t = 0.05)]
    beta: f64,
    /// Only test whether the candidate is better.
    #[arg(long)]
    one_sided: bool,
    /// At most this many observations (two per drawn opponent).
    #[arg(long, default_value_t = 2000)]
    max_pairs: u32,
    /// Seed of the draws.
    #[arg(long, default_value_t = 11)]
    seed: u64,
    /// A label stored with the run.
    #[arg(long, default_value = "")]
    label: String,
    /// Fight type: solo, farmer or team (default: the pool suite's).
    #[arg(long)]
    fight_type: Option<String>,
    /// Farmer and team fights: another leek of our side (a loadout file), in side order.
    #[arg(long)]
    ally: Vec<PathBuf>,
    /// Farmer and team fights: other leeks of our side given by their final
    /// characteristics (a TOML or JSON file of suite `[[builds]]`), after the `--ally` ones.
    #[arg(long)]
    ally_builds: Option<PathBuf>,
    /// Position of the tested leek in our side (0: first).
    #[arg(long, default_value_t = 0)]
    slot: usize,
    /// Farmer and team fights without real compositions in the pool: synthetic sides drawn.
    #[arg(long, default_value_t = 200)]
    synthetic_sides: usize,
    #[command(flatten)]
    run: RunArgs,
}

/// A file of suite builds (`[[builds]]`).
#[derive(Deserialize)]
struct BuildsFile {
    builds: Vec<lab_arena::suite::Build>,
}

fn read_builds(path: &Path) -> Result<Vec<lab_arena::suite::Build>> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    let f: BuildsFile = if text.trim_start().starts_with('{') {
        serde_json::from_str(&text)?
    } else {
        toml::from_str(&text)?
    };
    Ok(f.builds)
}

#[derive(Args)]
pub struct ForgeArgs {
    /// The account file.
    account: PathBuf,
    /// Only these leeks (default: all).
    #[arg(long)]
    leek: Vec<String>,
    /// Preview responses (JSON lines: `leek`, `slot`, `recipe`, `delta`, `response`).
    #[arg(long)]
    previews: Option<PathBuf>,
    /// Write the first attempts worth previewing here (JSON lines).
    #[arg(long)]
    candidates_out: Option<PathBuf>,
    /// Write the plan here (JSON).
    #[arg(long)]
    out: Option<PathBuf>,
    /// Pool Elo per point by leek and stat (`{"<leek>": {"strength": 0.2, …}}`); default:
    /// the damage-profile heuristic times `--elo-per-unit`.
    #[arg(long)]
    values: Option<PathBuf>,
    /// Pool Elo of one heuristic unit (one point of the damage stat).
    #[arg(long, default_value_t = 1.0)]
    elo_per_unit: f64,
    /// Highest break probability of a proposed try.
    #[arg(long, default_value_t = 0.02)]
    max_break: f64,
    /// Tries budgeted per attempt.
    #[arg(long, default_value_t = 3)]
    max_tries: u32,
    /// Attempts in a row on one component.
    #[arg(long, default_value_t = 2)]
    chain: u32,
    /// Habs worth one pool Elo.
    #[arg(long, default_value_t = 100_000.0)]
    habs_per_elo: f64,
    /// Pool Elo one alteration item is worth.
    #[arg(long, default_value_t = 0.0)]
    item_elo: f64,
    /// Charge a break removes, as a multiple of the attempt's power.
    #[arg(long, default_value_t = 1.0)]
    break_charge: f64,
    /// Odds model (JSON; default: the fitted one).
    #[arg(long)]
    model: Option<PathBuf>,
    #[command(flatten)]
    data: DataArg,
}

/// An account file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountFile {
    inventory: PathBuf,
    #[serde(default)]
    leeks: Vec<LeekEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LeekEntry {
    name: String,
    current: PathBuf,
    #[serde(default)]
    target: Option<PathBuf>,
}

pub(crate) struct Account {
    pub(crate) inventory: Inventory,
    pub(crate) leeks: Vec<LeekChange>,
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

pub(crate) fn read_account(path: &Path, items: &Items) -> Result<Account> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    let file: AccountFile = toml::from_str(&text).with_context(|| path.display().to_string())?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let at = |p: &Path| {
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            dir.join(p)
        }
    };
    let inventory = Inventory::read(&at(&file.inventory))?;
    let mut leeks = Vec::new();
    for e in &file.leeks {
        let current = Loadout::read(&at(&e.current), items)?;
        // Without a proposal the leek keeps its loadout, less the components past its slots
        // (they give nothing; unequipping them frees their copies).
        let target = match &e.target {
            Some(t) => Loadout::read(&at(t), items)?,
            None => current.without_dead_components(items),
        };
        leeks.push(LeekChange {
            name: e.name.clone(),
            current,
            target,
        });
    }
    Ok(Account { inventory, leeks })
}

/// Runs a `lab plan` command; connects to the ledger only for fights.
pub fn plan(action: PlanAction, db: Option<&str>, json: bool) -> Result<()> {
    match action {
        PlanAction::Acquire {
            inventory,
            items: wanted,
            prices,
            data,
        } => {
            let items = Items::load(&data_path(data.data.as_deref())?)?;
            let inv = Inventory::read(&inventory)?;
            let prices = prices.prices()?;
            let mut out = Vec::new();
            for w in &wanted {
                let id = match w.parse::<i32>() {
                    Ok(id) => id,
                    Err(_) => items
                        .data()
                        .items
                        .iter()
                        .find(|i| i.name == *w || i.name.ends_with(&format!("_{w}")))
                        .map(|i| i32::from(i.id.raw()))
                        .with_context(|| format!("no item named `{w}`"))?,
                };
                let mut b = avail::Budget::new(&inv);
                let r = b.acquire(&items, id, &prices);
                out.push(json!({
                    "item": id,
                    "result": r.as_ref().map(|s| json!(s)).unwrap_or_else(|e| json!({"error": e})),
                    "habs": b.habs_spent(&inv),
                    "crystals": b.crystals_spent(&inv),
                    "steps": avail::summarise(&b.steps),
                }));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for o in &out {
                    println!(
                        "{}: {} · {} habs, {} crystals",
                        o["item"], o["result"], o["habs"], o["crystals"]
                    );
                    for s in o["steps"].as_array().into_iter().flatten() {
                        println!("    {s}");
                    }
                }
            }
            Ok(())
        }
        PlanAction::Check {
            account,
            prices,
            data,
        } => {
            let items = Items::load(&data_path(data.data.as_deref())?)?;
            let acc = read_account(&account, &items)?;
            let check = avail::check_account(&items, &acc.inventory, &acc.leeks, &prices.prices()?);
            print_check(&check, &items, json)
        }
        PlanAction::Profile {
            account,
            leek,
            profile,
            restat,
            keep_items,
            unspent_to,
            out,
            prices,
            data,
        } => {
            let unspent_to = match unspent_to {
                Some(n) => Some(
                    leekwars_data::Stat::ALL
                        .into_iter()
                        .find(|s| s.api_name() == n)
                        .with_context(|| format!("unknown characteristic `{n}`"))?,
                ),
                None => None,
            };
            let items = Items::load(&data_path(data.data.as_deref())?)?;
            let acc = read_account(&account, &items)?;
            let prices = prices.prices()?;
            let me = acc
                .leeks
                .iter()
                .position(|l| l.name == leek)
                .with_context(|| format!("no leek `{leek}` in the account file"))?;
            let current = acc.leeks[me].current.clone();
            let others: Vec<&Loadout> = acc
                .leeks
                .iter()
                .enumerate()
                .filter(|&(i, _)| i != me)
                .map(|(_, l)| &l.target)
                .collect();
            let freedom =
                Freedom::of_account(&items, &acc.inventory, &current, &others, &prices, restat);
            let profile: plan::Profile = profile.parse().map_err(anyhow::Error::msg)?;
            let mut build = plan::profile_build(
                &current,
                &items,
                &freedom,
                profile,
                plan::ProfileOptions {
                    restat,
                    items: !keep_items,
                    unspent_to,
                },
            );
            build.name = format!("{leek}-{profile:?}").to_lowercase();
            let mut leeks = acc.leeks.clone();
            leeks[me].target = build.clone();
            let check = avail::check_account(&items, &acc.inventory, &leeks, &prices);
            if let Some(out) = &out {
                std::fs::write(out, build.to_toml()).with_context(|| out.display().to_string())?;
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({"build": build, "check": check}))?
                );
            } else {
                println!("{}", build.to_toml());
                print_check(&check, &items, false)?;
            }
            Ok(())
        }
        PlanAction::Alter {
            account,
            leek,
            out_dir,
            data,
        } => {
            let items = Items::load(&data_path(data.data.as_deref())?)?;
            let acc = read_account(&account, &items)?;
            let rules = lab_loadout::alter::Rules::of(&items).context("no alteration rules")?;
            std::fs::create_dir_all(&out_dir)?;
            let mut out = Vec::new();
            let chosen: Vec<&LeekChange> = acc
                .leeks
                .iter()
                .filter(|l| leek.is_empty() || leek.contains(&l.name))
                .collect();
            // Each leek gets an even share of every alteration item (the first ones the
            // remainder): one stock, never spent twice.
            let n = u32::try_from(chosen.len().max(1)).unwrap_or(1);
            for (i, l) in chosen.iter().enumerate() {
                let i = u32::try_from(i).unwrap_or(0);
                let mut owned: std::collections::BTreeMap<i32, u32> = acc
                    .inventory
                    .items
                    .iter()
                    .map(|(&k, &q)| (k, q / n + u32::from(i < q % n)))
                    .collect();
                let profile = plan::Profile::of(&l.target, &items);
                let value = |s: leekwars_data::Stat| alteration_value(s, profile);
                let p = lab_loadout::alter::plan_alterations(
                    &l.target, &items, &rules, &mut owned, value,
                );
                let mut lo = p.loadout.clone();
                lo.name = format!("{}-altered", l.name);
                std::fs::write(out_dir.join(format!("{}.toml", l.name)), lo.to_toml())?;
                out.push(
                    json!({"leek": l.name, "profile": profile, "applications": p.applications,
                    "attempts": p.attempts, "habs": p.habs}),
                );
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
            Ok(())
        }
        PlanAction::Forge(args) => forge(*args),
        PlanAction::Improve(args) => improve(*args, &mut super::connect(db)?, json),
        PlanAction::Test(args) => test(*args, &mut super::connect(db)?, json),
    }
}

pub(crate) fn print_check(check: &AccountCheck, items: &Items, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(check)?);
        return Ok(());
    }
    println!(
        "{} · {} habs, {} crystals · restats: {}",
        if check.feasible {
            "feasible"
        } else {
            "NOT feasible"
        },
        check.habs,
        check.crystals,
        if check.restats.is_empty() {
            "none".into()
        } else {
            check.restats.join(", ")
        }
    );
    for p in &check.problems {
        println!("  problem: {p}");
    }
    for (id, n) in &check.shortfall {
        println!(
            "  missing {n} × {}",
            items.name(avail::kind_of(items, *id), *id)
        );
    }
    for s in avail::summarise(&check.steps) {
        println!("  {}", serde_json::to_string(&s)?);
    }
    Ok(())
}

pub(crate) struct Fights {
    pub(crate) data: lab_arena::GameData,
    pub(crate) items: Items,
}

pub(crate) fn fights(run: &RunArgs) -> Result<Fights> {
    if run.distributed {
        bail!("plan commands do not run distributed; drop --distributed");
    }
    let path = data_path(run.data.as_deref())?;
    Ok(Fights {
        data: lab_arena::GameData::load(&path)?,
        items: Items::load(&path)?,
    })
}

fn pool(ledger: &mut Ledger, reference: &str, f: &Fights) -> Result<(i32, Suite)> {
    let record = ledger.suite(reference)?;
    let suite = Suite::from_json(&record.content)?;
    if let Some(required) = &suite.data
        && *required != f.data.version.master_version
    {
        bail!("suite `{}` needs game data {required}", suite.name);
    }
    Ok((record.id, suite))
}

fn evaluator<'a>(
    f: &'a Fights,
    ledger: &mut Ledger,
    ai: &str,
    opponent: Option<&str>,
    suite: &Suite,
    run: &RunArgs,
) -> Result<Evaluator<'a>> {
    let ai = load_ai(ledger, ai)?;
    let opponent = match opponent {
        Some(o) => Some(load_ai(ledger, o)?),
        None => None,
    };
    let mut eval = Evaluator::with_opponent(
        &f.data.catalog,
        ai,
        opponent,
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

fn improve(args: ImproveArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let f = fights(&args.run)?;
    let acc = read_account(&args.account, &f.items)?;
    let me = acc
        .leeks
        .iter()
        .position(|l| l.name == args.leek)
        .with_context(|| format!("no leek `{}` in the account file", args.leek))?;
    let current = acc.leeks[me].current.clone();
    let others: Vec<&Loadout> = acc
        .leeks
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != me)
        .map(|(_, l)| &l.target)
        .collect();
    let prices = args.prices.prices()?;
    let mut freedom = Freedom::of_account(
        &f.items,
        &acc.inventory,
        &current,
        &others,
        &prices,
        args.restat,
    );
    freedom.items = !args.no_items;
    let (_, suite) = pool(ledger, &args.pool, &f)?;
    let opponents = near_level(&suite.builds, current.level, args.level_gap);
    eprintln!(
        "{}: level {}, {} opponents; {} weapons, {} chips, {} components available{}",
        args.leek,
        current.level,
        opponents.len(),
        freedom.weapons.len(),
        freedom.chips.len(),
        freedom.components.len(),
        if args.restat { "; restat allowed" } else { "" }
    );
    let mut eval = evaluator(
        &f,
        ledger,
        &args.ai,
        args.opponent_ai.as_deref(),
        &suite,
        &args.run,
    )?;
    let params = ImproveParams {
        rounds: args.rounds,
        neighbours: args.neighbours,
        opponents: args.opponents,
        seeds: args.seeds,
        budget: args.budget,
        seed: args.seed,
    };
    let result = plan::improve(
        &mut eval,
        &f.items,
        &current,
        &opponents,
        &freedom,
        &params,
        |r, _| {
            eprintln!(
                "\rround {:>2}: incumbent {:.3} best {:.3}{}{}",
                r.round,
                r.incumbent,
                r.best,
                r.rematch
                    .map(|(a, b)| format!(" · re-match {a:.3} vs {b:.3}"))
                    .unwrap_or_default(),
                if r.accepted { " → accepted" } else { "" }
            );
        },
    )?
    .context("cancelled")?;
    let mut best = result.best.clone();
    best.name = format!("{}-plan", args.leek);
    let mut leeks = acc.leeks.clone();
    leeks[me].target = best.clone();
    let check = avail::check_account(&f.items, &acc.inventory, &leeks, &prices);
    if let Some(out) = &args.out {
        std::fs::write(out, best.to_toml()).with_context(|| out.display().to_string())?;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "best": best, "rounds": result.rounds, "fights": result.fights, "check": check,
            }))?
        );
    } else {
        println!("{} fights; best:\n{}", result.fights, best.to_toml());
        print_check(&check, &f.items, false)?;
    }
    Ok(())
}

fn test(args: TestArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    use lab_arena::suite::FightKind;
    let f = fights(&args.run)?;
    // Components past the slots give nothing: the fights are the same without them.
    let base = Loadout::read(&args.base, &f.items)?.without_dead_components(&f.items);
    let cand = Loadout::read(&args.candidate, &f.items)?.without_dead_components(&f.items);
    for (name, l) in [("base", &base), ("candidate", &cand)] {
        let v = validate(l, &f.items, &Policy::default());
        if !v.is_valid() {
            let errors: Vec<String> = v.errors().map(ToString::to_string).collect();
            bail!("{name} loadout invalid: {}", errors.join("; "));
        }
    }
    if base.level != cand.level {
        bail!("base and candidate levels differ");
    }
    let (suite_id, suite) = pool(ledger, &args.pool, &f)?;
    let kind = match args.fight_type.as_deref() {
        None => suite.fight_type,
        Some("solo") => FightKind::Solo,
        Some("farmer") => FightKind::Farmer,
        Some("team") => FightKind::Team,
        Some(other) => bail!("--fight-type {other}: solo, farmer or team"),
    };
    if kind == FightKind::BattleRoyale {
        bail!(
            "suite `{}` holds battle royales: plans test two-sided fights (--fight-type solo, farmer or team)",
            suite.name
        );
    }
    let mut allies: Vec<lab_arena::suite::Build> = Vec::new();
    let mut ally_levels: Vec<u16> = Vec::new();
    for p in &args.ally {
        let l = Loadout::read(p, &f.items)?.without_dead_components(&f.items);
        ally_levels.push(l.level);
        allies.push(l.to_build(&f.items));
    }
    if let Some(p) = &args.ally_builds {
        for b in read_builds(p)? {
            ally_levels.push(u16::try_from(b.level.clamp(1, 301)).unwrap_or(1));
            allies.push(b);
        }
    }
    if kind == FightKind::Solo && !allies.is_empty() {
        bail!("solo fights have no allies");
    }
    if args.slot > allies.len() {
        bail!(
            "--slot {} but our side has {} other leeks",
            args.slot,
            allies.len()
        );
    }
    let side = |b: lab_arena::suite::Build| {
        let mut v = allies.clone();
        v.insert(args.slot, b);
        v
    };
    let cand_side = side(cand.to_build(&f.items));
    let base_side = side(base.to_build(&f.items));
    let mut levels = ally_levels.clone();
    levels.insert(args.slot, base.level);
    let opponents: Vec<Vec<lab_arena::suite::Build>> = if kind == FightKind::Solo {
        near_level(&suite.builds, base.level, args.level_gap)
            .into_iter()
            .map(|b| vec![b])
            .collect()
    } else {
        plan::opponent_sides(
            &suite,
            &levels,
            args.level_gap,
            args.synthetic_sides,
            args.seed,
        )
    };
    let mut eval = evaluator(
        &f,
        ledger,
        &args.ai,
        args.opponent_ai.as_deref(),
        &suite,
        &args.run,
    )?;
    let params = PoolTestParams {
        test: TestParams {
            sprt: Sprt {
                elo0: args.elo0,
                elo1: args.elo1,
                alpha: args.alpha,
                beta: args.beta,
            },
            two_sided: !args.one_sided,
            mirror: None,
        },
        max_pairs: args.max_pairs,
        round: 4 * eval.threads().max(4) as u32,
        seed: args.seed,
    };
    let data_id = ledger.data_version_id(&f.data.version)?;
    let engine_id = ledger.engine_version_id(&lab_arena::engine_version())?;
    let run_id = store::create_run(
        ledger,
        &NewRun {
            kind: RunKind::Validate,
            ai_id: eval.ai().record.id,
            suite_id,
            level: base.level,
            data_version_id: data_id,
            engine_version_id: engine_id,
            params: json!({
                "label": args.label, "base": base, "candidate": cand,
                "opponent_ai": args.opponent_ai, "fight_type": kind.name(),
                "allies": allies, "slot": args.slot,
                "compositions": !suite.compositions.is_empty() && kind != FightKind::Solo,
                "level_gap": args.level_gap, "opponents": opponents.len(), "test": params,
            }),
        },
    )?;
    let started = std::time::Instant::now();
    let Some(r) = plan::side_test(&mut eval, kind, &cand_side, &base_side, &opponents, &params)?
    else {
        store::finish_run(ledger, run_id, "cancelled", &Value::Null)?;
        bail!("cancelled");
    };
    let summary = json!({
        "verdict": r.verdict, "gain": r.gain, "difference": r.difference,
        "candidate": r.candidate, "base": r.base, "fights": eval.fights(),
        "fight_type": kind.name(), "opponents": opponents.len(),
        "seconds": started.elapsed().as_secs_f64(),
    });
    store::save_generation(
        ledger,
        run_id,
        &json!({}),
        &[],
        &[
            ScoreRow {
                generation: -1,
                loadout: cand.clone(),
                opponent: None,
                score: r.candidate,
            },
            ScoreRow {
                generation: -1,
                loadout: base.clone(),
                opponent: None,
                score: r.base,
            },
        ],
    )?;
    store::finish_run(ledger, run_id, "done", &summary)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"run": run_id, "summary": summary}))?
        );
    } else {
        eprintln!();
        println!(
            "validate run #{run_id} · {} · {} · {} observations · pool Elo gain {:+.1} \
             [{:+.1}, {:+.1}] · candidate {:.3} vs base {:.3} against the pool · {} fights",
            kind.name(),
            r.verdict
                .map(|v| v.describe("candidate", "base"))
                .unwrap_or_else(|| "undecided".into()),
            r.gain.pairs,
            r.gain.elo,
            r.gain.elo_low,
            r.gain.elo_high,
            r.candidate.fitness(),
            r.base.fitness(),
            eval.fights()
        );
    }
    Ok(())
}

/// One preview line of `lab plan forge --previews`.
#[derive(Deserialize)]
struct PreviewLine {
    leek: String,
    slot: usize,
    #[serde(default)]
    delta: std::collections::BTreeMap<leekwars_data::Stat, i32>,
    recipe: lab_loadout::forge::Recipe,
    response: Value,
}

fn forge(args: ForgeArgs) -> Result<()> {
    /// Candidates with a score, best first once sorted.
    type Ranked = Vec<(f64, lab_loadout::forge::Attempt)>;
    use lab_loadout::forge::{self, ForgeLeek, ForgeParams, ForgeSetup, OddsModel, Preview};
    use leekwars_data::Stat;
    use std::collections::BTreeMap;
    let items = Items::load(&data_path(args.data.data.as_deref())?)?;
    let acc = read_account(&args.account, &items)?;
    let rules = lab_loadout::alter::Rules::of(&items).context("no alteration rules")?;
    let model: OddsModel = match &args.model {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(p)?)?,
        None => OddsModel::default(),
    };
    let chosen: Vec<&LeekChange> = acc
        .leeks
        .iter()
        .filter(|l| args.leek.is_empty() || args.leek.contains(&l.name))
        .collect();
    let custom: BTreeMap<String, BTreeMap<Stat, f64>> = match &args.values {
        Some(p) => serde_json::from_str(&std::fs::read_to_string(p)?)?,
        None => BTreeMap::new(),
    };
    let values: Vec<Box<dyn Fn(Stat) -> f64>> = chosen
        .iter()
        .map(|l| -> Box<dyn Fn(Stat) -> f64> {
            match custom.get(&l.name) {
                Some(m) => {
                    let m = m.clone();
                    Box::new(move |s| m.get(&s).copied().unwrap_or(0.0))
                }
                None => {
                    let profile = plan::Profile::of(&l.target, &items);
                    let k = args.elo_per_unit;
                    Box::new(move |s| k * alteration_value(s, profile))
                }
            }
        })
        .collect();
    let leeks: Vec<ForgeLeek<'_>> = chosen
        .iter()
        .zip(&values)
        .map(|(l, v)| ForgeLeek {
            name: l.name.clone(),
            loadout: &l.target,
            per_point: v.as_ref(),
        })
        .collect();
    // Previews, keyed by (leek, slot, recipe); only those made on the slot's current delta.
    let mut previews: BTreeMap<(String, usize, lab_loadout::forge::Recipe), Preview> =
        BTreeMap::new();
    let mut stale = 0;
    if let Some(p) = &args.previews {
        for line in std::fs::read_to_string(p)?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let e: PreviewLine = serde_json::from_str(line).context("preview line")?;
            let Some(l) = leeks.iter().find(|l| l.name == e.leek) else {
                continue;
            };
            let Some(slot) = l.loadout.components.get(e.slot) else {
                continue;
            };
            if slot.delta != e.delta {
                stale += 1;
                continue;
            }
            if let Ok(pv) = serde_json::from_value::<Preview>(e.response) {
                previews.insert((e.leek, e.slot, e.recipe), pv);
            }
        }
    }
    let lookup = |leek: &str, slot: usize, a: &forge::Attempt| {
        previews
            .get(&(leek.to_string(), slot, a.recipe.clone()))
            .filter(|p| p.disagreement(a).is_none())
            .map(Preview::odds)
    };
    let owned: BTreeMap<i32, u32> = acc
        .inventory
        .items
        .iter()
        .filter(|(id, _)| {
            items
                .data()
                .alterations
                .iter()
                .any(|a| i32::from(a.item.raw()) == **id)
        })
        .map(|(&k, &v)| (k, v))
        .collect();
    let item_elo = args.item_elo;
    let item_cost = move |_: i32| item_elo;
    let setup = ForgeSetup {
        items: &items,
        rules: &rules,
        model: &model,
        habs_per_elo: args.habs_per_elo,
        item_elo: &item_cost,
        break_charge: args.break_charge,
        params: ForgeParams {
            max_break: args.max_break,
            max_tries: args.max_tries,
            chain: args.chain,
            ..ForgeParams::default()
        },
    };
    if let Some(path) = &args.candidates_out {
        // First attempts worth previewing: per slot and stat, the 3 best by model expected
        // Elo per try among those the model prices (break under the cap, positive), and the 3
        // largest gains beyond the model (several stats are never proposed; indivisible stats
        // and charges beyond 25 % need the instance's metabolism).
        let mut out = String::new();
        for l in &leeks {
            let active = l.loadout.active_components(&items);
            for (si, slot) in l.loadout.components.iter().enumerate() {
                if !active[si] {
                    continue;
                }
                let blocked = forge::blocked_stats(&items, &l.loadout.components, si);
                let mut stats: BTreeMap<Stat, i32> =
                    items.component_stats(slot.item).iter().copied().collect();
                for (s, p) in &slot.delta {
                    *stats.entry(*s).or_insert(0) += p;
                }
                let v = forge::Valuation {
                    per_point: l.per_point,
                    habs_per_elo: args.habs_per_elo,
                    item_elo: &item_cost,
                    break_charge: args.break_charge,
                };
                let mut by_stat: BTreeMap<Stat, (Ranked, Ranked)> = BTreeMap::new();
                for a in forge::candidates(&items, &rules, slot.item, &slot.delta, &owned, &blocked)
                {
                    let Some((&stat, _)) = a.gains.iter().next() else {
                        continue;
                    };
                    let e = by_stat.entry(stat).or_default();
                    match model.predict(&a) {
                        Some(o) => {
                            let tv = forge::try_value(&a, &o, &stats, &rules, &v);
                            if o.breakage <= args.max_break && tv.expected > 0.0 {
                                e.0.push((tv.expected, a));
                            }
                        }
                        None => {
                            let gain: f64 = a
                                .gains
                                .iter()
                                .map(|(s, &p)| f64::from(p) * (l.per_point)(*s))
                                .sum();
                            if gain > 0.0 {
                                e.1.push((gain, a));
                            }
                        }
                    }
                }
                for (_, (mut known, mut beyond)) in by_stat {
                    known.sort_by(|x, y| y.0.total_cmp(&x.0));
                    beyond.sort_by(|x, y| y.0.total_cmp(&x.0));
                    for (_, a) in known.into_iter().take(3).chain(beyond.into_iter().take(3)) {
                        if previews.contains_key(&(l.name.clone(), si, a.recipe.clone())) {
                            continue;
                        }
                        out.push_str(&serde_json::to_string(&json!({
                            "leek": l.name, "slot": si, "component": slot.item,
                            "component_name": items.component(slot.item).map(|c| c.name.clone()),
                            "delta": slot.delta, "recipe": a.recipe, "gains": a.gains,
                            "ratio_after": a.ratio_after(), "model": model.predict(&a),
                        }))?);
                        out.push('\n');
                    }
                }
            }
        }
        std::fs::write(path, out)?;
    }
    let p = forge::plan_forge(&setup, &leeks, &owned, &lookup);
    let report = json!({
        "plan": p, "previews": previews.len(), "stale_previews": stale,
        "params": setup.params, "habs_per_elo": args.habs_per_elo,
        "break_charge": args.break_charge, "item_elo": args.item_elo,
    });
    if let Some(out) = &args.out {
        std::fs::write(out, serde_json::to_string_pretty(&report)?)?;
    }
    for a in &p.attempts {
        println!(
            "{:>3}. {} slot {} {} step {}: {:?} → {:?}  success {:.1} % break {:.2} % ({:?})  \
             {} tries, E[Elo] {:+.2}{}",
            a.order,
            a.leek,
            a.slot,
            a.component_name,
            a.step,
            a.attempt.recipe,
            a.attempt.gains,
            a.odds.success * 100.0,
            a.odds.breakage * 100.0,
            a.odds.source,
            a.tries,
            a.reach * a.repeated.expected,
            if a.preview_first {
                "  (preview first)"
            } else {
                ""
            }
        );
    }
    for (l, e) in &p.expected_elo {
        println!("{l}: expected {e:+.2} pool Elo");
    }
    println!(
        "{} attempts, {:.0} habs expected, {} previews used ({} stale), {} slots left alone",
        p.attempts.len(),
        p.expected_habs,
        previews.len(),
        stale,
        p.rejected.len()
    );
    Ok(())
}

/// What a point of a stat is worth to a leek of `profile` when choosing alterations.
fn alteration_value(s: leekwars_data::Stat, profile: plan::Profile) -> f64 {
    lab_loadout::alter::stat_value(s, profile)
}
