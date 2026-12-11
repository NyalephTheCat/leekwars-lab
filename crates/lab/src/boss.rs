//! `lab boss`: an account's leeks against a boss's mobs (`leekwars-boss`): win rates per AI,
//! and a search of the party's items under the account's means.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use lab_ledger::Ledger;
use lab_loadout::avail::{self, LeekChange};
use lab_loadout::boss::{self as boss_eval, BossEval, BossScore, SearchParams};
use lab_loadout::eval::load_ai;
use lab_loadout::loadout::Loadout;
use lab_loadout::plan::Freedom;
use serde_json::json;

use super::RunArgs;
use super::plan::{PriceArgs, fights, print_check, read_account};

#[derive(Subcommand)]
pub enum BossAction {
    /// Win rate of each AI with the party against the boss (same seeds for every AI).
    Run(Box<RunBossArgs>),
    /// Local search of the party's items (what the account has or can get) for a boss,
    /// then the best party against the start on fresh seeds.
    Search(Box<SearchBossArgs>),
}

#[derive(Args)]
pub struct PartyArgs {
    /// The boss (`nasu_samurai`, `fennel_king`, `evil_pumpkin`, `fennel_pumpkin`, or its id).
    #[arg(long)]
    boss: String,
    /// The account file (`lab plan` format); repeat it for a party of several farmers' leeks
    /// (8 leeks at most, every leek driven by the same AI).
    #[arg(long = "account", required = true)]
    accounts: Vec<PathBuf>,
    /// The leeks of the party, in slot order (default: every leek of the accounts, in order).
    #[arg(long, value_delimiter = ',')]
    leeks: Vec<String>,
    /// Replace a leek's loadout: `name=file.toml` (repeatable).
    #[arg(long = "loadout")]
    loadouts: Vec<String>,
    /// Turn limit.
    #[arg(long, default_value_t = 64)]
    max_turns: i32,
}

#[derive(Args)]
pub struct RunBossArgs {
    /// The AIs (ledger references).
    #[arg(required = true)]
    ais: Vec<String>,
    #[command(flatten)]
    party: PartyArgs,
    /// Fights per AI.
    #[arg(long, default_value_t = 200)]
    fights: usize,
    /// Seed of the run.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Also write the first fights' scenarios here (JSON lines, first AI), for replays.
    #[arg(long)]
    dump: Option<PathBuf>,
    #[command(flatten)]
    run: RunArgs,
}

#[derive(Args)]
pub struct SearchBossArgs {
    /// The AI driving the party.
    ai: String,
    #[command(flatten)]
    party: PartyArgs,
    /// Rounds.
    #[arg(long, default_value_t = 12)]
    rounds: u32,
    /// Neighbours per round.
    #[arg(long, default_value_t = 12)]
    neighbours: usize,
    /// Seeds per screening.
    #[arg(long, default_value_t = 40)]
    seeds: usize,
    /// Seeds of each re-match.
    #[arg(long, default_value_t = 80)]
    rematch: usize,
    /// Fresh seeds of the final comparison.
    #[arg(long, default_value_t = 300)]
    confirm: usize,
    /// Allow moving capital (a restat potion).
    #[arg(long)]
    restat: bool,
    /// More chips drawn three times as often, besides the movement chips (item ids, e.g. the
    /// bulbs: `--favour 73,76,77,78,79,142,166,167,441`).
    #[arg(long, value_delimiter = ',')]
    favour: Vec<i32>,
    /// Run seed.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// Write the best loadouts here (one TOML per leek) and `result.json`.
    #[arg(long)]
    out: Option<PathBuf>,
    #[command(flatten)]
    prices: PriceArgs,
    #[command(flatten)]
    run: RunArgs,
}

/// Runs a `lab boss` command.
pub fn boss(action: BossAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        BossAction::Run(args) => run(*args, ledger, json),
        BossAction::Search(args) => search(*args, ledger, json),
    }
}

/// A party slot: (account, leek of that account).
type Slot = (usize, usize);

