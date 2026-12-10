//! `lab worker`: plays queued jobs of its own engine build.
//!
//! Loop: claim jobs (enough pairs to keep every thread busy, same AI mode and data version so
//! they run in one batch), fetch what they need from the ledger (AI bundles, suites, game
//! data; cached), play them, write each job's fight rows under its lease. A heartbeat thread
//! (its own connection) extends the leases while fights run. Cancelling (Ctrl-C) lets the
//! fights in progress finish, completes the jobs they finish and gives the others back.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use lab_arena::runner::fight_row;
use lab_arena::{LoadedAi, Suite};
use lab_ledger::jobs::JOBS_CHANNEL;
use lab_ledger::{ClaimedJob, EngineVersion, FightRow, Ledger, NewWorker};
use leekwars_batch::{AiMode, Batch, Cancel, Control, Outcome};
use leekwars_ls::AiPlugins;

use crate::Error;
use crate::data::DataCache;

/// How a worker runs.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerOptions {
    /// Shown in `lab jobs status` (default: the machine's name).
    pub name: String,
    /// Fight threads (0: all CPUs).
    pub threads: usize,
    /// Native plugins are compiled into `<plugin_cache>/<engine key>`.
    pub plugin_cache: PathBuf,
    /// Game data fetched from the ledger is cached here.
    pub data_cache: PathBuf,
    /// Lease of a claimed job; heartbeats extend it.
    pub lease: Duration,
    /// Interval between heartbeats (well under the lease).
    pub heartbeat: Duration,
    /// Longest wait between two looks at an empty queue (queued jobs wake the worker at
    /// once).
    pub poll: Duration,
    /// Exit when no job is claimable instead of waiting.
    pub once: bool,
    /// Exit after this many jobs.
    pub max_jobs: Option<u64>,
    /// Pairs claimed per thread at once (more: less idle time at the end of a batch; fewer:
    /// finer sharing between workers).
    pub pairs_per_thread: u32,
}

impl WorkerOptions {
    /// Defaults with these caches: the machine's name, all CPUs, a 60 s lease with a
    /// heartbeat every 10 s, a look at an empty queue every second, 2 pairs per thread.
    pub fn new(plugin_cache: PathBuf, data_cache: PathBuf) -> Self {
        WorkerOptions {
            name: host_name(),
            threads: 0,
            plugin_cache,
            data_cache,
            lease: Duration::from_secs(60),
            heartbeat: Duration::from_secs(10),
            poll: Duration::from_secs(1),
            once: false,
            max_jobs: None,
            pairs_per_thread: 2,
        }
    }
}

/// The machine's name (`/proc/sys/kernel/hostname`, `$HOSTNAME`), else `worker`.
pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "worker".to_owned())
}

/// What a worker reports.
#[derive(Debug)]
#[non_exhaustive]
pub enum WorkerEvent<'e> {
    /// Registered.
    Started {
        /// Worker id.
        worker_id: i64,
        /// Its engine build.
        engine: &'e EngineVersion,
        /// Fight threads.
        threads: usize,
    },
    /// Pending jobs need other engine builds (reported when this list changes): (key,
    /// description, jobs).
    Refused {
        /// Engine versions and their pending jobs.
        engines: &'e [(String, String, i64)],
    },
    /// Nothing to claim; waiting.
    Idle,
    /// Jobs claimed.
    Claimed {
        /// Jobs.
        jobs: usize,
        /// Pairs in them.
        pairs: u32,
    },
    /// A job's result was written.
    Done {
        /// The job.
        job_id: i64,
        /// Its fights.
        fights: usize,
    },
    /// A job finished but its lease was gone (expired and claimed again, or cancelled): its
    /// result was discarded.
    Lost {
        /// The job.
        job_id: i64,
    },
    /// A job failed.
    Failed {
        /// The job.
        job_id: i64,
        /// Why.
        error: &'e str,
    },
    /// Jobs given back to the queue (stopping).
    Released {
        /// How many.
        jobs: usize,
    },
}

