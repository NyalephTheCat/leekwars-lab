//! Distributed jobs (`lab-jobs`, migration 4): a queue of fight jobs claimed by workers on
//! several machines, with leases kept alive by heartbeats, and the game data blobs those
//! workers load. The protocol is in `docs/jobs.md`:
//!
//! - a coordinator [enqueues](Ledger::enqueue_jobs) jobs (pairs of a match, with the data and
//!   engine versions they must be played with);
//! - a worker [claims](Ledger::claim_jobs) jobs of its own engine version with
//!   `FOR UPDATE SKIP LOCKED` (no two workers get the same job), holds a lease it extends with
//!   [heartbeats](Ledger::heartbeat), and [completes](Ledger::complete_job),
//!   [fails](Ledger::fail_job) or [releases](Ledger::release_job) it;
//! - a lease that expires (a worker lost) makes the job claimable again, up to its maximum
//!   number of attempts; a lease is (worker, attempt), so a late worker whose job was claimed
//!   again cannot write its result: every job has at most one result.
//!
//! Queuing jobs notifies [`JOBS_CHANNEL`] and finishing one [`DONE_CHANNEL`]: idle workers
//! and waiting coordinators [wake up](Ledger::wait_notification) at once instead of at their
//! next poll. Notifications are only hints: every decision reads the tables.

use std::time::Duration;

use postgres::fallible_iterator::FallibleIterator;
use serde::{Deserialize, Serialize};

use crate::{DataVersion, Error, FightRow, Ledger, sha256_hex};

/// Notified when jobs are queued (or queued again).
pub const JOBS_CHANNEL: &str = "lab_jobs";
/// Notified when a job is done or failed.
pub const DONE_CHANNEL: &str = "lab_jobs_done";

/// State of a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    /// Waiting for a worker.
    Pending,
    /// Claimed by a worker (possibly lost: see its lease).
    Running,
    /// Played; its result waits for the coordinator.
    Done,
    /// A fight failed, the AIs could not be loaded, or every attempt's lease expired.
    Failed,
    /// Cancelled (by its coordinator or by hand).
    Cancelled,
}

impl JobState {
    /// Every state.
    pub const ALL: [JobState; 5] = [
        JobState::Pending,
        JobState::Running,
        JobState::Done,
        JobState::Failed,
        JobState::Cancelled,
    ];

    /// Its database name.
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Pending => "pending",
            JobState::Running => "running",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Cancelled => "cancelled",
        }
    }

    /// From its database name.
    pub fn parse(s: &str) -> Option<Self> {
        JobState::ALL.into_iter().find(|j| j.as_str() == s)
    }

    /// Whether the job is over (done, failed or cancelled).
    pub fn is_finished(self) -> bool {
        matches!(
            self,
            JobState::Done | JobState::Failed | JobState::Cancelled
        )
    }
}

impl std::fmt::Display for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

fn state(s: &str) -> JobState {
    // The column's CHECK constraint lists exactly these names.
    JobState::parse(s).unwrap_or(JobState::Failed)
}

/// A job to enqueue: pairs `first_pair .. first_pair + pairs` of A against B (both fights of
/// each pair, A on side 1 then on side 2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewJob {
    /// The match the pairs belong to.
    pub match_id: Option<i64>,
    /// AI A.
    pub ai_a: i64,
    /// AI B.
    pub ai_b: i64,
    /// Suite.
    pub suite_id: i32,
    /// First pair index.
    pub first_pair: i32,
    /// Number of pairs.
    pub pairs: i32,
    /// `interpreter`, `jit` or `plugin`.
    pub ai_mode: String,
    /// Data version the fights must be played with.
    pub data_version_id: i32,
    /// Engine version the fights must be played with.
    pub engine_version_id: i32,
    /// Higher first.
    pub priority: i32,
    /// Claims allowed before the job fails (leases expiring).
    pub max_attempts: i32,
}

