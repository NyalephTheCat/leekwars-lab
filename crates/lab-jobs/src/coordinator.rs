//! The coordinator side: an arena's rounds played by workers through the ledger's queue.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use lab_arena::{GameData, PairsRequest, RemotePairs};
use lab_ledger::jobs::DONE_CHANNEL;
use lab_ledger::{FightRow, JobFilter, JobState, Ledger, NewJob};

use crate::Error;

/// How a coordinator splits and queues work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DistributedOptions {
    /// Pairs per job (two fights each).
    pub job_pairs: u32,
    /// Queue the next round while the current one plays, so workers never wait for the
    /// coordinator between rounds (pairs past the deciding one are discarded either way).
    pub lookahead: bool,
    /// Priority of the jobs (higher first).
    pub priority: i32,
    /// Claims allowed per job before it fails (leases expiring).
    pub max_attempts: i32,
    /// Longest wait between two looks at the queue (a job finishing wakes the coordinator
    /// at once).
    pub poll: Duration,
}

impl Default for DistributedOptions {
    fn default() -> Self {
        DistributedOptions {
            job_pairs: 4,
            lookahead: true,
            priority: 0,
            max_attempts: 3,
            poll: Duration::from_millis(500),
        }
    }
}

/// Where the pairs a match waits for stand (reported about once a second while waiting).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitStatus {
    /// The match.
    pub match_id: i64,
    /// Pairs of the current request done.
    pub pairs_done: u32,
    /// Pairs of the current request.
    pub pairs: u32,
    /// Its jobs not claimed yet.
    pub pending: usize,
    /// Its jobs being played.
    pub running: usize,
    /// Live workers of this engine version (heartbeat in the last two minutes).
    pub workers: i64,
    /// Their threads.
    pub threads: i64,
    /// Since the request started.
    pub waited: Duration,
}

/// The callback of [`Distributed::on_wait`].
type WaitFn = dyn FnMut(&WaitStatus);

/// One queued job of a match.
#[derive(Clone, Debug)]
struct Chunk {
    id: i64,
    pairs: u32,
    state: JobState,
    rows: Option<Vec<FightRow>>,
}

/// Plays an arena's pairs through the ledger's job queue (install with
/// [`Arena::set_remote`](lab_arena::Arena::set_remote)).
pub struct Distributed {
    options: DistributedOptions,
    data: Vec<u8>,
    uploaded: BTreeSet<i32>,
    listening: bool,
    /// Jobs by (match, first pair).
    chunks: BTreeMap<(i64, u32), Chunk>,
    on_wait: Option<Box<WaitFn>>,
}

impl std::fmt::Debug for Distributed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Distributed")
            .field("options", &self.options)
            .field("chunks", &self.chunks.len())
            .finish_non_exhaustive()
    }
}

impl Distributed {
    /// A coordinator for matches played with `data` (its bytes are uploaded to the ledger for
    /// the workers, once).
    pub fn new(data: &GameData, options: DistributedOptions) -> Result<Self, Error> {
        if options.job_pairs == 0 || options.max_attempts <= 0 {
            return Err(Error::Invalid(format!("invalid options {options:?}")));
        }
        Ok(Distributed {
            options,
            data: crate::data::data_bytes(data)?,
            uploaded: BTreeSet::new(),
            listening: false,
            chunks: BTreeMap::new(),
            on_wait: None,
        })
    }

    /// Called about once a second while waiting for workers.
    pub fn on_wait(&mut self, f: impl FnMut(&WaitStatus) + 'static) {
        self.on_wait = Some(Box::new(f));
    }

    /// The job holding pair `p` of a match, if queued: its first pair.
    fn chunk_of(&self, match_id: i64, p: u32) -> Option<u32> {
        let (&(m, first), c) = self.chunks.range(..=(match_id, p)).next_back()?;
        (m == match_id && p < first + c.pairs).then_some(first)
    }