/// What a worker did.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkerStats {
    /// Worker id.
    pub worker_id: i64,
    /// Jobs completed.
    pub jobs: u64,
    /// Fights completed.
    pub fights: u64,
    /// Jobs failed.
    pub failed: u64,
    /// Results discarded (lease lost).
    pub lost: u64,
    /// Jobs given back.
    pub released: u64,
    /// Time spent.
    pub elapsed: Duration,
}

/// Runs a worker on the ledger at `conn` until the queue is empty (`once`), `max_jobs` jobs
/// are done, or `cancel` is cancelled. The worker only claims jobs of the engine version of
/// this build ([`lab_arena::engine_version`]).
pub fn run(
    conn: &str,
    options: &WorkerOptions,
    cancel: &Cancel,
    events: &mut dyn FnMut(WorkerEvent<'_>),
) -> Result<WorkerStats, Error> {
    let started = Instant::now();
    let engine = lab_arena::engine_version();
    let mut ledger = Ledger::connect(conn)?;
    ledger.listen(JOBS_CHANNEL)?;
    let engine_id = ledger.engine_version_id(&engine)?;
    let batch = Batch::new(options.threads).map_err(|e| Error::Invalid(e.to_string()))?;
    let worker_id = ledger.register_worker(&NewWorker {
        name: options.name.clone(),
        pid: i32::try_from(std::process::id()).unwrap_or(i32::MAX),
        engine_version_id: engine_id,
        threads: i32::try_from(batch.threads()).unwrap_or(i32::MAX),
    })?;
    events(WorkerEvent::Started {
        worker_id,
        engine: &engine,
        threads: batch.threads(),
    });
    let mut w = Worker {
        ledger,
        options,
        engine_id,
        plugin_dir: options.plugin_cache.join(engine.key()),
        batch,
        cancel,
        ais: HashMap::new(),
        suites: HashMap::new(),
        data: DataCache::new(&options.data_cache),
        plugins: AiPlugins::new(),
        stats: WorkerStats {
            worker_id,
            ..WorkerStats::default()
        },
    };
    let stop = AtomicBool::new(false);
    let result = std::thread::scope(|s| {
        s.spawn(|| heartbeat(conn, worker_id, options, &stop));
        let r = w.run(events);
        stop.store(true, Ordering::Relaxed);
        r
    });
    let stopped = w.ledger.stop_worker(worker_id);
    result?;
    stopped?;
    w.stats.elapsed = started.elapsed();
    Ok(w.stats)
}

/// Extends the worker's leases every `options.heartbeat` until `stop`; reconnects after an
/// error (leases expire if the ledger stays unreachable).
fn heartbeat(conn: &str, worker_id: i64, options: &WorkerOptions, stop: &AtomicBool) {
    let mut ledger: Option<Ledger> = None;
    let mut last = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
        if last.elapsed() < options.heartbeat {
            continue;
        }
        last = Instant::now();
        if ledger.is_none() {
            ledger = Ledger::connect(conn).ok();
        }
        if let Some(l) = ledger.as_mut()
            && l.heartbeat(worker_id, options.lease.as_secs_f64()).is_err()
        {
            ledger = None;
        }
    }
}

struct Worker<'w> {
    ledger: Ledger,
    options: &'w WorkerOptions,
    engine_id: i32,
    plugin_dir: PathBuf,
    batch: Batch,
    cancel: &'w Cancel,
    ais: HashMap<i64, LoadedAi>,
    suites: HashMap<i32, Suite>,
    data: DataCache,
    plugins: AiPlugins,
    stats: WorkerStats,
}

