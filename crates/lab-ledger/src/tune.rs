//! Tuning runs (`lab-tune`): runs, completed iterations and their candidates (migration 2).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Ledger};

/// State of a tuning run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TuneStatus {
    /// Iterations are being played (or were interrupted by a crash).
    Running,
    /// The loop is done; the confirmation match is pending or was interrupted.
    Tuned,
    /// The confirmation match is done.
    Confirmed,
    /// Cancelled by the user (resumable).
    Cancelled,
    /// Stopped by an error (resumable once the cause is fixed).
    Failed,
}

impl TuneStatus {
    /// Its database name.
    pub fn as_str(self) -> &'static str {
        match self {
            TuneStatus::Running => "running",
            TuneStatus::Tuned => "tuned",
            TuneStatus::Confirmed => "confirmed",
            TuneStatus::Cancelled => "cancelled",
            TuneStatus::Failed => "failed",
        }
    }

    /// From its database name.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "running" => TuneStatus::Running,
            "tuned" => TuneStatus::Tuned,
            "confirmed" => TuneStatus::Confirmed,
            "cancelled" => TuneStatus::Cancelled,
            "failed" => TuneStatus::Failed,
            _ => return None,
        })
    }
}

/// A tuning run to create.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewTuneRun {
    /// The AI tuned (its original bundle).
    pub ai_id: i64,
    /// The suite evaluations are played on.
    pub suite_id: i32,
    /// `spsa` or `cem`.
    pub method: String,
    /// Parameter specifications.
    pub params: Value,
    /// Hyper-parameters and settings.
    pub config: Value,
    /// Opponents (empty: self-play).
    pub opponents: Vec<i64>,
    /// Data version row.
    pub data_version_id: i32,
    /// Engine version row.
    pub engine_version_id: i32,
    /// AI mode.
    pub ai_mode: String,
}

/// A tuning run of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TuneRunRecord {
    /// Row id.
    pub id: i64,
    /// The AI tuned.
    pub ai_id: i64,
    /// Its label.
    pub ai_label: String,
    /// The suite.
    pub suite_id: i32,
    /// Suite name.
    pub suite: String,
    /// `spsa` or `cem`.
    pub method: String,
    /// Parameter specifications.
    pub params: Value,
    /// Hyper-parameters and settings.
    pub config: Value,
    /// Opponents (empty: self-play).
    pub opponents: Vec<i64>,
    /// Data version key.
    pub data_version: String,
    /// Engine version key.
    pub engine_version: String,
    /// AI mode.
    pub ai_mode: String,
    /// Status.
    pub status: TuneStatus,
    /// The tuned bundle.
    pub tuned_ai_id: Option<i64>,
    /// The tuned values.
    pub tuned: Option<Value>,
    /// The confirmation match.
    pub confirm_match_id: Option<i64>,
    /// The confirmation verdict.
    pub verdict: Option<String>,
    /// Last error.
    pub error: Option<String>,
    /// Iterations completed.
    pub iterations: i64,
    /// Fights played by the completed iterations.
    pub fights: i64,
    /// Creation time.
    pub created_at: String,
    /// Last update.
    pub updated_at: String,
}

/// A completed iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TuneIteration {
    /// Iteration number (from 0).
    pub iteration: i32,
    /// First suite pair its evaluations played.
    pub first_pair: i32,
    /// Optimiser state after it.
    pub state: Value,
    /// Fights played.
    pub fights: i32,
    /// Summary (gradient, scores…).
    pub summary: Value,
}

/// A candidate of an iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TuneCandidate {
    /// Index in the iteration.
    pub idx: i32,
    /// `plus`, `minus`, `sample-3`…
    pub label: String,
    /// Its bundle.
    pub ai_id: i64,
    /// Normalised point.
    pub point: Value,
    /// Parameter values written into the bundle.
    pub values: Value,
    /// Matches it played.
    pub match_ids: Vec<i64>,
    /// Pairs played (over all its matches).
    pub pairs: i32,
    /// Its score (mean points per fight over its matches).
    pub score: f64,
}

