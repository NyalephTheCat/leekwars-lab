//! `lab worker` and `lab jobs …`: distributed execution (`lab-jobs`, `docs/jobs.md`), and the
//! coordinator side of `--distributed`.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use lab_jobs::{Distributed, DistributedOptions, WaitStatus, WorkerEvent, WorkerOptions};
use lab_ledger::{JobFilter, JobState, Ledger};
use leekwars_batch::Cancel;
use serde_json::json;

use crate::print;

#[derive(Args)]
pub(crate) struct WorkerArgs {
    /// Fight threads (default: all CPUs).
    #[arg(long, default_value_t = 0)]
    threads: usize,
    /// Exit when no job is claimable instead of waiting for more.
    #[arg(long)]
    once: bool,
    /// Exit after this many jobs.
    #[arg(long)]
    max_jobs: Option<u64>,
    /// Name shown in `lab jobs status` (default: the machine's name).
    #[arg(long)]
    name: Option<String>,
    /// Lease of a claimed job in seconds (heartbeats extend it every sixth of it).
    #[arg(long, default_value_t = 60.0)]
    lease: f64,
    /// Pairs claimed per thread at once.
    #[arg(long, default_value_t = 2)]
    pairs_per_thread: u32,
}

#[derive(Subcommand)]
pub(crate) enum JobsAction {
    /// Jobs, newest first.
    List {
        /// Only jobs in this state (`pending`, `running`, `done`, `failed`, `cancelled`).
        #[arg(long)]
        state: Vec<String>,
        /// Only jobs of this match.
        #[arg(long = "match")]
        match_id: Option<i64>,
        /// How many.
        #[arg(long, default_value_t = 30)]
        limit: i64,
    },
    /// Jobs per engine version and state, live workers, and this build's engine version.
    Status {
        /// Also list stopped and silent workers.
        #[arg(long)]
        all: bool,
    },
    /// Cancel pending and running jobs (a worker running one discards its result).
    Cancel(Select),
    /// Put failed and cancelled jobs back in the queue.
    Retry(Select),
    /// Delete finished jobs (done, failed, cancelled), and with --workers the workers that
    /// stopped or were silent for a day.
    Purge {
        #[command(flatten)]
        select: Select,
        /// Also delete stopped and silent workers.
        #[arg(long)]
        workers: bool,
    },
}

#[derive(Args)]
pub(crate) struct Select {
    /// Job ids.
    ids: Vec<i64>,
    /// Jobs of this match.
    #[arg(long = "match")]
    match_id: Option<i64>,
    /// Every job (when no id or match is given).
    #[arg(long)]
    all: bool,
}

impl Select {
    fn filter(&self) -> Result<JobFilter> {
        if self.ids.is_empty() && self.match_id.is_none() && !self.all {
            bail!("give job ids, --match M, or --all");
        }
        Ok(JobFilter {
            ids: self.ids.clone(),
            match_id: self.match_id,
            states: Vec::new(),
        })
    }
}

fn cache_base() -> Result<PathBuf> {
    Ok(crate::cache_dir()?.join("leekwars/lab"))
}

/// The coordinator installed by `--distributed`: jobs of `job_pairs` pairs, a wait line on
/// stderr when it is a terminal.
pub(crate) fn distributed(data: &lab_arena::GameData, job_pairs: u32) -> Result<Distributed> {
    let mut d = Distributed::new(
        data,
        DistributedOptions {
            job_pairs,
            ..DistributedOptions::default()
        },
    )?;
    let tty = std::io::stderr().is_terminal();
    let mut warned = false;
    d.on_wait(move |s: &WaitStatus| {
        if s.workers == 0 && s.waited >= Duration::from_secs(5) && !warned {
            warned = true;
            eprintln!(
                "\nno live worker runs this engine build ({}): start `lab worker` on a machine \
                 built from the same commit (`lab jobs status`)",
                lab_arena::engine_version().key()
            );
        }
        if tty {
            eprint!(
                "\r  match #{}: {}/{} pairs · {} jobs running, {} pending · {} workers ({} threads)   ",
                s.match_id, s.pairs_done, s.pairs, s.running, s.pending, s.workers, s.threads
            );
        }
    });
    Ok(d)
}

pub(crate) fn worker(args: WorkerArgs, conn: &str, json: bool) -> Result<()> {
    if args.lease.is_nan() || args.lease <= 1.0 {
        bail!("--lease must be more than a second");
    }
    let base = cache_base()?;
    let mut options = WorkerOptions::new(base.join("plugins"), base.join("data"));
    options.threads = args.threads;
    options.once = args.once;
    options.max_jobs = args.max_jobs;
    options.pairs_per_thread = args.pairs_per_thread;
    options.lease = Duration::from_secs_f64(args.lease);
    options.heartbeat = Duration::from_secs_f64(args.lease / 6.0);
    if let Some(n) = args.name {
        options.name = n;
    }
    let cancel = stop_on_ctrl_c();
    let mut on_event = |e: WorkerEvent<'_>| {
        if json {
            return;
        }
        match e {
            WorkerEvent::Started {
                worker_id,
                engine,
                threads,
            } => eprintln!(
                "worker #{worker_id} · {threads} threads · engine {} ({}) · Ctrl-C stops",
                engine.key(),
                engine.description()
            ),
            WorkerEvent::Refused { engines } => {
                for (key, description, jobs) in engines {
                    eprintln!(
                        "refusing {jobs} pending jobs of engine {key} ({description}): this \
                         worker runs engine {}; build that commit to play them",
                        lab_arena::engine_version().key()
                    );
                }
            }
            WorkerEvent::Idle => eprintln!("waiting for jobs"),
            WorkerEvent::Claimed { .. } | WorkerEvent::Done { .. } => {}
            WorkerEvent::Lost { job_id } => {
                eprintln!("job {job_id}: lease lost (expired or cancelled), result discarded");
            }
            WorkerEvent::Failed { job_id, error } => eprintln!("job {job_id} failed: {error}"),
            WorkerEvent::Released { jobs } => eprintln!("gave {jobs} jobs back to the queue"),
            _ => {}
        }
    };
    let stats = lab_jobs::worker::run(conn, &options, &cancel, &mut on_event)?;
    if json {
        print::json(&json!({
            "worker_id": stats.worker_id, "jobs": stats.jobs, "fights": stats.fights,
            "failed": stats.failed, "lost": stats.lost, "released": stats.released,
            "elapsed_s": stats.elapsed.as_secs_f64(),
        }));
    } else {
        let s = stats.elapsed.as_secs_f64();
        println!(
            "worker #{}: {} jobs, {} fights in {s:.1} s ({:.0} fights/s), {} failed, {} lost, {} given back",
            stats.worker_id,
            stats.jobs,
            stats.fights,
            stats.fights as f64 / s.max(1e-9),
            stats.failed,
            stats.lost,
            stats.released
        );
    }
    Ok(())
}

