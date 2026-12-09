//! Loadout runs in the ledger (migration `0003_loadout`): content-addressed loadouts, runs
//! with their resumable state, the elite archive and every evaluation.

use lab_ledger::Ledger;
use postgres::GenericClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Error;
use crate::eval::Score;
use crate::loadout::Loadout;

/// What a run is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunKind {
    /// A MAP-Elites search.
    Search,
    /// A counter-pick matrix.
    Counter,
    /// A pool test of a planned change (`lab plan test`; migration 5).
    Validate,
}

impl RunKind {
    /// Its name in the ledger.
    pub fn as_str(self) -> &'static str {
        match self {
            RunKind::Search => "search",
            RunKind::Counter => "counter",
            RunKind::Validate => "validate",
        }
    }
}

/// A run to create.
#[derive(Clone, Debug, PartialEq)]
pub struct NewRun {
    /// Kind.
    pub kind: RunKind,
    /// The AI driving both sides.
    pub ai_id: i64,
    /// The opponent pool's suite.
    pub suite_id: i32,
    /// Level of the loadouts.
    pub level: u16,
    /// Data version id.
    pub data_version_id: i32,
    /// Engine version id.
    pub engine_version_id: i32,
    /// Parameters.
    pub params: Value,
}

/// A stored run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    /// Id.
    pub id: i64,
    /// `search` or `counter`.
    pub kind: String,
    /// AI id.
    pub ai_id: i64,
    /// AI name (or hash prefix).
    pub ai: String,
    /// Suite id.
    pub suite_id: i32,
    /// Suite name.
    pub suite: String,
    /// Level.
    pub level: i16,
    /// Data version id.
    pub data_version_id: i32,
    /// Data version key.
    pub data_version: String,
    /// Engine version id.
    pub engine_version_id: i32,
    /// Engine version key.
    pub engine_version: String,
    /// Parameters.
    pub params: Value,
    /// Resumable state.
    pub state: Value,
    /// `running`, `done`, `cancelled` or `failed`.
    pub status: String,
    /// Final summary.
    pub summary: Option<Value>,
    /// Start time.
    pub started_at: String,
    /// End time.
    pub finished_at: Option<String>,
}

/// An archive cell.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EliteRow {
    /// Cell key.
    pub cell: String,
    /// The elite.
    pub loadout: Loadout,
    /// Its descriptor.
    pub descriptor: Value,
    /// Points accumulated.
    pub points: f64,
    /// Pairs accumulated.
    pub pairs: i32,
    /// The accumulated score in full.
    pub score: Score,
    /// Generation it entered the cell.
    pub generation: i32,
}

/// An evaluation to store.
#[derive(Clone, Debug, PartialEq)]
pub struct ScoreRow {
    /// Generation (search), seed half (counter), -1 for confirmations.
    pub generation: i32,
    /// The loadout scored.
    pub loadout: Loadout,
    /// The opponent (`None`: the whole sample).
    pub opponent: Option<String>,
    /// Its score.
    pub score: Score,
}

const RUN_SELECT: &str = "SELECT r.id, r.kind, r.ai_id, \
     COALESCE((SELECT min(n.name) FROM ai_names n WHERE n.ai_id = r.ai_id), left(a.hash, 12)), \
     r.suite_id, s.name, r.level, r.data_version_id, d.key, r.engine_version_id, e.key, \
     r.params, r.state, r.status, r.summary, r.started_at::text, r.finished_at::text \
     FROM loadout_runs r JOIN ais a ON a.id = r.ai_id JOIN suites s ON s.id = r.suite_id \
     JOIN data_versions d ON d.id = r.data_version_id \
     JOIN engine_versions e ON e.id = r.engine_version_id";

fn run_record(row: &postgres::Row) -> RunRecord {
    RunRecord {
        id: row.get(0),
        kind: row.get(1),
        ai_id: row.get(2),
        ai: row.get(3),
        suite_id: row.get(4),
        suite: row.get(5),
        level: row.get(6),
        data_version_id: row.get(7),
        data_version: row.get(8),
        engine_version_id: row.get(9),
        engine_version: row.get(10),
        params: row.get(11),
        state: row.get(12),
        status: row.get(13),
        summary: row.get(14),
        started_at: row.get(15),
        finished_at: row.get(16),
    }
}

fn db(e: postgres::Error) -> Error {
    Error::Ledger(lab_ledger::Error::Postgres(e))
}

/// Stores a loadout (idempotent) and returns its id.
pub fn put_loadout(client: &mut impl GenericClient, l: &Loadout) -> Result<i64, Error> {
    let hash = l.hash();
    let level = i16::try_from(l.level).unwrap_or(i16::MAX);
    let content = l.to_json();
    let row = client
        .query_one(
            "INSERT INTO loadouts (hash, level, content) VALUES ($1, $2, $3)
             ON CONFLICT (hash) DO UPDATE SET hash = EXCLUDED.hash RETURNING id",
            &[&hash, &level, &content],
        )
        .map_err(db)?;
    Ok(row.get(0))
}

/// A stored loadout.
pub fn loadout(ledger: &mut Ledger, id: i64) -> Result<Loadout, Error> {
    let row = ledger
        .client()
        .query_opt("SELECT content FROM loadouts WHERE id = $1", &[&id])
        .map_err(db)?
        .ok_or_else(|| Error::Ledger(lab_ledger::Error::NotFound(format!("loadout #{id}"))))?;
    serde_json::from_value(row.get(0)).map_err(|e| Error::Loadout(e.to_string()))
}