/// A worker's hold on a job: the job, the worker and the claim number. Completing, failing
/// or releasing a job needs its current lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Lease {
    /// The job.
    pub job_id: i64,
    /// The worker holding it.
    pub worker_id: i64,
    /// Which claim of the job (1 for the first).
    pub attempt: i32,
}

/// A job claimed by a worker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimedJob {
    /// The lease (and the job id).
    pub lease: Lease,
    /// The match.
    pub match_id: Option<i64>,
    /// AI A.
    pub ai_a: i64,
    /// AI B.
    pub ai_b: i64,
    /// Suite.
    pub suite_id: i32,
    /// First pair index.
    pub first_pair: i32,
    /// Number of pairs.
    pub pairs: i32,
    /// AI mode.
    pub ai_mode: String,
    /// Data version row.
    pub data_version_id: i32,
}

/// Where a job stands (what a coordinator polls).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobProgress {
    /// The job.
    pub id: i64,
    /// First pair index.
    pub first_pair: i32,
    /// Number of pairs.
    pub pairs: i32,
    /// State.
    pub state: JobState,
    /// Why it failed.
    pub error: Option<String>,
}

/// A job of the ledger, for listings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRecord {
    /// Row id.
    pub id: i64,
    /// Kind (`pairs`).
    pub kind: String,
    /// The match.
    pub match_id: Option<i64>,
    /// AI A's label.
    pub ai_a: String,
    /// AI B's label.
    pub ai_b: String,
    /// Suite name.
    pub suite: String,
    /// First pair index.
    pub first_pair: i32,
    /// Number of pairs.
    pub pairs: i32,
    /// AI mode.
    pub ai_mode: String,
    /// Data version key.
    pub data_version: String,
    /// Engine version key.
    pub engine_version: String,
    /// Priority.
    pub priority: i32,
    /// State.
    pub state: JobState,
    /// Claims so far.
    pub attempts: i32,
    /// Claims allowed.
    pub max_attempts: i32,
    /// The worker holding or having held it: `name#id`.
    pub worker: Option<String>,
    /// Seconds left on a running job's lease (negative: expired).
    pub lease_left_s: Option<f64>,
    /// Why it failed.
    pub error: Option<String>,
    /// Creation time.
    pub created_at: String,
    /// End time.
    pub finished_at: Option<String>,
}

/// Which jobs a listing or an action applies to (empty lists: no restriction).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JobFilter {
    /// These jobs.
    pub ids: Vec<i64>,
    /// Jobs of this match.
    pub match_id: Option<i64>,
    /// In these states.
    pub states: Vec<JobState>,
}

/// A worker process to register.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewWorker {
    /// Machine name (or a name given by hand).
    pub name: String,
    /// Process id.
    pub pid: i32,
    /// Its engine build.
    pub engine_version_id: i32,
    /// Fight threads.
    pub threads: i32,
}

/// A worker of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkerRecord {
    /// Row id.
    pub id: i64,
    /// Machine name.
    pub name: String,
    /// Process id.
    pub pid: i32,
    /// Engine version key.
    pub engine_version: String,
    /// Fight threads.
    pub threads: i32,
    /// Start time.
    pub started_at: String,
    /// Seconds since its last heartbeat.
    pub seen_s_ago: f64,
    /// When it stopped (cleanly).
    pub stopped_at: Option<String>,
    /// Jobs completed.
    pub jobs_done: i64,
    /// Fights completed.
    pub fights_done: i64,
    /// Jobs it holds now.
    pub running: i64,
}

/// Jobs per (engine version, state).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobCount {
    /// Engine version key.
    pub engine_version: String,
    /// Engine description (repositories, commits, compiler).
    pub engine_description: String,
    /// State.
    pub state: JobState,
    /// Jobs.
    pub jobs: i64,
    /// Pairs in them.
    pub pairs: i64,
}