impl Worker<'_> {
    fn run(&mut self, events: &mut dyn FnMut(WorkerEvent<'_>)) -> Result<(), Error> {
        let lease = self.options.lease.as_secs_f64();
        let target = u32::try_from(self.batch.threads())
            .unwrap_or(u32::MAX)
            .saturating_mul(self.options.pairs_per_thread.max(1));
        let mut refused: Vec<(String, String, i64)> = Vec::new();
        let mut idle = false;
        loop {
            if self.cancel.is_cancelled() {
                return Ok(());
            }
            let finished = self.stats.jobs + self.stats.failed + self.stats.lost;
            let budget = match self.options.max_jobs {
                Some(m) if finished >= m => return Ok(()),
                Some(m) => m - finished,
                None => u64::MAX,
            };
            let ledger = &mut self.ledger;
            let worker_id = self.stats.worker_id;
            let mut jobs = ledger.claim_jobs(worker_id, self.engine_id, 1, None, lease)?;
            let Some(first) = jobs.first().cloned() else {
                let now = ledger.refused_jobs(self.engine_id)?;
                if now != refused {
                    refused = now;
                    if !refused.is_empty() {
                        events(WorkerEvent::Refused { engines: &refused });
                    }
                }
                if self.options.once {
                    return Ok(());
                }
                if !idle {
                    events(WorkerEvent::Idle);
                    idle = true;
                }
                let until = Instant::now() + self.options.poll;
                while Instant::now() < until && !self.cancel.is_cancelled() {
                    if self.ledger.wait_notification(Duration::from_millis(200))? {
                        break;
                    }
                }
                continue;
            };
            idle = false;
            let per = u32::try_from(first.pairs.max(1)).unwrap_or(1);
            let have = per;
            if have < target && budget > 1 {
                let more = u64::from((target - have).div_ceil(per)).min(budget - 1);
                jobs.extend(ledger.claim_jobs(
                    worker_id,
                    self.engine_id,
                    i64::try_from(more).unwrap_or(i64::MAX),
                    Some((&first.ai_mode, first.data_version_id)),
                    lease,
                )?);
            }
            events(WorkerEvent::Claimed {
                jobs: jobs.len(),
                pairs: jobs
                    .iter()
                    .map(|j| u32::try_from(j.pairs).unwrap_or(0))
                    .sum(),
            });
            self.play(&jobs, events)?;
        }
    }

    fn load_ai(&mut self, id: i64) -> Result<&LoadedAi, Error> {
        if !self.ais.contains_key(&id) {
            let record = self.ledger.ai_by_id(id)?;
            let bundle = self.ledger.ai_bundle(id)?;
            let ai = leekwars_scenario::Ai {
                entry: Some(bundle.entry.clone()),
                files: bundle.files,
                code: None,
                version: bundle.version,
                strict: bundle.strict,
            };
            let source = ai
                .source()
                .map_err(|e| Error::Invalid(format!("AI `{}`: {e}", record.label())))?;
            if let Some(e) = leekwars_ls::compile(&source).error {
                return Err(Error::Invalid(format!(
                    "AI `{}` does not compile: {e}",
                    record.label()
                )));
            }
            self.ais.insert(id, LoadedAi { record, ai, source });
        }
        Ok(&self.ais[&id])
    }

    fn load_suite(&mut self, id: i32) -> Result<&Suite, Error> {
        if !self.suites.contains_key(&id) {
            let record = self.ledger.suite(&format!("#{id}"))?;
            self.suites.insert(id, Suite::from_json(&record.content)?);
        }
        Ok(&self.suites[&id])
    }

    /// Loads what a job needs; plugins compiled in plugin mode.
    fn prepare(&mut self, job: &ClaimedJob) -> Result<(), Error> {
        self.load_suite(job.suite_id)?;
        let mut sources = Vec::new();
        for id in [job.ai_a, job.ai_b] {
            let source = self.load_ai(id)?.source.clone();
            if job.ai_mode == "plugin" && self.plugins.get(&source).is_none() {
                sources.push(source);
            }
        }
        if !sources.is_empty() {
            let built = self
                .batch
                .compile_plugins(&sources, &self.plugin_dir)
                .map_err(|e| Error::Invalid(format!("plugin of {}: {}", e.entry, e.message)))?;
            for s in sources {
                if let Some(p) = built.get(&s) {
                    self.plugins.insert(s, p.to_path_buf());
                }
            }
        }
        Ok(())
    }

    fn fail(
        &mut self,
        job: &ClaimedJob,
        error: &str,
        events: &mut dyn FnMut(WorkerEvent<'_>),
    ) -> Result<(), Error> {
        if self.ledger.fail_job(&job.lease, error)? {
            self.stats.failed += 1;
            events(WorkerEvent::Failed {
                job_id: job.lease.job_id,
                error,
            });
        } else {
            self.stats.lost += 1;
            events(WorkerEvent::Lost {
                job_id: job.lease.job_id,
            });
        }
        Ok(())
    }

    /// Plays claimed jobs (one AI mode, one data version) in one batch.
    fn play(
        &mut self,
        jobs: &[ClaimedJob],
        events: &mut dyn FnMut(WorkerEvent<'_>),
    ) -> Result<(), Error> {
        let mut ready = Vec::new();
        for job in jobs {
            match self.prepare(job) {
                Ok(()) => ready.push(job),
                Err(e) => self.fail(job, &e.to_string(), events)?,
            }
        }
        if ready.is_empty() {
            return Ok(());
        }
        let mode = match ready[0].ai_mode.as_str() {
            "interpreter" => AiMode::Interpreter,
            "jit" => AiMode::Jit,
            _ => AiMode::Plugins(self.plugins.clone()),
        };
        let mut scenarios = Vec::new();
        let mut specs = Vec::new();
        for job in &ready {
            let suite = &self.suites[&job.suite_id];
            let (a, b) = (&self.ais[&job.ai_a], &self.ais[&job.ai_b]);
            let first = u32::try_from(job.first_pair).unwrap_or(0);
            let count = u32::try_from(job.pairs).unwrap_or(0);
            for i in first..first + count {
                let p = suite.pair(i);
                scenarios.push(suite.scenario(&p, [&a.ai, &b.ai]));
                scenarios.push(suite.scenario(&p, [&b.ai, &a.ai]));
                specs.push(p);
            }
        }
        let data = match self.data.get(&mut self.ledger, ready[0].data_version_id) {
            Ok(d) => d,
            Err(e) => {
                let e = e.to_string();
                for job in ready {
                    self.fail(job, &e, events)?;
                }
                return Ok(());
            }
        };
        let control = Control {
            progress: None,
            cancel: Some(self.cancel),
        };
        // Battle royales come back with the ranks of their leeks.
        let outcomes =
            lab_arena::royale::play(&self.batch, &scenarios, &data.catalog, &mode, &control);
        let mut offset = 0;
        let mut released = 0;
        for job in ready {
            let n = usize::try_from(job.pairs).unwrap_or(0);
            let suite = &self.suites[&job.suite_id];
            let mut rows: Vec<FightRow> = Vec::with_capacity(2 * n);
            let mut failed = None;
            let mut incomplete = false;
            for (k, spec) in specs[offset..offset + n].iter().enumerate() {
                for (swapped, o) in [false, true]
                    .into_iter()
                    .zip(&outcomes[2 * (offset + k)..2 * (offset + k) + 2])
                {
                    match &o.outcome {
                        Outcome::Done(s) => {
                            rows.push(fight_row(
                                spec,
                                swapped,
                                suite,
                                job.ai_a,
                                job.ai_b,
                                s,
                                o.ranks.clone(),
                            ));
                        }
                        Outcome::Failed(e) => {
                            failed.get_or_insert_with(|| {
                                format!("pair {} fight failed: {e}", spec.index)
                            });
                        }
                        Outcome::Cancelled => incomplete = true,
                    }
                }
            }
            offset += n;
            if let Some(e) = failed {
                self.fail(job, &e, events)?;
            } else if incomplete {
                if self.ledger.release_job(&job.lease)? {
                    released += 1;
                }
            } else if self.ledger.complete_job(&job.lease, &rows)? {
                self.stats.jobs += 1;
                self.stats.fights += rows.len() as u64;
                events(WorkerEvent::Done {
                    job_id: job.lease.job_id,
                    fights: rows.len(),
                });
            } else {
                self.stats.lost += 1;
                events(WorkerEvent::Lost {
                    job_id: job.lease.job_id,
                });
            }
        }
        if released > 0 {
            self.stats.released += released as u64;
            events(WorkerEvent::Released { jobs: released });
        }
        Ok(())
    }
}