fn party(
    p: &PartyArgs,
    items: &lab_loadout::items::Items,
) -> Result<(String, Vec<super::plan::Account>, Vec<Slot>)> {
    let boss = leekwars_boss_name(&p.boss)?;
    let mut accs = p
        .accounts
        .iter()
        .map(|a| read_account(a, items))
        .collect::<Result<Vec<_>>>()?;
    let find = |accs: &[super::plan::Account], name: &str| -> Result<Slot> {
        accs.iter()
            .enumerate()
            .find_map(|(a, acc)| {
                acc.leeks
                    .iter()
                    .position(|l| l.name == name)
                    .map(|i| (a, i))
            })
            .with_context(|| format!("no leek `{name}` in the accounts"))
    };
    for spec in &p.loadouts {
        let (name, file) = spec
            .split_once('=')
            .with_context(|| format!("--loadout {spec}: expected name=file"))?;
        let (a, i) = find(&accs, name)?;
        accs[a].leeks[i].target = Loadout::read(std::path::Path::new(file), items)?;
    }
    let slots: Vec<Slot> = if p.leeks.is_empty() {
        accs.iter()
            .enumerate()
            .flat_map(|(a, acc)| (0..acc.leeks.len()).map(move |i| (a, i)))
            .collect()
    } else {
        p.leeks
            .iter()
            .map(|n| find(&accs, n))
            .collect::<Result<_>>()?
    };
    if slots.is_empty() || slots.len() > 8 {
        bail!("a party is 1 to 8 leeks");
    }
    Ok((boss, accs, slots))
}

/// Movement chips (teleportation, jump, grapple, boxing glove, inversion): drawn three times
/// as often by the item search (they reach the cipher's cells and the crystals' beams).
const MOVEMENT_CHIPS: [i32; 5] = [59, 144, 162, 163, 68];

fn leekwars_boss_name(text: &str) -> Result<String> {
    let names = [
        ("1", "nasu_samurai"),
        ("2", "fennel_king"),
        ("3", "evil_pumpkin"),
        ("1023", "fennel_pumpkin"),
    ];
    names
        .iter()
        .find(|(id, name)| *id == text || *name == text)
        .map(|(_, n)| (*n).to_owned())
        .with_context(|| format!("unknown boss `{text}`"))
}

fn builds(
    party: &[&Loadout],
    names: &[String],
    items: &lab_loadout::items::Items,
) -> Vec<lab_arena::suite::Build> {
    party
        .iter()
        .zip(names)
        .map(|(l, n)| {
            let mut b = l.to_build(items);
            b.name = n.clone();
            b
        })
        .collect()
}

fn line(s: &BossScore) -> String {
    let (lo, hi) = s.interval();
    format!(
        "{}/{} won = {:.1} % [{:.1}–{:.1}], {:.1} turns per win, {:.2} leeks alive per fight",
        s.wins,
        s.fights,
        100.0 * s.rate(),
        100.0 * lo,
        100.0 * hi,
        s.mean_win_turns(),
        s.survivors as f64 / s.fights.max(1) as f64
    )
}

fn run(args: RunBossArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let f = fights(&args.run)?;
    let (boss, accs, slots) = party(&args.party, &f.items)?;
    let names: Vec<String> = slots
        .iter()
        .map(|&(a, i)| accs[a].leeks[i].name.clone())
        .collect();
    let loadouts: Vec<&Loadout> = slots
        .iter()
        .map(|&(a, i)| &accs[a].leeks[i].target)
        .collect();
    let party = builds(&loadouts, &names, &f.items);
    let seeds = boss_eval::seeds(args.seed, 0, args.fights);
    let mut out = Vec::new();
    for (n, ai) in args.ais.iter().enumerate() {
        let loaded = load_ai(ledger, ai)?;
        if let (Some(path), 0) = (&args.dump, n) {
            let mut text = String::new();
            for &s in seeds.iter().take(8) {
                let sc = boss_eval::scenario(&boss, &party, &loaded.ai, s, args.party.max_turns);
                text.push_str(&serde_json::to_string(&sc)?);
                text.push('\n');
            }
            std::fs::write(path, text).with_context(|| path.display().to_string())?;
        }
        let mut eval = BossEval::new(
            &f.data.catalog,
            loaded,
            &super::mode(&args.run)?,
            args.run.threads,
            super::cancel_on_ctrl_c(),
        )?;
        eval.max_turns = args.party.max_turns;
        if let Some(p) = super::progress_printer() {
            eval.set_progress(p);
        }
        let score = eval.score(&boss, &party, &seeds)?.context("cancelled")?;
        if !json {
            println!("{boss} · {} · {ai}: {}", names.join(", "), line(&score));
        }
        out.push(json!({"ai": ai, "label": eval.ai().label(), "score": score,
            "rate": score.rate(), "interval": score.interval()}));
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"boss": boss, "leeks": names, "results": out}))?
        );
    }
    Ok(())
}