/// What a claim returns, in the order [`claimed`] reads it.
const CLAIMED_COLUMNS: &str = "j.id, j.match_id, j.ai_a, j.ai_b, j.suite_id, j.first_pair, \
     j.pairs, j.ai_mode, j.data_version_id, j.worker_id, j.attempts";

fn claimed(row: &postgres::Row) -> ClaimedJob {
    ClaimedJob {
        lease: Lease {
            job_id: row.get(0),
            worker_id: row.get(9),
            attempt: row.get(10),
        },
        match_id: row.get(1),
        ai_a: row.get(2),
        ai_b: row.get(3),
        suite_id: row.get(4),
        first_pair: row.get(5),
        pairs: row.get(6),
        ai_mode: row.get(7),
        data_version_id: row.get(8),
    }
}

/// The SQL condition of a filter over `jobs j`, with its parameters as `$1` (ids), `$2`
/// (match), `$3` (states).
const FILTER: &str = "(cardinality($1::bigint[]) = 0 OR j.id = ANY($1)) \
     AND ($2::bigint IS NULL OR j.match_id = $2) \
     AND (cardinality($3::text[]) = 0 OR j.state = ANY($3))";

impl JobFilter {
    fn params(&self) -> (Vec<i64>, Option<i64>, Vec<String>) {
        (
            self.ids.clone(),
            self.match_id,
            self.states.iter().map(|s| s.as_str().to_owned()).collect(),
        )
    }
}

impl Ledger {
    // ---- coordinator ----