/// Ctrl-C stops the worker: fights in progress finish, their jobs complete, the others go
/// back to the queue (a second Ctrl-C exits; leases then expire).
fn stop_on_ctrl_c() -> Cancel {
    let cancel = Cancel::new();
    let token = cancel.clone();
    let _ = ctrlc::set_handler(move || {
        if token.is_cancelled() {
            std::process::exit(130);
        }
        eprintln!("\nstopping: finishing the fights in progress (Ctrl-C again to quit)");
        token.cancel();
    });
    cancel
}

pub(crate) fn jobs(action: JobsAction, ledger: &mut Ledger, json: bool) -> Result<()> {
    match action {
        JobsAction::List {
            state,
            match_id,
            limit,
        } => {
            let states = state
                .iter()
                .map(|s| {
                    JobState::parse(s).ok_or_else(|| anyhow::anyhow!("unknown job state `{s}`"))
                })
                .collect::<Result<Vec<_>>>()?;
            let jobs = ledger.jobs(
                &JobFilter {
                    ids: Vec::new(),
                    match_id,
                    states,
                },
                limit,
            )?;
            if json {
                print::json(&jobs);
            } else {
                for j in &jobs {
                    let lease = j
                        .lease_left_s
                        .map(|s| format!(" lease {s:+.0}s"))
                        .unwrap_or_default();
                    println!(
                        "{:>7} {:<9} match {:>5} {} vs {} on {} pairs {}..{} · {} · engine {} · attempt {}/{}{}{}{}",
                        j.id,
                        j.state.as_str(),
                        j.match_id.map_or("-".to_owned(), |m| m.to_string()),
                        j.ai_a,
                        j.ai_b,
                        j.suite,
                        j.first_pair,
                        j.first_pair + j.pairs,
                        j.ai_mode,
                        j.engine_version,
                        j.attempts,
                        j.max_attempts,
                        j.worker
                            .as_deref()
                            .map(|w| format!(" · {w}"))
                            .unwrap_or_default(),
                        lease,
                        j.error
                            .as_deref()
                            .map(|e| format!(" · {e}"))
                            .unwrap_or_default(),
                    );
                }
            }
        }
        JobsAction::Status { all } => {
            let counts = ledger.job_counts()?;
            let workers = ledger.workers(all)?;
            let current = lab_arena::engine_version();
            if json {
                print::json(&json!({
                    "engine": { "key": current.key(), "description": current.description() },
                    "jobs": counts, "workers": workers,
                }));
            } else {
                println!(
                    "this build: engine {} ({})",
                    current.key(),
                    current.description()
                );
                if counts.is_empty() {
                    println!("no jobs");
                }
                let mut engine = String::new();
                for c in &counts {
                    if c.engine_version != engine {
                        engine.clone_from(&c.engine_version);
                        let mark = if engine == current.key() {
                            " (this build)"
                        } else {
                            ""
                        };
                        println!("engine {engine}{mark}: {}", c.engine_description);
                    }
                    println!(
                        "  {:<9} {:>7} jobs {:>9} pairs",
                        c.state.as_str(),
                        c.jobs,
                        c.pairs
                    );
                }
                if workers.is_empty() {
                    println!("no live workers");
                }
                for w in &workers {
                    let state = match &w.stopped_at {
                        Some(t) => format!("stopped {t}"),
                        None => format!("seen {:.0} s ago", w.seen_s_ago),
                    };
                    println!(
                        "worker #{} {} (pid {}) · engine {} · {} threads · {} jobs, {} fights · {} running · {state}",
                        w.id,
                        w.name,
                        w.pid,
                        w.engine_version,
                        w.threads,
                        w.jobs_done,
                        w.fights_done,
                        w.running
                    );
                }
            }
        }
        JobsAction::Cancel(select) => {
            let n = ledger.cancel_jobs(&select.filter()?)?;
            report(json, "cancelled", n);
        }
        JobsAction::Retry(select) => {
            let n = ledger.retry_jobs(&select.filter()?)?;
            report(json, "queued again", n);
        }
        JobsAction::Purge { select, workers } => {
            let n = ledger.purge_jobs(&select.filter()?)?;
            let w = if workers {
                ledger.purge_workers(86_400.0)?
            } else {
                0
            };
            if json {
                print::json(&json!({ "jobs": n, "workers": w }));
            } else {
                println!("deleted {n} jobs and {w} workers");
            }
        }
    }
    Ok(())
}

fn report(json: bool, what: &str, n: u64) {
    if json {
        print::json(&json!({ "jobs": n, "action": what }));
    } else {
        println!("{what}: {n} jobs");
    }
}