const RUN_SELECT: &str = "SELECT r.id, r.ai_id, \
     COALESCE((SELECT min(n.name) FROM ai_names n WHERE n.ai_id = r.ai_id), left(a.hash, 12)), \
     r.suite_id, s.name, r.method, r.params, r.config, r.opponents, d.key, e.key, r.ai_mode, \
     r.status, r.tuned_ai_id, r.tuned, r.confirm_match_id, r.verdict, r.error, \
     (SELECT count(*) FROM tune_iterations i WHERE i.run_id = r.id), \
     COALESCE((SELECT sum(i.fights) FROM tune_iterations i WHERE i.run_id = r.id), 0)::bigint, \
     r.created_at::text, r.updated_at::text \
     FROM tune_runs r JOIN ais a ON a.id = r.ai_id JOIN suites s ON s.id = r.suite_id \
     JOIN data_versions d ON d.id = r.data_version_id \
     JOIN engine_versions e ON e.id = r.engine_version_id";

fn run_record(row: &postgres::Row) -> TuneRunRecord {
    let status: String = row.get(12);
    TuneRunRecord {
        id: row.get(0),
        ai_id: row.get(1),
        ai_label: row.get(2),
        suite_id: row.get(3),
        suite: row.get(4),
        method: row.get(5),
        params: row.get(6),
        config: row.get(7),
        opponents: row.get(8),
        data_version: row.get(9),
        engine_version: row.get(10),
        ai_mode: row.get(11),
        status: TuneStatus::parse(&status).unwrap_or(TuneStatus::Failed),
        tuned_ai_id: row.get(13),
        tuned: row.get(14),
        confirm_match_id: row.get(15),
        verdict: row.get(16),
        error: row.get(17),
        iterations: row.get(18),
        fights: row.get(19),
        created_at: row.get(20),
        updated_at: row.get(21),
    }
}