fn search(args: SearchBossArgs, ledger: &mut Ledger, json: bool) -> Result<()> {
    let f = fights(&args.run)?;
    let (boss, accs, slots) = party(&args.party, &f.items)?;
    let names: Vec<String> = slots
        .iter()
        .map(|&(a, i)| accs[a].leeks[i].name.clone())
        .collect();
    let start: Vec<Loadout> = slots
        .iter()
        .map(|&(a, i)| {
            let mut l = accs[a].leeks[i].target.clone();
            l.name = accs[a].leeks[i].name.clone();
            l
        })
        .collect();
    let prices = args.prices.prices()?;
    let loaded = load_ai(ledger, &args.ai)?;
    let mut eval = BossEval::new(
        &f.data.catalog,
        loaded,
        &super::mode(&args.run)?,
        args.run.threads,
        super::cancel_on_ctrl_c(),
    )?;
    eval.max_turns = args.party.max_turns;
    let items = &f.items;
    // Per account: its leeks outside the party (their items stay theirs).
    let others_out: Vec<Vec<Loadout>> = accs
        .iter()
        .enumerate()
        .map(|(a, acc)| {
            acc.leeks
                .iter()
                .enumerate()
                .filter(|(i, _)| !slots.contains(&(a, *i)))
                .map(|(_, l)| l.target.clone())
                .collect()
        })
        .collect();
    let restat = args.restat;
    let favoured: Vec<i32> = MOVEMENT_CHIPS.iter().chain(&args.favour).copied().collect();
    let freedom = |i: usize, party: &[Loadout]| -> Freedom {
        let (a, li) = slots[i];
        let current = &accs[a].leeks[li].current;
        // The other party leeks of the same account share its inventory.
        let others: Vec<&Loadout> = party
            .iter()
            .enumerate()
            .filter(|&(k, _)| k != i && slots[k].0 == a)
            .map(|(_, l)| l)
            .chain(others_out[a].iter())
            .collect();
        let mut fr =
            Freedom::of_account(items, &accs[a].inventory, current, &others, &prices, restat);
        fr.restat = restat;
        let moving: Vec<i32> = fr
            .chips
            .iter()
            .copied()
            .filter(|c| favoured.contains(c))
            .collect();
        for _ in 0..2 {
            fr.chips.extend(&moving);
        }
        fr
    };
    let params = SearchParams {
        rounds: args.rounds,
        neighbours: args.neighbours,
        seeds: args.seeds,
        rematch: args.rematch,
        seed: args.seed,
    };
    let (best, rounds) =
        boss_eval::search(&mut eval, items, &boss, &start, freedom, &params, |r| {
            eprintln!(
                "round {:>2}: incumbent {:.3} best {:.3} ({}){}{}",
                r.round,
                r.incumbent,
                r.best,
                r.leek.as_deref().unwrap_or("-"),
                r.rematch
                    .map(|(a, b)| format!(" · re-match {a:.3} vs {b:.3}"))
                    .unwrap_or_default(),
                if r.accepted { " → accepted" } else { "" }
            );
        })?
        .context("cancelled")?;
    // Final comparison on fresh seeds.
    let fresh = boss_eval::seeds(args.seed, 1_000_000, args.confirm);
    let start_refs: Vec<&Loadout> = start.iter().collect();
    let best_refs: Vec<&Loadout> = best.iter().collect();
    let scores = eval
        .play(
            &boss,
            &[
                builds(&start_refs, &names, items),
                builds(&best_refs, &names, items),
            ],
            &fresh,
        )?
        .context("cancelled")?;
    // The account checks of the best party, one per account.
    let checks: Vec<_> = accs
        .iter()
        .enumerate()
        .map(|(a, acc)| {
            let mut leeks: Vec<LeekChange> = acc.leeks.clone();
            for (k, &(ka, i)) in slots.iter().enumerate() {
                if ka == a {
                    leeks[i].target = best[k].clone();
                }
            }
            avail::check_account(items, &acc.inventory, &leeks, &prices)
        })
        .collect();
    if let Some(dir) = &args.out {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        for l in &best {
            std::fs::write(dir.join(format!("{}.toml", l.name)), l.to_toml())?;
        }
        std::fs::write(
            dir.join("result.json"),
            serde_json::to_string_pretty(&json!({
                "boss": boss, "ai": args.ai, "leeks": names, "rounds": rounds,
                "start": scores[0], "best": scores[1], "checks": checks, "fights": eval.fights(),
            }))?,
        )?;
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "boss": boss, "start": scores[0], "best": scores[1], "loadouts": best,
                "checks": checks, "fights": eval.fights(),
            }))?
        );
    } else {
        println!("{boss} · {}", names.join(", "));
        println!("  start: {}", line(&scores[0]));
        println!("  best:  {}", line(&scores[1]));
        for (s, b) in start.iter().zip(&best) {
            if s != b {
                println!("{}", b.to_toml());
            }
        }
        for check in &checks {
            print_check(check, items, false)?;
        }
    }
    Ok(())
}