    /// Queues jobs for the pairs of `lo .. hi` not queued yet.
    fn cover(
        &mut self,
        ledger: &mut Ledger,
        req: &PairsRequest<'_>,
        lo: u32,
        hi: u32,
    ) -> Result<(), Error> {
        let mut new = Vec::new();
        let mut p = lo;
        while p < hi {
            if let Some(first) = self.chunk_of(req.match_id, p) {
                p = first + self.chunks[&(req.match_id, first)].pairs;
                continue;
            }
            let next_queued = self
                .chunks
                .range((req.match_id, p)..(req.match_id, u32::MAX))
                .next()
                .map_or(u32::MAX, |(&(_, f), _)| f);
            let end = (p + self.options.job_pairs).min(hi).min(next_queued);
            new.push((p, end - p));
            p = end;
        }
        if new.is_empty() {
            return Ok(());
        }
        let jobs: Vec<NewJob> = new
            .iter()
            .map(|&(first, pairs)| -> Result<NewJob, Error> {
                Ok(NewJob {
                    match_id: Some(req.match_id),
                    ai_a: req.a.record.id,
                    ai_b: req.b.record.id,
                    suite_id: req.suite_id,
                    first_pair: i32::try_from(first)
                        .map_err(|_| Error::Invalid(format!("pair {first} out of range")))?,
                    pairs: i32::try_from(pairs).unwrap_or(i32::MAX),
                    ai_mode: req.mode.name().to_owned(),
                    data_version_id: req.data_version_id,
                    engine_version_id: req.engine_version_id,
                    priority: self.options.priority,
                    max_attempts: self.options.max_attempts,
                })
            })
            .collect::<Result<_, _>>()?;
        let ids = ledger.enqueue_jobs(&jobs)?;
        for ((first, pairs), id) in new.into_iter().zip(ids) {
            self.chunks.insert(
                (req.match_id, first),
                Chunk {
                    id,
                    pairs,
                    state: JobState::Pending,
                    rows: None,
                },
            );
        }
        Ok(())
    }

    fn upload(&mut self, ledger: &mut Ledger, data_version_id: i32) -> Result<(), Error> {
        if self.uploaded.contains(&data_version_id) {
            return Ok(());
        }
        ledger.put_data_blob(data_version_id, &self.data)?;
        self.uploaded.insert(data_version_id);
        Ok(())
    }

    /// The first pairs of the jobs holding `lo .. hi` (all queued).
    fn chunks_in(&self, match_id: i64, lo: u32, hi: u32) -> Vec<u32> {
        let mut out = Vec::new();
        let mut p = lo;
        while p < hi {
            let Some(first) = self.chunk_of(match_id, p) else {
                break;
            };
            out.push(first);
            p = first + self.chunks[&(match_id, first)].pairs;
        }
        out
    }

    fn play(
        &mut self,
        ledger: &mut Ledger,
        req: &PairsRequest<'_>,
    ) -> Result<Vec<Option<[FightRow; 2]>>, Error> {
        self.upload(ledger, req.data_version_id)?;
        if !self.listening {
            ledger.listen(DONE_CHANNEL)?;
            self.listening = true;
        }
        let need = req.start + req.count;
        let ahead = if self.options.lookahead {
            need.saturating_add(req.count).min(req.end).max(need)
        } else {
            need
        };
        self.cover(ledger, req, req.start, ahead)?;
        let firsts = self.chunks_in(req.match_id, req.start, need);
        let started = Instant::now();
        let mut last_report = Instant::now();
        let mut cancelled = false;
        loop {
            let open: Vec<i64> = firsts
                .iter()
                .map(|f| &self.chunks[&(req.match_id, *f)])
                .filter(|c| !c.state.is_finished())
                .map(|c| c.id)
                .collect();
            if open.is_empty() {
                break;
            }
            let progress = ledger.job_progress(&open)?;
            let done: Vec<i64> = progress
                .iter()
                .filter(|p| p.state == JobState::Done)
                .map(|p| p.id)
                .collect();
            let mut results: BTreeMap<i64, Vec<FightRow>> = if done.is_empty() {
                BTreeMap::new()
            } else {
                ledger.job_results(&done)?.into_iter().collect()
            };
            let by_id: BTreeMap<i64, _> = progress.into_iter().map(|p| (p.id, p)).collect();
            for f in &firsts {
                let key = (req.match_id, *f);
                let Some(p) = by_id.get(&self.chunks[&key].id) else {
                    continue;
                };
                match p.state {
                    JobState::Done => {
                        let rows = results.remove(&p.id).ok_or_else(|| {
                            Error::Invalid(format!("job {}: done without a result", p.id))
                        })?;
                        check_rows(req, *f, p.pairs, &rows, p.id)?;
                        let c = self.chunks.get_mut(&key).expect("chunk listed above");
                        c.rows = Some(rows);
                        c.state = JobState::Done;
                    }
                    JobState::Failed => {
                        return Err(Error::Invalid(format!(
                            "job {} (pairs {}..{}) failed: {}",
                            p.id,
                            p.first_pair,
                            p.first_pair + p.pairs,
                            p.error.as_deref().unwrap_or("no reason given")
                        )));
                    }
                    JobState::Cancelled => {
                        cancelled = true;
                        if let Some(c) = self.chunks.get_mut(&key) {
                            c.state = JobState::Cancelled;
                        }
                    }
                    s => {
                        if let Some(c) = self.chunks.get_mut(&key) {
                            c.state = s;
                        }
                    }
                }
            }
            if cancelled || req.cancel.is_cancelled() {
                cancelled = true;
                ledger.cancel_jobs(&JobFilter {
                    match_id: Some(req.match_id),
                    ..JobFilter::default()
                })?;
                break;
            }
            if last_report.elapsed() >= Duration::from_secs(1) {
                last_report = Instant::now();
                self.report(ledger, req, &firsts, started.elapsed())?;
            }
            if by_id.values().all(|p| !p.state.is_finished()) {
                ledger.wait_notification(self.options.poll)?;
            }
        }
        // Pairs in order, up to the first one not played.
        let mut out = Vec::with_capacity(req.count as usize);
        let mut complete = true;
        for i in req.start..need {
            let pair = if complete {
                self.chunk_of(req.match_id, i).and_then(|first| {
                    let c = &self.chunks[&(req.match_id, first)];
                    let rows = c.rows.as_ref()?;
                    let k = 2 * (i - first) as usize;
                    Some([rows[k].clone(), rows[k + 1].clone()])
                })
            } else {
                None
            };
            complete = pair.is_some();
            out.push(pair);
        }
        if !cancelled && out.iter().any(Option::is_none) {
            return Err(Error::Invalid(format!(
                "match {}: pairs {}..{need} incomplete",
                req.match_id, req.start
            )));
        }
        // Results are now the arena's: keep only the jobs ahead.
        for f in firsts {
            if let Some(c) = self.chunks.get_mut(&(req.match_id, f)) {
                c.rows = None;
            }
        }
        Ok(out)
    }