/// Creates a run.
pub fn create_run(ledger: &mut Ledger, run: &NewRun) -> Result<i64, Error> {
    let level = i16::try_from(run.level).unwrap_or(i16::MAX);
    let row = ledger
        .client()
        .query_one(
            "INSERT INTO loadout_runs (kind, ai_id, suite_id, level, data_version_id,
                 engine_version_id, params)
             VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
            &[
                &run.kind.as_str(),
                &run.ai_id,
                &run.suite_id,
                &level,
                &run.data_version_id,
                &run.engine_version_id,
                &run.params,
            ],
        )
        .map_err(db)?;
    Ok(row.get(0))
}

/// A run by id.
pub fn run(ledger: &mut Ledger, id: i64) -> Result<RunRecord, Error> {
    ledger
        .client()
        .query_opt(&format!("{RUN_SELECT} WHERE r.id = $1"), &[&id])
        .map_err(db)?
        .map(|r| run_record(&r))
        .ok_or_else(|| Error::Ledger(lab_ledger::Error::NotFound(format!("loadout run #{id}"))))
}

/// Recent runs, newest first.
pub fn runs(ledger: &mut Ledger, limit: i64) -> Result<Vec<RunRecord>, Error> {
    Ok(ledger
        .client()
        .query(
            &format!("{RUN_SELECT} ORDER BY r.id DESC LIMIT $1"),
            &[&limit],
        )
        .map_err(db)?
        .iter()
        .map(run_record)
        .collect())
}

/// Stores a generation in one transaction: the run's new state, the changed archive cells
/// and the evaluations.
pub fn save_generation(
    ledger: &mut Ledger,
    run_id: i64,
    state: &Value,
    elites: &[EliteRow],
    scores: &[ScoreRow],
) -> Result<(), Error> {
    let mut tx = ledger.client().transaction().map_err(db)?;
    for e in elites {
        let id = put_loadout(&mut tx, &e.loadout)?;
        tx.execute(
            "INSERT INTO loadout_elites (run_id, cell, loadout_id, descriptor, points, pairs,
                 score, generation)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (run_id, cell) DO UPDATE SET loadout_id = EXCLUDED.loadout_id,
                 descriptor = EXCLUDED.descriptor, points = EXCLUDED.points,
                 pairs = EXCLUDED.pairs, score = EXCLUDED.score,
                 generation = EXCLUDED.generation, updated_at = now()",
            &[
                &run_id,
                &e.cell,
                &id,
                &e.descriptor,
                &e.points,
                &e.pairs,
                &serde_json::to_value(e.score).unwrap_or(Value::Null),
                &e.generation,
            ],
        )
        .map_err(db)?;
    }
    let stmt = tx
        .prepare(
            "INSERT INTO loadout_scores (run_id, generation, loadout_id, opponent, pairs, points,
                 wins, draws, losses)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .map_err(db)?;
    for s in scores {
        let id = put_loadout(&mut tx, &s.loadout)?;
        let n = |x: u64| i32::try_from(x).unwrap_or(i32::MAX);
        tx.execute(
            &stmt,
            &[
                &run_id,
                &s.generation,
                &id,
                &s.opponent,
                &n(s.score.pairs()),
                &s.score.points(),
                &n(s.score.wins),
                &n(s.score.draws),
                &n(s.score.losses),
            ],
        )
        .map_err(db)?;
    }
    tx.execute(
        "UPDATE loadout_runs SET state = $2, updated_at = now() WHERE id = $1",
        &[&run_id, state],
    )
    .map_err(db)?;
    tx.commit().map_err(db)?;
    Ok(())
}

/// The archive of a search, best first.
pub fn elites(ledger: &mut Ledger, run_id: i64) -> Result<Vec<EliteRow>, Error> {
    let rows = ledger
        .client()
        .query(
            "SELECT e.cell, l.content, e.descriptor, e.points, e.pairs, e.generation, e.score
             FROM loadout_elites e JOIN loadouts l ON l.id = e.loadout_id
             WHERE e.run_id = $1
             ORDER BY e.points / GREATEST(2 * e.pairs, 1) DESC, e.cell",
            &[&run_id],
        )
        .map_err(db)?;
    rows.iter()
        .map(|r| {
            Ok(EliteRow {
                cell: r.get(0),
                loadout: serde_json::from_value(r.get(1))
                    .map_err(|e| Error::Loadout(e.to_string()))?,
                descriptor: r.get(2),
                points: r.get(3),
                pairs: r.get(4),
                generation: r.get(5),
                score: serde_json::from_value(r.get(6))
                    .map_err(|e| Error::Loadout(e.to_string()))?,
            })
        })
        .collect()
}

/// Ends a run.
pub fn finish_run(
    ledger: &mut Ledger,
    run_id: i64,
    status: &str,
    summary: &Value,
) -> Result<(), Error> {
    ledger
        .client()
        .execute(
            "UPDATE loadout_runs SET status = $2, summary = $3, finished_at = now(),
                 updated_at = now() WHERE id = $1",
            &[&run_id, &status, summary],
        )
        .map_err(db)?;
    Ok(())
}

/// Marks a run as running again (resumed).
pub fn reopen_run(ledger: &mut Ledger, run_id: i64) -> Result<(), Error> {
    ledger
        .client()
        .execute(
            "UPDATE loadout_runs SET status = 'running', finished_at = NULL, updated_at = now()
             WHERE id = $1",
            &[&run_id],
        )
        .map_err(db)?;
    Ok(())
}