impl Ledger {
    /// Creates a running tuning run.
    pub fn create_tune_run(&mut self, run: &NewTuneRun) -> Result<i64, Error> {
        Ok(self
            .client()
            .query_one(
                "INSERT INTO tune_runs (ai_id, suite_id, method, params, config, opponents,
                     data_version_id, engine_version_id, ai_mode)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
                &[
                    &run.ai_id,
                    &run.suite_id,
                    &run.method,
                    &run.params,
                    &run.config,
                    &run.opponents,
                    &run.data_version_id,
                    &run.engine_version_id,
                    &run.ai_mode,
                ],
            )?
            .get(0))
    }

    /// A tuning run.
    pub fn tune_run(&mut self, id: i64) -> Result<TuneRunRecord, Error> {
        let row = self
            .client()
            .query_opt(&format!("{RUN_SELECT} WHERE r.id = $1"), &[&id])?
            .ok_or_else(|| Error::NotFound(format!("tuning run #{id}")))?;
        Ok(run_record(&row))
    }

    /// Tuning runs, newest first: all, or those of AI `ai`.
    pub fn tune_runs(&mut self, ai: Option<i64>, limit: i64) -> Result<Vec<TuneRunRecord>, Error> {
        let rows = self.client().query(
            &format!(
                "{RUN_SELECT} WHERE ($1::bigint IS NULL OR r.ai_id = $1) ORDER BY r.id DESC LIMIT $2"
            ),
            &[&ai, &limit],
        )?;
        Ok(rows.iter().map(run_record).collect())
    }

    /// Sets a run's status (and its last error, cleared when `None`).
    pub fn set_tune_status(
        &mut self,
        id: i64,
        status: TuneStatus,
        error: Option<&str>,
    ) -> Result<(), Error> {
        self.client().execute(
            "UPDATE tune_runs SET status = $2, error = $3, updated_at = now() WHERE id = $1",
            &[&id, &status.as_str(), &error],
        )?;
        Ok(())
    }

    /// Records the tuned bundle and values (status `tuned`).
    pub fn set_tuned(&mut self, id: i64, tuned_ai_id: i64, tuned: &Value) -> Result<(), Error> {
        self.client().execute(
            "UPDATE tune_runs SET tuned_ai_id = $2, tuned = $3, status = 'tuned', error = NULL,
                 updated_at = now() WHERE id = $1",
            &[&id, &tuned_ai_id, tuned],
        )?;
        Ok(())
    }

    /// Records the confirmation match and its verdict (status `confirmed`).
    pub fn set_confirmed(
        &mut self,
        id: i64,
        match_id: i64,
        verdict: Option<&str>,
    ) -> Result<(), Error> {
        self.client().execute(
            "UPDATE tune_runs SET confirm_match_id = $2, verdict = $3, status = 'confirmed',
                 error = NULL, updated_at = now() WHERE id = $1",
            &[&id, &match_id, &verdict],
        )?;
        Ok(())
    }

    /// Stores a completed iteration and its candidates, in one transaction.
    pub fn add_tune_iteration(
        &mut self,
        run_id: i64,
        iteration: &TuneIteration,
        candidates: &[TuneCandidate],
    ) -> Result<(), Error> {
        let mut tx = self.client().transaction()?;
        tx.execute(
            "INSERT INTO tune_iterations (run_id, iteration, first_pair, state, fights, summary)
             VALUES ($1, $2, $3, $4, $5, $6)",
            &[
                &run_id,
                &iteration.iteration,
                &iteration.first_pair,
                &iteration.state,
                &iteration.fights,
                &iteration.summary,
            ],
        )?;
        for c in candidates {
            tx.execute(
                "INSERT INTO tune_candidates (run_id, iteration, idx, label, ai_id, point,
                     \"values\", match_ids, pairs, score)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                &[
                    &run_id,
                    &iteration.iteration,
                    &c.idx,
                    &c.label,
                    &c.ai_id,
                    &c.point,
                    &c.values,
                    &c.match_ids,
                    &c.pairs,
                    &c.score,
                ],
            )?;
        }
        tx.execute(
            "UPDATE tune_runs SET updated_at = now() WHERE id = $1",
            &[&run_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// The completed iterations of a run, in order.
    pub fn tune_iterations(&mut self, run_id: i64) -> Result<Vec<TuneIteration>, Error> {
        Ok(self
            .client()
            .query(
                "SELECT iteration, first_pair, state, fights, summary FROM tune_iterations
                 WHERE run_id = $1 ORDER BY iteration",
                &[&run_id],
            )?
            .iter()
            .map(|r| TuneIteration {
                iteration: r.get(0),
                first_pair: r.get(1),
                state: r.get(2),
                fights: r.get(3),
                summary: r.get(4),
            })
            .collect())
    }

    /// The candidates of an iteration, in order.
    pub fn tune_candidates(
        &mut self,
        run_id: i64,
        iteration: i32,
    ) -> Result<Vec<TuneCandidate>, Error> {
        Ok(self
            .client()
            .query(
                "SELECT idx, label, ai_id, point, \"values\", match_ids, pairs, score
                 FROM tune_candidates WHERE run_id = $1 AND iteration = $2 ORDER BY idx",
                &[&run_id, &iteration],
            )?
            .iter()
            .map(|r| TuneCandidate {
                idx: r.get(0),
                label: r.get(1),
                ai_id: r.get(2),
                point: r.get(3),
                values: r.get(4),
                match_ids: r.get(5),
                pairs: r.get(6),
                score: r.get(7),
            })
            .collect())
    }

    /// Every folder AIs were added from (`lab ai add`) under a current name: exports refuse
    /// to write into them.
    pub fn ai_source_paths(&mut self) -> Result<Vec<String>, Error> {
        Ok(self
            .client()
            .query(
                "SELECT DISTINCT source_path FROM ai_names WHERE source_path IS NOT NULL",
                &[],
            )?
            .iter()
            .map(|r| r.get(0))
            .collect())
    }
}