    fn report(
        &mut self,
        ledger: &mut Ledger,
        req: &PairsRequest<'_>,
        firsts: &[u32],
        waited: Duration,
    ) -> Result<(), Error> {
        let Some(f) = self.on_wait.as_mut() else {
            return Ok(());
        };
        let (workers, threads) = ledger.live_workers(req.engine_version_id, 120.0)?;
        let mut status = WaitStatus {
            match_id: req.match_id,
            pairs_done: 0,
            pairs: req.count,
            pending: 0,
            running: 0,
            workers,
            threads,
            waited,
        };
        for first in firsts {
            let c = &self.chunks[&(req.match_id, *first)];
            match c.state {
                JobState::Done => status.pairs_done += c.pairs,
                JobState::Pending => status.pending += 1,
                JobState::Running => status.running += 1,
                _ => {}
            }
        }
        f(&status);
        Ok(())
    }
}

/// Checks that a job's rows are its pairs, in order, both fights each, A on side 1 first.
fn check_rows(
    req: &PairsRequest<'_>,
    first: u32,
    pairs: i32,
    rows: &[FightRow],
    job: i64,
) -> Result<(), Error> {
    let bad = |why: String| Error::Invalid(format!("job {job}: unexpected result: {why}"));
    if rows.len() != 2 * usize::try_from(pairs).unwrap_or(0) {
        return Err(bad(format!("{} rows for {pairs} pairs", rows.len())));
    }
    let (a, b) = (req.a.record.id, req.b.record.id);
    for (k, r) in rows.iter().enumerate() {
        let pair = i64::from(first) + (k / 2) as i64;
        let swapped = k % 2 == 1;
        let sides = if swapped { (b, a) } else { (a, b) };
        if i64::from(r.pair_index) != pair
            || r.swapped != swapped
            || (r.ai_side1, r.ai_side2) != sides
        {
            return Err(bad(format!(
                "row {k} is pair {} swapped={} ({} vs {})",
                r.pair_index, r.swapped, r.ai_side1, r.ai_side2
            )));
        }
    }
    Ok(())
}

impl RemotePairs for Distributed {
    fn play_pairs(
        &mut self,
        ledger: &mut Ledger,
        request: &PairsRequest<'_>,
    ) -> Result<Vec<Option<[FightRow; 2]>>, lab_arena::Error> {
        Ok(self.play(ledger, request)?)
    }

    fn finish_match(&mut self, ledger: &mut Ledger, match_id: i64) -> Result<(), lab_arena::Error> {
        ledger.cancel_jobs(&JobFilter {
            match_id: Some(match_id),
            ..JobFilter::default()
        })?;
        ledger.clear_job_results(match_id)?;
        let keys: Vec<(i64, u32)> = self
            .chunks
            .range((match_id, 0)..=(match_id, u32::MAX))
            .map(|(k, _)| *k)
            .collect();
        for k in keys {
            self.chunks.remove(&k);
        }
        Ok(())
    }
}