    /// Enqueues jobs (one transaction). A job of a match whose `first_pair` is already queued
    /// is not added again. Returns the job ids, in order.
    pub fn enqueue_jobs(&mut self, jobs: &[NewJob]) -> Result<Vec<i64>, Error> {
        let mut tx = self.client.transaction()?;
        let insert = tx.prepare(
            "INSERT INTO jobs (match_id, ai_a, ai_b, suite_id, first_pair, pairs, ai_mode,
                 data_version_id, engine_version_id, priority, max_attempts)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
             ON CONFLICT (match_id, first_pair) DO NOTHING RETURNING id",
        )?;
        let mut ids = Vec::with_capacity(jobs.len());
        for j in jobs {
            if j.pairs <= 0 || j.first_pair < 0 || j.max_attempts <= 0 {
                return Err(Error::Invalid(format!("invalid job {j:?}")));
            }
            let id: i64 = match tx.query_opt(
                &insert,
                &[
                    &j.match_id,
                    &j.ai_a,
                    &j.ai_b,
                    &j.suite_id,
                    &j.first_pair,
                    &j.pairs,
                    &j.ai_mode,
                    &j.data_version_id,
                    &j.engine_version_id,
                    &j.priority,
                    &j.max_attempts,
                ],
            )? {
                Some(r) => r.get(0),
                None => tx
                    .query_one(
                        "SELECT id FROM jobs WHERE match_id = $1 AND first_pair = $2",
                        &[&j.match_id, &j.first_pair],
                    )?
                    .get(0),
            };
            ids.push(id);
        }
        tx.execute("SELECT pg_notify($1, '')", &[&JOBS_CHANNEL])?;
        tx.commit()?;
        Ok(ids)
    }

    /// Listens to a notification channel ([`JOBS_CHANNEL`], [`DONE_CHANNEL`]) on this
    /// connection.
    pub fn listen(&mut self, channel: &str) -> Result<(), Error> {
        if channel != JOBS_CHANNEL && channel != DONE_CHANNEL {
            return Err(Error::Invalid(format!("unknown channel {channel}")));
        }
        self.client.batch_execute(&format!("LISTEN {channel}"))?;
        Ok(())
    }

    /// Waits up to `timeout` for a notification of a channel this connection listens to;
    /// returns whether one came (all those pending are consumed).
    pub fn wait_notification(&mut self, timeout: Duration) -> Result<bool, Error> {
        let mut notifications = self.client.notifications();
        let mut got = notifications.iter().next()?.is_some();
        if !got {
            got = notifications.timeout_iter(timeout).next()?.is_some();
        }
        while notifications.iter().next()?.is_some() {}
        Ok(got)
    }

    /// The fight rows of the done jobs among `ids` (those whose result was not cleared).
    pub fn job_results(&mut self, ids: &[i64]) -> Result<Vec<(i64, Vec<FightRow>)>, Error> {
        self.client
            .query(
                "SELECT id, result FROM jobs WHERE id = ANY($1) AND state = 'done'
                     AND result IS NOT NULL ORDER BY id",
                &[&ids],
            )?
            .iter()
            .map(|r| {
                let id: i64 = r.get(0);
                serde_json::from_value(r.get(1))
                    .map(|rows| (id, rows))
                    .map_err(|e| Error::Invalid(format!("job {id}: unreadable result: {e}")))
            })
            .collect()
    }

    /// States of jobs, in id order.
    pub fn job_progress(&mut self, ids: &[i64]) -> Result<Vec<JobProgress>, Error> {
        Ok(self
            .client
            .query(
                "SELECT id, first_pair, pairs, state, error FROM jobs WHERE id = ANY($1)
                 ORDER BY id",
                &[&ids],
            )?
            .iter()
            .map(|r| JobProgress {
                id: r.get(0),
                first_pair: r.get(1),
                pairs: r.get(2),
                state: state(r.get(3)),
                error: r.get(4),
            })
            .collect())
    }

    /// The fight rows of a done job (`None` if it is not done or its result was cleared).
    pub fn job_result(&mut self, id: i64) -> Result<Option<Vec<FightRow>>, Error> {
        let Some(row) = self.client.query_opt(
            "SELECT result FROM jobs WHERE id = $1 AND state = 'done'",
            &[&id],
        )?
        else {
            return Ok(None);
        };
        let Some(value) = row.get::<_, Option<serde_json::Value>>(0) else {
            return Ok(None);
        };
        serde_json::from_value(value)
            .map(Some)
            .map_err(|e| Error::Invalid(format!("job {id}: unreadable result: {e}")))
    }

    /// Clears the results of a match's done jobs (they are stored as fights by then).
    pub fn clear_job_results(&mut self, match_id: i64) -> Result<u64, Error> {
        Ok(self.client.execute(
            "UPDATE jobs SET result = NULL WHERE match_id = $1 AND state = 'done'
                 AND result IS NOT NULL",
            &[&match_id],
        )?)
    }

    /// Pending and running jobs per engine version: (key, description, jobs).
    pub fn job_counts(&mut self) -> Result<Vec<JobCount>, Error> {
        Ok(self
            .client
            .query(
                "SELECT e.key, e.description, j.state, count(*), COALESCE(sum(j.pairs), 0)::bigint
                 FROM jobs j JOIN engine_versions e ON e.id = j.engine_version_id
                 GROUP BY e.key, e.description, j.state ORDER BY e.key, j.state",
                &[],
            )?
            .iter()
            .map(|r| JobCount {
                engine_version: r.get(0),
                engine_description: r.get(1),
                state: state(r.get(2)),
                jobs: r.get(3),
                pairs: r.get(4),
            })
            .collect())
    }

    /// Jobs matching `filter`, newest first.
    pub fn jobs(&mut self, filter: &JobFilter, limit: i64) -> Result<Vec<JobRecord>, Error> {
        let (ids, m, states) = filter.params();
        let sql = format!(
            "SELECT j.id, j.kind, j.match_id,
                 COALESCE((SELECT min(n.name) FROM ai_names n WHERE n.ai_id = j.ai_a), left(a.hash, 12)),
                 COALESCE((SELECT min(n.name) FROM ai_names n WHERE n.ai_id = j.ai_b), left(b.hash, 12)),
                 s.name, j.first_pair, j.pairs, j.ai_mode, d.key, e.key, j.priority, j.state,
                 j.attempts, j.max_attempts, w.name || '#' || w.id,
                 CASE WHEN j.state = 'running'
                     THEN extract(epoch FROM j.lease_expires - now())::float8 END,
                 j.error, j.created_at::text, j.finished_at::text
             FROM jobs j JOIN ais a ON a.id = j.ai_a JOIN ais b ON b.id = j.ai_b
             JOIN suites s ON s.id = j.suite_id JOIN data_versions d ON d.id = j.data_version_id
             JOIN engine_versions e ON e.id = j.engine_version_id
             LEFT JOIN job_workers w ON w.id = j.worker_id
             WHERE {FILTER} ORDER BY j.id DESC LIMIT $4"
        );
        Ok(self
            .client
            .query(&sql, &[&ids, &m, &states, &limit])?
            .iter()
            .map(|r| JobRecord {
                id: r.get(0),
                kind: r.get(1),
                match_id: r.get(2),
                ai_a: r.get(3),
                ai_b: r.get(4),
                suite: r.get(5),
                first_pair: r.get(6),
                pairs: r.get(7),
                ai_mode: r.get(8),
                data_version: r.get(9),
                engine_version: r.get(10),
                priority: r.get(11),
                state: state(r.get(12)),
                attempts: r.get(13),
                max_attempts: r.get(14),
                worker: r.get(15),
                lease_left_s: r.get(16),
                error: r.get(17),
                created_at: r.get(18),
                finished_at: r.get(19),
            })
            .collect())
    }

    /// Cancels the pending and running jobs matching `filter`; returns how many. A worker
    /// running one finds its lease gone and discards its result.
    pub fn cancel_jobs(&mut self, filter: &JobFilter) -> Result<u64, Error> {
        let (ids, m, states) = filter.params();
        Ok(self.client.execute(
            &format!(
                "UPDATE jobs j SET state = 'cancelled', finished_at = now(), lease_expires = NULL
                 WHERE {FILTER} AND j.state IN ('pending', 'running')"
            ),
            &[&ids, &m, &states],
        )?)
    }

    /// Puts the failed and cancelled jobs matching `filter` back in the queue, with their
    /// attempts reset; returns how many.
    pub fn retry_jobs(&mut self, filter: &JobFilter) -> Result<u64, Error> {
        let (ids, m, states) = filter.params();
        let mut tx = self.client.transaction()?;
        let n = tx.execute(
            &format!(
                "UPDATE jobs j SET state = 'pending', attempts = 0, worker_id = NULL,
                     lease_expires = NULL, result = NULL, error = NULL, started_at = NULL,
                     finished_at = NULL
                 WHERE {FILTER} AND j.state IN ('failed', 'cancelled')"
            ),
            &[&ids, &m, &states],
        )?;
        tx.execute("SELECT pg_notify($1, '')", &[&JOBS_CHANNEL])?;
        tx.commit()?;
        Ok(n)
    }

    /// Deletes the finished (done, failed, cancelled) jobs matching `filter`; returns how
    /// many.
    pub fn purge_jobs(&mut self, filter: &JobFilter) -> Result<u64, Error> {
        let (ids, m, states) = filter.params();
        Ok(self.client.execute(
            &format!(
                "DELETE FROM jobs j WHERE {FILTER} AND j.state IN ('done', 'failed', 'cancelled')"
            ),
            &[&ids, &m, &states],
        )?)
    }

    /// Deletes workers that stopped, or whose last heartbeat is older than `stale_s` seconds
    /// and that hold no job; returns how many.
    pub fn purge_workers(&mut self, stale_s: f64) -> Result<u64, Error> {
        Ok(self.client.execute(
            "DELETE FROM job_workers w
             WHERE (w.stopped_at IS NOT NULL OR w.last_seen < now() - make_interval(secs => $1))
               AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.worker_id = w.id
                               AND j.state = 'running')",
            &[&stale_s],
        )?)
    }

    // ---- workers ----

    /// Registers a worker process; returns its id.
    pub fn register_worker(&mut self, w: &NewWorker) -> Result<i64, Error> {
        Ok(self
            .client
            .query_one(
                "INSERT INTO job_workers (name, pid, engine_version_id, threads)
                 VALUES ($1, $2, $3, $4) RETURNING id",
                &[&w.name, &w.pid, &w.engine_version_id, &w.threads],
            )?
            .get(0))
    }

    /// Marks a worker stopped.
    pub fn stop_worker(&mut self, worker_id: i64) -> Result<(), Error> {
        self.client.execute(
            "UPDATE job_workers SET stopped_at = now(), last_seen = now() WHERE id = $1",
            &[&worker_id],
        )?;
        Ok(())
    }

    /// A worker's heartbeat: refreshes its `last_seen` and extends the leases of the jobs it
    /// holds to `lease_s` seconds from now. Returns the number of leases extended.
    pub fn heartbeat(&mut self, worker_id: i64, lease_s: f64) -> Result<u64, Error> {
        let mut tx = self.client.transaction()?;
        tx.execute(
            "UPDATE job_workers SET last_seen = now() WHERE id = $1",
            &[&worker_id],
        )?;
        let n = tx.execute(
            "UPDATE jobs SET lease_expires = now() + make_interval(secs => $2)
             WHERE worker_id = $1 AND state = 'running'",
            &[&worker_id, &lease_s],
        )?;
        tx.commit()?;
        Ok(n)
    }

    /// Workers, newest first (`all`: also those stopped or not seen for an hour).
    pub fn workers(&mut self, all: bool) -> Result<Vec<WorkerRecord>, Error> {
        Ok(self
            .client
            .query(
                "SELECT w.id, w.name, w.pid, e.key, w.threads, w.started_at::text,
                     extract(epoch FROM now() - w.last_seen)::float8, w.stopped_at::text,
                     w.jobs_done, w.fights_done,
                     (SELECT count(*) FROM jobs j WHERE j.worker_id = w.id AND j.state = 'running')
                 FROM job_workers w JOIN engine_versions e ON e.id = w.engine_version_id
                 WHERE $1 OR (w.stopped_at IS NULL AND w.last_seen > now() - interval '1 hour')
                 ORDER BY w.id DESC",
                &[&all],
            )?
            .iter()
            .map(|r| WorkerRecord {
                id: r.get(0),
                name: r.get(1),
                pid: r.get(2),
                engine_version: r.get(3),
                threads: r.get(4),
                started_at: r.get(5),
                seen_s_ago: r.get(6),
                stopped_at: r.get(7),
                jobs_done: r.get(8),
                fights_done: r.get(9),
                running: r.get(10),
            })
            .collect())
    }

    /// Workers of an engine version that are running and sent a heartbeat in the last
    /// `within_s` seconds, and their threads.
    pub fn live_workers(
        &mut self,
        engine_version_id: i32,
        within_s: f64,
    ) -> Result<(i64, i64), Error> {
        let row = self.client.query_one(
            "SELECT count(*), COALESCE(sum(threads), 0)::bigint FROM job_workers
             WHERE engine_version_id = $1 AND stopped_at IS NULL
               AND last_seen > now() - make_interval(secs => $2)",
            &[&engine_version_id, &within_s],
        )?;
        Ok((row.get(0), row.get(1)))
    }

    /// Claims up to `limit` jobs for a worker of engine version `engine_version_id`: pending
    /// jobs, and running jobs whose lease expired (another worker was lost), highest priority
    /// then oldest first, each with a lease of `lease_s` seconds. `like`: only jobs of this
    /// AI mode and data version (so they run in one batch). Running jobs whose lease expired
    /// on their last allowed attempt are marked failed first.
    ///
    /// Concurrent claims never return the same job (`FOR UPDATE SKIP LOCKED`).
    pub fn claim_jobs(
        &mut self,
        worker_id: i64,
        engine_version_id: i32,
        limit: i64,
        like: Option<(&str, i32)>,
        lease_s: f64,
    ) -> Result<Vec<ClaimedJob>, Error> {
        let mut tx = self.client.transaction()?;
        tx.execute(
            "WITH lost AS (
                 SELECT id FROM jobs WHERE state = 'running' AND lease_expires < now()
                     AND attempts >= max_attempts
                 FOR UPDATE SKIP LOCKED)
             UPDATE jobs j SET state = 'failed', finished_at = now(), lease_expires = NULL,
                 error = 'lease expired on each of its ' || j.attempts || ' attempts (workers lost)'
             FROM lost WHERE j.id = lost.id",
            &[],
        )?;
        let (mode, data) = like.unzip();
        let sql = format!(
            "WITH c AS (
                 SELECT id FROM jobs
                 WHERE engine_version_id = $2 AND kind = 'pairs'
                   AND (state = 'pending' OR (state = 'running' AND lease_expires < now()))
                   AND ($4::text IS NULL OR ai_mode = $4)
                   AND ($5::integer IS NULL OR data_version_id = $5)
                 ORDER BY priority DESC, id LIMIT $3
                 FOR UPDATE SKIP LOCKED)
             UPDATE jobs j SET state = 'running', worker_id = $1, attempts = j.attempts + 1,
                 lease_expires = now() + make_interval(secs => $6), started_at = now()
             FROM c WHERE j.id = c.id
             RETURNING {CLAIMED_COLUMNS}"
        );
        let mut jobs: Vec<ClaimedJob> = tx
            .query(
                &sql,
                &[
                    &worker_id,
                    &engine_version_id,
                    &limit,
                    &mode,
                    &data,
                    &lease_s,
                ],
            )?
            .iter()
            .map(claimed)
            .collect();
        tx.commit()?;
        jobs.sort_by_key(|j| j.lease.job_id);
        Ok(jobs)
    }

    /// Pending jobs of engine versions other than `engine_version_id`, per version: what a
    /// worker of that build refuses (key, description, jobs).
    pub fn refused_jobs(
        &mut self,
        engine_version_id: i32,
    ) -> Result<Vec<(String, String, i64)>, Error> {
        Ok(self
            .client
            .query(
                "SELECT e.key, e.description, count(*) FROM jobs j
                 JOIN engine_versions e ON e.id = j.engine_version_id
                 WHERE j.state = 'pending' AND j.engine_version_id <> $1
                 GROUP BY e.key, e.description ORDER BY e.key",
                &[&engine_version_id],
            )?
            .iter()
            .map(|r| (r.get(0), r.get(1), r.get(2)))
            .collect())
    }

    /// Stores a job's result and marks it done, if `lease` still holds it. Returns `false`
    /// (and stores nothing) when the lease was lost: the job expired and was claimed again,
    /// or was cancelled.
    pub fn complete_job(&mut self, lease: &Lease, fights: &[FightRow]) -> Result<bool, Error> {
        let result = serde_json::to_value(fights)
            .map_err(|e| Error::Invalid(format!("job {}: {e}", lease.job_id)))?;
        let mut tx = self.client.transaction()?;
        let n = tx.execute(
            "UPDATE jobs SET state = 'done', result = $4, finished_at = now(), lease_expires = NULL
             WHERE id = $1 AND worker_id = $2 AND attempts = $3 AND state = 'running'",
            &[&lease.job_id, &lease.worker_id, &lease.attempt, &result],
        )?;
        if n == 1 {
            tx.execute("SELECT pg_notify($1, '')", &[&DONE_CHANNEL])?;
            let count = i64::try_from(fights.len()).unwrap_or(i64::MAX);
            tx.execute(
                "UPDATE job_workers SET jobs_done = jobs_done + 1, fights_done = fights_done + $2
                 WHERE id = $1",
                &[&lease.worker_id, &count],
            )?;
        }
        tx.commit()?;
        Ok(n == 1)
    }

    /// Marks a job failed (not retried: fights are deterministic), if `lease` still holds it.
    pub fn fail_job(&mut self, lease: &Lease, error: &str) -> Result<bool, Error> {
        let mut tx = self.client.transaction()?;
        let n = tx.execute(
            "UPDATE jobs SET state = 'failed', error = $4, finished_at = now(), lease_expires = NULL
             WHERE id = $1 AND worker_id = $2 AND attempts = $3 AND state = 'running'",
            &[&lease.job_id, &lease.worker_id, &lease.attempt, &error],
        )?;
        tx.execute("SELECT pg_notify($1, '')", &[&DONE_CHANNEL])?;
        tx.commit()?;
        Ok(n == 1)
    }

    /// Gives a job back to the queue (a worker stopping), if `lease` still holds it; the
    /// claim does not count as an attempt.
    pub fn release_job(&mut self, lease: &Lease) -> Result<bool, Error> {
        let mut tx = self.client.transaction()?;
        let n = tx.execute(
            "UPDATE jobs SET state = 'pending', attempts = attempts - 1, worker_id = NULL,
                 lease_expires = NULL, started_at = NULL
             WHERE id = $1 AND worker_id = $2 AND attempts = $3 AND state = 'running'",
            &[&lease.job_id, &lease.worker_id, &lease.attempt],
        )?;
        tx.execute("SELECT pg_notify($1, '')", &[&JOBS_CHANNEL])?;
        tx.commit()?;
        Ok(n == 1)
    }

    // ---- game data for workers ----

    /// Stores the `data/get-all` bytes of a data version (their SHA-256 must be its
    /// `data_sha256`), for workers on other machines. Idempotent.
    pub fn put_data_blob(&mut self, data_version_id: i32, bytes: &[u8]) -> Result<(), Error> {
        let (version, stored) = self.data_version(data_version_id)?;
        if stored.is_some() {
            return Ok(());
        }
        let hash = sha256_hex(bytes);
        if hash != version.data_sha256 {
            return Err(Error::Invalid(format!(
                "data version {}: the bytes given hash to {hash}",
                version.key()
            )));
        }
        let size =
            i32::try_from(bytes.len()).map_err(|_| Error::Invalid("game data too large".into()))?;
        let mut tx = self.client.transaction()?;
        tx.execute(
            "INSERT INTO blobs (hash, size, content) VALUES ($1, $2, $3)
             ON CONFLICT (hash) DO NOTHING",
            &[&hash, &size, &bytes],
        )?;
        tx.execute(
            "UPDATE data_versions SET blob_hash = $2 WHERE id = $1",
            &[&data_version_id, &hash],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// A data version by row id, and the hash of its stored `data/get-all` blob if any.
    pub fn data_version(&mut self, id: i32) -> Result<(DataVersion, Option<String>), Error> {
        let row = self
            .client
            .query_opt(
                "SELECT master_version, data_sha256, fetched_at, blob_hash FROM data_versions
                 WHERE id = $1",
                &[&id],
            )?
            .ok_or_else(|| Error::NotFound(format!("data version #{id}")))?;
        Ok((
            DataVersion {
                master_version: row.get(0),
                data_sha256: row.get(1),
                fetched_at: row.get(2),
            },
            row.get(3),
        ))
    }

    /// A blob's bytes, checked against its hash.
    pub fn blob(&mut self, hash: &str) -> Result<Vec<u8>, Error> {
        let row = self
            .client
            .query_opt("SELECT content FROM blobs WHERE hash = $1", &[&hash])?
            .ok_or_else(|| Error::NotFound(format!("blob {hash}")))?;
        let bytes: Vec<u8> = row.get(0);
        if sha256_hex(&bytes) != hash {
            return Err(Error::Invalid(format!(
                "blob {hash}: content does not match"
            )));
        }
        Ok(bytes)
    }
}
