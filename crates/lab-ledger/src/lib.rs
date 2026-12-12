//! The Leek Wars lab's results ledger (unofficial): a PostgreSQL database holding
//! content-addressed AI bundles, suites, matches, individual fight results and scorecards,
//! each result tagged with the game data version and the engine version that produced it.
//!
//! - [`Ledger`]: a synchronous client (the `postgres` crate; B-001) that applies the embedded
//!   migrations on connect;
//! - [`AiBundle`]: an AI frozen as its files, addressed by [`AiBundle::hash`];
//! - [`cluster`]: the user-level cluster of D-038 and throwaway clusters for tests;
//! - [`jobs`]: the queue of distributed fight jobs, their leases and workers (`lab-jobs`);
//! - [`git`] and [`lineage`]: AIs read from any revision of a git repository
//!   (`sprout@HEAD~3`, `git:<path>@<rev>`), registered repositories, regression gates and
//!   the accepted versions of an AI;
//! - **versions**: [`Ledger::fights`] refuses to return fights of several (data, engine)
//!   version pairs together unless [`Versions::AllowMixed`] is passed (B-005).
//!
//! Schema: `docs/ledger.md` and `migrations/`.

pub mod bundle;
pub mod cluster;
pub mod git;
pub mod jobs;
pub mod lineage;
pub mod tune;

use std::collections::BTreeMap;
use std::path::Path;

use postgres::{Client, NoTls, Transaction};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use bundle::{AiBundle, sha256_hex};
pub use git::{Commit, GitRef, RepoConfig, Revision};
pub use jobs::{
    ClaimedJob, JobCount, JobFilter, JobProgress, JobRecord, JobState, Lease, NewJob, NewWorker,
    WorkerRecord,
};
pub use lineage::{AcceptedRecord, AiSourceRecord, GateRecord, GateStatus, NewGate};
pub use tune::{NewTuneRun, TuneCandidate, TuneIteration, TuneRunRecord, TuneStatus};

/// Embedded migrations: (version, name, SQL), applied in order.
pub const MIGRATIONS: &[(i32, &str, &str)] = &[
    (1, "initial", include_str!("../migrations/0001_initial.sql")),
    (2, "tune", include_str!("../migrations/0002_tune.sql")),
    (3, "loadout", include_str!("../migrations/0003_loadout.sql")),
    (4, "jobs", include_str!("../migrations/0004_jobs.sql")),
    (
        5,
        "loadout_validate",
        include_str!("../migrations/0005_loadout_validate.sql"),
    ),
    (
        6,
        "git_versions",
        include_str!("../migrations/0006_git_versions.sql"),
    ),
    (
        7,
        "royale_ranks",
        include_str!("../migrations/0007_royale_ranks.sql"),
    ),
];

/// What can go wrong.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The database refused or failed.
    #[error("database: {0}")]
    Postgres(#[from] postgres::Error),
    /// A file could not be read or written.
    #[error("{path}: {source}")]
    Io {
        /// The file.
        path: String,
        /// Why.
        source: std::io::Error,
    },
    /// Managing a cluster failed.
    #[error("cluster: {0}")]
    Cluster(String),
    /// An input is invalid.
    #[error("{0}")]
    Invalid(String),
    /// Nothing matches a reference.
    #[error("not found: {0}")]
    NotFound(String),
    /// Several rows match a reference.
    #[error("ambiguous: {0}")]
    Ambiguous(String),
    /// The results asked for come from several data or engine versions.
    #[error(
        "results from {} different (data, engine) versions; they are not comparable \
         (pass --allow-mixed to aggregate them anyway): {}",
        .0.len(),
        .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; ")
    )]
    MixedVersions(Vec<VersionGroup>),
}

impl Error {
    pub(crate) fn io(path: &Path, source: std::io::Error) -> Self {
        Error::Io {
            path: path.display().to_string(),
            source,
        }
    }
}

/// Fights of one (data, engine) version pair.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionGroup {
    /// Data version key.
    pub data: String,
    /// Engine version key.
    pub engine: String,
    /// Fights.
    pub fights: usize,
}

impl std::fmt::Display for VersionGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "data {} / engine {}: {} fights",
            self.data, self.engine, self.fights
        )
    }
}

/// Whether results of several data or engine versions may be aggregated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Versions {
    /// Refuse (the default).
    #[default]
    Strict,
    /// Allow, explicitly.
    AllowMixed,
}

/// A game data snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataVersion {
    /// The API's `master_version`.
    pub master_version: String,
    /// SHA-256 of the decompressed `data/get-all` response.
    pub data_sha256: String,
    /// When it was fetched.
    pub fetched_at: Option<String>,
}

impl DataVersion {
    /// Its key: `<master_version>-<first 12 hex digits of the data hash>`.
    pub fn key(&self) -> String {
        let n = self.data_sha256.len().min(12);
        format!("{}-{}", self.master_version, &self.data_sha256[..n])
    }
}

/// An engine build: the components recorded at build time (repositories, crate versions,
/// commits, source hashes, compiler, target).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineVersion {
    /// The components, as JSON.
    pub components: Value,
}

impl EngineVersion {
    /// Its key: the first 16 hex digits of the SHA-256 of the components' JSON text.
    pub fn key(&self) -> String {
        sha256_hex(self.components.to_string().as_bytes())[..16].to_owned()
    }

    /// One line: `leekwars-generator a50381a+dirty(39b836f8) · leekscript-rs 47efe60 · rustc …`.
    pub fn description(&self) -> String {
        let mut parts = Vec::new();
        for r in self.components["repos"].as_array().into_iter().flatten() {
            let commit = r["commit"].as_str().unwrap_or("?");
            let short = &commit[..commit.len().min(7)];
            let dirty = if r["dirty"].as_bool().unwrap_or(false) {
                format!("+dirty({})", r["source_hash"].as_str().unwrap_or("?"))
            } else {
                String::new()
            };
            parts.push(format!(
                "{} {short}{dirty}",
                r["repo"].as_str().unwrap_or("?")
            ));
        }
        if let Some(rustc) = self.components["rustc"].as_str() {
            parts.push(rustc.split(" (").next().unwrap_or(rustc).to_owned());
        }
        if let Some(e) = self.components["error"].as_str() {
            parts.push(format!("unknown ({e})"));
        }
        parts.join(" · ")
    }
}

/// An AI of the ledger.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiRecord {
    /// Row id.
    pub id: i64,
    /// Bundle hash.
    pub hash: String,
    /// Entry file.
    pub entry: String,
    /// LeekScript version.
    pub version: u8,
    /// Strict mode.
    pub strict: bool,
    /// Names currently pointing at it.
    pub names: Vec<String>,
    /// Number of files.
    pub files: i64,
    /// Total size in bytes.
    pub size: i64,
    /// When it was added.
    pub created_at: String,
    /// For a bundle read from git, `<repo>@<short commit>` of its oldest commit (`+dirty` for
    /// working-tree files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

impl AiRecord {
    /// Its first name, else its git source, else the hash's first 12 digits.
    pub fn label(&self) -> String {
        self.names
            .first()
            .cloned()
            .or_else(|| self.source.clone())
            .unwrap_or_else(|| self.hash[..12].to_owned())
    }
}

/// A suite of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuiteRecord {
    /// Row id.
    pub id: i32,
    /// Name.
    pub name: String,
    /// Content hash.
    pub hash: String,
    /// Fight type.
    pub fight_type: String,
    /// The resolved suite.
    pub content: Value,
    /// The file it was added from.
    pub source: Option<String>,
    /// When it was added.
    pub created_at: String,
}

/// Kind of a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchKind {
    /// Sequential: stops when the test decides.
    Sprt,
    /// A fixed number of pairs.
    Fixed,
}

impl MatchKind {
    /// Its database name.
    pub fn as_str(self) -> &'static str {
        match self {
            MatchKind::Sprt => "sprt",
            MatchKind::Fixed => "fixed",
        }
    }
}

/// State of a match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchStatus {
    /// Fights are being played.
    Running,
    /// The sequential test decided.
    Decided,
    /// Stopped at its fight limit without a decision (or a fixed match, done).
    Undecided,
    /// Cancelled by the user.
    Cancelled,
    /// Stopped by an error.
    Failed,
}

impl MatchStatus {
    /// Its database name.
    pub fn as_str(self) -> &'static str {
        match self {
            MatchStatus::Running => "running",
            MatchStatus::Decided => "decided",
            MatchStatus::Undecided => "undecided",
            MatchStatus::Cancelled => "cancelled",
            MatchStatus::Failed => "failed",
        }
    }
}

/// A match to create.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewMatch {
    /// Kind.
    pub kind: MatchKind,
    /// AI A (the one evaluated).
    pub ai_a: i64,
    /// AI B (the reference).
    pub ai_b: i64,
    /// Suite.
    pub suite_id: i32,
    /// Data version row.
    pub data_version_id: i32,
    /// Engine version row.
    pub engine_version_id: i32,
    /// `interpreter`, `jit` or `plugin`.
    pub ai_mode: String,
    /// Worker threads.
    pub threads: i32,
    /// Parameters (test bounds, limits).
    pub params: Value,
}

/// A match of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MatchRecord {
    /// Row id.
    pub id: i64,
    /// Kind.
    pub kind: String,
    /// AI A.
    pub ai_a: i64,
    /// AI B.
    pub ai_b: i64,
    /// A's label (first name or short hash).
    pub ai_a_label: String,
    /// B's label.
    pub ai_b_label: String,
    /// Suite name.
    pub suite: String,
    /// Suite row.
    pub suite_id: i32,
    /// Data version key.
    pub data_version: String,
    /// Engine version key.
    pub engine_version: String,
    /// AI mode.
    pub ai_mode: String,
    /// Worker threads.
    pub threads: i32,
    /// Parameters.
    pub params: Value,
    /// Status.
    pub status: String,
    /// Verdict, when decided.
    pub verdict: Option<String>,
    /// Final statistics.
    pub summary: Option<Value>,
    /// Fights stored.
    pub fights: i64,
    /// Start time.
    pub started_at: String,
    /// End time.
    pub finished_at: Option<String>,
}

/// One fight's result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FightRow {
    /// Index of its pair in the suite.
    pub pair_index: i32,
    /// AI B played side 1.
    pub swapped: bool,
    /// Engine seed.
    pub seed: i32,
    /// Fight type.
    pub fight_type: String,
    /// AI of side 1.
    pub ai_side1: i64,
    /// AI of side 2.
    pub ai_side2: i64,
    /// 1 or 2, 0 for a draw.
    pub winner: i16,
    /// Turns played.
    pub turns: i32,
    /// Operations per side.
    pub ops: [i64; 2],
    /// AI runs per side.
    pub runs: [i32; 2],
    /// Most expensive run per side.
    pub max_ops: [i64; 2],
    /// System errors per side.
    pub errors: [i32; 2],
    /// Wall time in microseconds.
    pub duration_us: i64,
    /// Battle royales: the finishing rank of every slot's leek, in slot order (1 = best;
    /// leeks alive at the end share it). Side 1's AI controls the even slots, side 2's the
    /// odd ones. `None` for two-sided fights.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranks: Option<Vec<i16>>,
    /// The fight's chests and who killed them, for fights of suites with chests. Not stored
    /// in the ledger: the match summary keeps the totals of the fights played locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chests: Option<ChestOutcome>,
}

/// The chests of a fight: how many, and how many each side killed (battle royales: side 1 is
/// the even slots). The rest survived, or died by no entity's hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChestOutcome {
    /// Chests in the fight.
    pub count: u8,
    /// Chests killed by side 1's and side 2's leeks (and their summons).
    pub killed: [u8; 2],
    /// Leeks of side 1 and side 2 killed by a chest.
    #[serde(default)]
    pub victims: [u8; 2],
}

/// The score of the AI controlling the even slots of a battle royale (side 1) from the
/// finishing ranks of every slot: the share of (side 1 leek, side 2 leek) couples where side
/// 1's leek finished ahead, a tie counting half (the Mann–Whitney statistic, scaled to [0, 1]).
/// 0.5 when a side has no leek.
pub fn royale_score(ranks: &[i16]) -> f64 {
    let (mut points, mut couples) = (0u64, 0u64);
    for a in ranks.iter().step_by(2) {
        for b in ranks.iter().skip(1).step_by(2) {
            couples += 2;
            points += match a.cmp(b) {
                std::cmp::Ordering::Less => 2,
                std::cmp::Ordering::Equal => 1,
                std::cmp::Ordering::Greater => 0,
            };
        }
    }
    if couples == 0 {
        0.5
    } else {
        points as f64 / couples as f64
    }
}

impl FightRow {
    /// Points of AI `ai` in this fight: 1 win, 0.5 draw, 0 loss; in a battle royale, its
    /// [`royale_score`] (`None` if it did not play).
    pub fn points(&self, ai: i64) -> Option<f64> {
        self.side_of(ai).map(|side| self.side_points(side))
    }

    /// Points of the AI of side `side` (0 or 1): 1 win, 0.5 draw, 0 loss; in a battle
    /// royale, its [`royale_score`].
    pub fn side_points(&self, side: usize) -> f64 {
        if let Some(ranks) = &self.ranks {
            let s = royale_score(ranks);
            return if side == 0 { s } else { 1.0 - s };
        }
        match self.winner {
            0 => 0.5,
            w if usize::try_from(w - 1).ok() == Some(side) => 1.0,
            _ => 0.0,
        }
    }

    /// Battle royales: the ranks of side `side`'s leeks (empty otherwise).
    pub fn side_ranks(&self, side: usize) -> Vec<i16> {
        self.ranks
            .iter()
            .flatten()
            .skip(side)
            .step_by(2)
            .copied()
            .collect()
    }

    /// The side (0 or 1) AI `ai` played.
    pub fn side_of(&self, ai: i64) -> Option<usize> {
        if self.ai_side1 == ai {
            Some(0)
        } else if self.ai_side2 == ai {
            Some(1)
        } else {
            None
        }
    }
}

/// A fight read back, with its match and versions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFight {
    /// Its match.
    pub match_id: i64,
    /// Its suite.
    pub suite_id: i32,
    /// Data version key.
    pub data_version: String,
    /// Engine version key.
    pub engine_version: String,
    /// The result.
    #[serde(flatten)]
    pub fight: FightRow,
}

/// Which fights to read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FightQuery {
    /// Fights where this AI played.
    pub ai: Option<i64>,
    /// … against this one.
    pub opponent: Option<i64>,
    /// On this suite.
    pub suite_id: Option<i32>,
    /// Of these matches.
    pub match_ids: Option<Vec<i64>>,
}

/// A stored scorecard.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScorecardRecord {
    /// Row id.
    pub id: i64,
    /// The AI.
    pub ai_id: i64,
    /// Data version key (none when mixed).
    pub data_version: Option<String>,
    /// Engine version key (none when mixed).
    pub engine_version: Option<String>,
    /// Matches it read.
    pub match_ids: Vec<i64>,
    /// The scorecard.
    pub content: Value,
    /// When.
    pub created_at: String,
}

/// A connection to the ledger.
pub struct Ledger {
    client: Client,
}

impl std::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ledger").finish_non_exhaustive()
    }
}

const AI_SELECT: &str = "SELECT a.id, a.hash, a.entry, a.ls_version, a.strict, \
     COALESCE((SELECT array_agg(n.name ORDER BY n.name) FROM ai_names n WHERE n.ai_id = a.id), '{}'), \
     (SELECT count(*) FROM ai_files f WHERE f.ai_id = a.id), \
     COALESCE((SELECT sum(b.size) FROM ai_files f JOIN blobs b ON b.hash = f.blob_hash WHERE f.ai_id = a.id), 0)::bigint, \
     a.created_at::text, \
     (SELECT COALESCE(s.repo, regexp_replace(s.repo_path, '^.*/', '')) || '@' || left(s.commit_hash, 7) \
        || CASE WHEN s.dirty THEN '+dirty' ELSE '' END FROM ai_sources s WHERE s.ai_id = a.id \
        ORDER BY s.dirty, s.committed_at NULLS LAST, s.recorded_at LIMIT 1) \
     FROM ais a";

const MATCH_SELECT: &str = "SELECT m.id, m.kind, m.ai_a, m.ai_b, \
     lab_ai_label(m.ai_a), \
     lab_ai_label(m.ai_b), \
     s.name, m.suite_id, d.key, e.key, m.ai_mode, m.threads, m.params, m.status, m.verdict, \
     m.summary, (SELECT count(*) FROM fights f WHERE f.match_id = m.id), m.started_at::text, \
     m.finished_at::text \
     FROM matches m JOIN ais a ON a.id = m.ai_a JOIN ais b ON b.id = m.ai_b \
     JOIN suites s ON s.id = m.suite_id JOIN data_versions d ON d.id = m.data_version_id \
     JOIN engine_versions e ON e.id = m.engine_version_id";

fn ai_record(row: &postgres::Row) -> AiRecord {
    AiRecord {
        id: row.get(0),
        hash: row.get(1),
        entry: row.get(2),
        version: u8::try_from(row.get::<_, i16>(3)).unwrap_or(4),
        strict: row.get(4),
        names: row.get(5),
        files: row.get(6),
        size: row.get(7),
        created_at: row.get(8),
        source: row.get(9),
    }
}

fn match_record(row: &postgres::Row) -> MatchRecord {
    MatchRecord {
        id: row.get(0),
        kind: row.get(1),
        ai_a: row.get(2),
        ai_b: row.get(3),
        ai_a_label: row.get(4),
        ai_b_label: row.get(5),
        suite: row.get(6),
        suite_id: row.get(7),
        data_version: row.get(8),
        engine_version: row.get(9),
        ai_mode: row.get(10),
        threads: row.get(11),
        params: row.get(12),
        status: row.get(13),
        verdict: row.get(14),
        summary: row.get(15),
        fights: row.get(16),
        started_at: row.get(17),
        finished_at: row.get(18),
    }
}

fn suite_record(row: &postgres::Row) -> SuiteRecord {
    SuiteRecord {
        id: row.get(0),
        name: row.get(1),
        hash: row.get(2),
        fight_type: row.get(3),
        content: row.get(4),
        source: row.get(5),
        created_at: row.get(6),
    }
}

const SUITE_SELECT: &str =
    "SELECT id, name, hash, fight_type, content, source, created_at::text FROM suites";

impl Ledger {
    /// Connects (`postgres` key/value string or `postgresql://` URL) and migrates.
    pub fn connect(conn: &str) -> Result<Self, Error> {
        let client = Client::connect(conn, NoTls)?;
        let mut ledger = Ledger { client };
        ledger.migrate()?;
        Ok(ledger)
    }

    /// Applies the migrations not applied yet; returns their versions.
    pub fn migrate(&mut self) -> Result<Vec<i32>, Error> {
        let mut tx = self.client.transaction()?;
        // One migrator at a time (several workers may connect at once).
        tx.execute("SELECT pg_advisory_xact_lock(7565365082)", &[])?;
        tx.batch_execute(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version integer PRIMARY KEY,
                 name text NOT NULL,
                 applied_at timestamptz NOT NULL DEFAULT now())",
        )?;
        let done: Vec<i32> = tx
            .query("SELECT version FROM schema_migrations", &[])?
            .iter()
            .map(|r| r.get(0))
            .collect();
        let mut applied = Vec::new();
        for &(version, name, sql) in MIGRATIONS {
            if done.contains(&version) {
                continue;
            }
            tx.batch_execute(sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, name) VALUES ($1, $2)",
                &[&version, &name],
            )?;
            applied.push(version);
        }
        tx.commit()?;
        Ok(applied)
    }

    /// The schema version (highest migration applied).
    pub fn schema_version(&mut self) -> Result<i32, Error> {
        let row = self.client.query_one(
            "SELECT COALESCE(max(version), 0) FROM schema_migrations",
            &[],
        )?;
        Ok(row.get(0))
    }

    // ---- AIs ----

    /// Stores a bundle (idempotent: the same files give the same row) and, with `name`, points
    /// that name at it. Returns the AI and whether the bundle is new.
    pub fn put_ai(
        &mut self,
        bundle: &AiBundle,
        name: Option<&str>,
        source_path: Option<&str>,
    ) -> Result<(AiRecord, bool), Error> {
        if let Some(n) = name {
            validate_name(n)?;
        }
        let hash = bundle.hash();
        let mut tx = self.client.transaction()?;
        let version = i16::from(bundle.version);
        let inserted = tx.query_opt(
            "INSERT INTO ais (hash, entry, ls_version, strict) VALUES ($1, $2, $3, $4)
             ON CONFLICT (hash) DO NOTHING RETURNING id",
            &[&hash, &bundle.entry, &version, &bundle.strict],
        )?;
        let created = inserted.is_some();
        let id: i64 = match inserted {
            Some(r) => r.get(0),
            None => tx
                .query_one("SELECT id FROM ais WHERE hash = $1", &[&hash])?
                .get(0),
        };
        if created {
            for (path, text) in &bundle.files {
                let blob = sha256_hex(text.as_bytes());
                let size = i32::try_from(text.len())
                    .map_err(|_| Error::Invalid(format!("{path}: file too large")))?;
                tx.execute(
                    "INSERT INTO blobs (hash, size, content) VALUES ($1, $2, $3)
                     ON CONFLICT (hash) DO NOTHING",
                    &[&blob, &size, &text.as_bytes()],
                )?;
                tx.execute(
                    "INSERT INTO ai_files (ai_id, path, blob_hash) VALUES ($1, $2, $3)",
                    &[&id, path, &blob],
                )?;
            }
        }
        if let Some(n) = name {
            let previous: Option<i64> = tx
                .query_opt("SELECT ai_id FROM ai_names WHERE name = $1", &[&n])?
                .map(|r| r.get(0));
            tx.execute(
                "INSERT INTO ai_names (name, ai_id, source_path) VALUES ($1, $2, $3)
                 ON CONFLICT (name) DO UPDATE SET ai_id = $2, source_path = $3, updated_at = now()",
                &[&n, &id, &source_path],
            )?;
            if previous != Some(id) {
                tx.execute(
                    "INSERT INTO ai_name_history (name, ai_id) VALUES ($1, $2)",
                    &[&n, &id],
                )?;
            }
        }
        tx.commit()?;
        Ok((self.ai_by_id(id)?, created))
    }

    /// An AI by row id.
    pub fn ai_by_id(&mut self, id: i64) -> Result<AiRecord, Error> {
        let row = self
            .client
            .query_opt(&format!("{AI_SELECT} WHERE a.id = $1"), &[&id])?
            .ok_or_else(|| Error::NotFound(format!("AI #{id}")))?;
        Ok(ai_record(&row))
    }

    /// An AI by name, by hash prefix (6+ hex digits), by `#id`, or read from git:
    /// `<repo>@<rev>` (a registered repository) or `git:<path>@<rev>` — the revision's files
    /// are bundled and stored on first use ([`Ledger::resolve_git`]).
    pub fn ai(&mut self, reference: &str) -> Result<AiRecord, Error> {
        if let Some(r) = GitRef::parse(reference)? {
            return Ok(self.resolve_git(&r)?.0);
        }
        if let Some(id) = reference.strip_prefix('#').and_then(|s| s.parse().ok()) {
            return self.ai_by_id(id);
        }
        if let Some(r) = self.client.query_opt(
            &format!("{AI_SELECT} WHERE a.id = (SELECT ai_id FROM ai_names WHERE name = $1)"),
            &[&reference],
        )? {
            return Ok(ai_record(&r));
        }
        let is_hex = reference.len() >= 6 && reference.bytes().all(|b| b.is_ascii_hexdigit());
        if is_hex {
            let pattern = format!("{}%", reference.to_ascii_lowercase());
            let rows = self
                .client
                .query(&format!("{AI_SELECT} WHERE a.hash LIKE $1"), &[&pattern])?;
            match rows.len() {
                1 => return Ok(ai_record(&rows[0])),
                0 => {}
                n => {
                    return Err(Error::Ambiguous(format!(
                        "{n} AIs have a hash starting with {reference}"
                    )));
                }
            }
        }
        Err(Error::NotFound(format!(
            "AI `{reference}` (name, hash prefix or #id)"
        )))
    }

    /// Every AI, newest first.
    pub fn ais(&mut self) -> Result<Vec<AiRecord>, Error> {
        Ok(self
            .client
            .query(&format!("{AI_SELECT} ORDER BY a.id DESC"), &[])?
            .iter()
            .map(ai_record)
            .collect())
    }

    /// The files of an AI, read back from the blobs.
    pub fn ai_bundle(&mut self, id: i64) -> Result<AiBundle, Error> {
        let ai = self.ai_by_id(id)?;
        let mut files = BTreeMap::new();
        for row in self.client.query(
            "SELECT f.path, b.content FROM ai_files f JOIN blobs b ON b.hash = f.blob_hash
             WHERE f.ai_id = $1",
            &[&id],
        )? {
            let path: String = row.get(0);
            let bytes: Vec<u8> = row.get(1);
            let text = String::from_utf8(bytes)
                .map_err(|_| Error::Invalid(format!("{path}: not UTF-8")))?;
            files.insert(path, text);
        }
        let bundle = AiBundle {
            files,
            entry: ai.entry,
            version: ai.version,
            strict: ai.strict,
        };
        if bundle.hash() != ai.hash {
            return Err(Error::Invalid(format!(
                "AI #{id}: stored files do not match its hash"
            )));
        }
        Ok(bundle)
    }

    // ---- suites ----

    /// Stores a resolved suite (idempotent by hash). Returns it and whether it is new.
    pub fn put_suite(
        &mut self,
        name: &str,
        hash: &str,
        fight_type: &str,
        content: &Value,
        source: Option<&str>,
    ) -> Result<(SuiteRecord, bool), Error> {
        validate_name(name)?;
        let inserted = self.client.query_opt(
            "INSERT INTO suites (name, hash, fight_type, content, source)
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (hash) DO NOTHING RETURNING id",
            &[&name, &hash, &fight_type, content, &source],
        )?;
        let created = inserted.is_some();
        let row = self
            .client
            .query_one(&format!("{SUITE_SELECT} WHERE hash = $1"), &[&hash])?;
        Ok((suite_record(&row), created))
    }

    /// A suite by name (its latest version), by hash prefix (6+ hex digits) or by `#id`.
    pub fn suite(&mut self, reference: &str) -> Result<SuiteRecord, Error> {
        if let Some(id) = reference
            .strip_prefix('#')
            .and_then(|s| s.parse::<i32>().ok())
        {
            let row = self
                .client
                .query_opt(&format!("{SUITE_SELECT} WHERE id = $1"), &[&id])?
                .ok_or_else(|| Error::NotFound(format!("suite #{id}")))?;
            return Ok(suite_record(&row));
        }
        if let Some(row) = self.client.query_opt(
            &format!("{SUITE_SELECT} WHERE name = $1 ORDER BY id DESC LIMIT 1"),
            &[&reference],
        )? {
            return Ok(suite_record(&row));
        }
        if reference.len() >= 6 && reference.bytes().all(|b| b.is_ascii_hexdigit()) {
            let pattern = format!("{}%", reference.to_ascii_lowercase());
            let rows = self
                .client
                .query(&format!("{SUITE_SELECT} WHERE hash LIKE $1"), &[&pattern])?;
            match rows.len() {
                1 => return Ok(suite_record(&rows[0])),
                0 => {}
                n => {
                    return Err(Error::Ambiguous(format!(
                        "{n} suites have a hash starting with {reference}"
                    )));
                }
            }
        }
        Err(Error::NotFound(format!("suite `{reference}`")))
    }

    /// Every suite version, newest first.
    pub fn suites(&mut self) -> Result<Vec<SuiteRecord>, Error> {
        Ok(self
            .client
            .query(&format!("{SUITE_SELECT} ORDER BY id DESC"), &[])?
            .iter()
            .map(suite_record)
            .collect())
    }

    // ---- versions ----

    /// The row of a data version (created if new).
    pub fn data_version_id(&mut self, v: &DataVersion) -> Result<i32, Error> {
        let key = v.key();
        self.client.execute(
            "INSERT INTO data_versions (key, master_version, data_sha256, fetched_at)
             VALUES ($1, $2, $3, $4) ON CONFLICT (key) DO NOTHING",
            &[&key, &v.master_version, &v.data_sha256, &v.fetched_at],
        )?;
        Ok(self
            .client
            .query_one("SELECT id FROM data_versions WHERE key = $1", &[&key])?
            .get(0))
    }

    /// The row of an engine version (created if new).
    pub fn engine_version_id(&mut self, v: &EngineVersion) -> Result<i32, Error> {
        let key = v.key();
        self.client.execute(
            "INSERT INTO engine_versions (key, description, components)
             VALUES ($1, $2, $3) ON CONFLICT (key) DO NOTHING",
            &[&key, &v.description(), &v.components],
        )?;
        Ok(self
            .client
            .query_one("SELECT id FROM engine_versions WHERE key = $1", &[&key])?
            .get(0))
    }

    /// The rows of a (data, engine) version pair given by keys.
    pub fn version_ids(&mut self, data: &str, engine: &str) -> Result<(i32, i32), Error> {
        let d = self
            .client
            .query_opt("SELECT id FROM data_versions WHERE key = $1", &[&data])?
            .ok_or_else(|| Error::NotFound(format!("data version {data}")))?;
        let e = self
            .client
            .query_opt("SELECT id FROM engine_versions WHERE key = $1", &[&engine])?
            .ok_or_else(|| Error::NotFound(format!("engine version {engine}")))?;
        Ok((d.get(0), e.get(0)))
    }

    /// Every engine version: (key, description), newest first.
    pub fn engine_versions(&mut self) -> Result<Vec<(String, String)>, Error> {
        Ok(self
            .client
            .query(
                "SELECT key, description FROM engine_versions ORDER BY id DESC",
                &[],
            )?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect())
    }

    // ---- matches and fights ----

    /// Creates a running match.
    pub fn create_match(&mut self, m: &NewMatch) -> Result<i64, Error> {
        Ok(self
            .client
            .query_one(
                "INSERT INTO matches (kind, ai_a, ai_b, suite_id, data_version_id,
                     engine_version_id, ai_mode, threads, params)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
                &[
                    &m.kind.as_str(),
                    &m.ai_a,
                    &m.ai_b,
                    &m.suite_id,
                    &m.data_version_id,
                    &m.engine_version_id,
                    &m.ai_mode,
                    &m.threads,
                    &m.params,
                ],
            )?
            .get(0))
    }

    /// Stores fights of a match (in one transaction), with the match's versions.
    pub fn add_fights(&mut self, match_id: i64, fights: &[FightRow]) -> Result<(), Error> {
        let mut tx = self.client.transaction()?;
        let row = tx.query_one(
            "SELECT data_version_id, engine_version_id FROM matches WHERE id = $1",
            &[&match_id],
        )?;
        let (data, engine): (i32, i32) = (row.get(0), row.get(1));
        insert_fights(&mut tx, match_id, data, engine, fights)?;
        tx.commit()?;
        Ok(())
    }

    /// Ends a match.
    pub fn finish_match(
        &mut self,
        match_id: i64,
        status: MatchStatus,
        verdict: Option<&str>,
        summary: &Value,
    ) -> Result<(), Error> {
        self.client.execute(
            "UPDATE matches SET status = $2, verdict = $3, summary = $4, finished_at = now()
             WHERE id = $1",
            &[&match_id, &status.as_str(), &verdict, summary],
        )?;
        Ok(())
    }

    /// A match.
    pub fn match_by_id(&mut self, id: i64) -> Result<MatchRecord, Error> {
        let row = self
            .client
            .query_opt(&format!("{MATCH_SELECT} WHERE m.id = $1"), &[&id])?
            .ok_or_else(|| Error::NotFound(format!("match #{id}")))?;
        Ok(match_record(&row))
    }

    /// Matches, newest first: all, or those where `ai` played.
    pub fn matches(&mut self, ai: Option<i64>, limit: i64) -> Result<Vec<MatchRecord>, Error> {
        let rows = match ai {
            Some(ai) => self.client.query(
                &format!(
                    "{MATCH_SELECT} WHERE m.ai_a = $1 OR m.ai_b = $1 ORDER BY m.id DESC LIMIT $2"
                ),
                &[&ai, &limit],
            )?,
            None => self.client.query(
                &format!("{MATCH_SELECT} ORDER BY m.id DESC LIMIT $1"),
                &[&limit],
            )?,
        };
        Ok(rows.iter().map(match_record).collect())
    }

    /// Fights matching `query`, in (match, pair, side) order. With [`Versions::Strict`], fails
    /// with [`Error::MixedVersions`] when they come from more than one (data, engine) pair.
    /// Without `match_ids`, fights of matches that override the leeks' cores (`cores` in
    /// their parameters) are left out: they are not comparable with the suite's builds.
    pub fn fights(
        &mut self,
        query: &FightQuery,
        versions: Versions,
    ) -> Result<Vec<StoredFight>, Error> {
        let rows = self.client.query(
            "SELECT f.match_id, m.suite_id, d.key, e.key, f.pair_index, f.swapped, f.seed,
                 f.fight_type, f.ai_side1, f.ai_side2, f.winner, f.turns, f.ops_side1,
                 f.ops_side2, f.runs_side1, f.runs_side2, f.max_ops_side1, f.max_ops_side2,
                 f.errors_side1, f.errors_side2, f.duration_us, f.ranks
             FROM fights f JOIN matches m ON m.id = f.match_id
             JOIN data_versions d ON d.id = f.data_version_id
             JOIN engine_versions e ON e.id = f.engine_version_id
             WHERE ($1::bigint IS NULL OR f.ai_side1 = $1 OR f.ai_side2 = $1)
               AND ($2::bigint IS NULL OR f.ai_side1 = $2 OR f.ai_side2 = $2)
               AND ($3::integer IS NULL OR m.suite_id = $3)
               AND ($4::bigint[] IS NULL OR f.match_id = ANY($4))
               AND ($4::bigint[] IS NOT NULL OR m.params->'cores' IS NULL)
             ORDER BY f.match_id, f.pair_index, f.swapped",
            &[
                &query.ai,
                &query.opponent,
                &query.suite_id,
                &query.match_ids,
            ],
        )?;
        let fights: Vec<StoredFight> = rows
            .iter()
            .map(|r| StoredFight {
                match_id: r.get(0),
                suite_id: r.get(1),
                data_version: r.get(2),
                engine_version: r.get(3),
                fight: FightRow {
                    pair_index: r.get(4),
                    swapped: r.get(5),
                    seed: r.get(6),
                    fight_type: r.get(7),
                    ai_side1: r.get(8),
                    ai_side2: r.get(9),
                    winner: r.get(10),
                    turns: r.get(11),
                    ops: [r.get(12), r.get(13)],
                    runs: [r.get(14), r.get(15)],
                    max_ops: [r.get(16), r.get(17)],
                    errors: [r.get(18), r.get(19)],
                    duration_us: r.get(20),
                    ranks: r.get(21),
                    chests: None,
                },
            })
            .collect();
        if versions == Versions::Strict {
            check_versions(&fights)?;
        }
        Ok(fights)
    }

    // ---- scorecards ----

    /// Stores a scorecard. `versions`: its (data, engine) version rows, `None` when it mixes
    /// versions (allowed explicitly).
    pub fn put_scorecard(
        &mut self,
        ai_id: i64,
        versions: Option<(i32, i32)>,
        match_ids: &[i64],
        content: &Value,
    ) -> Result<i64, Error> {
        let (data, engine) = versions.unzip();
        Ok(self
            .client
            .query_one(
                "INSERT INTO scorecards (ai_id, data_version_id, engine_version_id,
                     mixed_versions, match_ids, content)
                 VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                &[
                    &ai_id,
                    &data,
                    &engine,
                    &versions.is_none(),
                    &match_ids,
                    content,
                ],
            )?
            .get(0))
    }

    /// Scorecards of an AI, newest first.
    pub fn scorecards(&mut self, ai_id: i64) -> Result<Vec<ScorecardRecord>, Error> {
        Ok(self
            .client
            .query(
                "SELECT s.id, s.ai_id, d.key, e.key, s.match_ids, s.content, s.created_at::text
                 FROM scorecards s LEFT JOIN data_versions d ON d.id = s.data_version_id
                 LEFT JOIN engine_versions e ON e.id = s.engine_version_id
                 WHERE s.ai_id = $1 ORDER BY s.id DESC",
                &[&ai_id],
            )?
            .iter()
            .map(|r| ScorecardRecord {
                id: r.get(0),
                ai_id: r.get(1),
                data_version: r.get(2),
                engine_version: r.get(3),
                match_ids: r.get(4),
                content: r.get(5),
                created_at: r.get(6),
            })
            .collect())
    }

    /// The underlying client, for queries this API does not cover.
    pub fn client(&mut self) -> &mut Client {
        &mut self.client
    }
}

fn insert_fights(
    tx: &mut Transaction<'_>,
    match_id: i64,
    data: i32,
    engine: i32,
    fights: &[FightRow],
) -> Result<(), Error> {
    let stmt = tx.prepare(
        "INSERT INTO fights (match_id, pair_index, swapped, seed, fight_type, ai_side1, ai_side2,
             winner, turns, ops_side1, ops_side2, runs_side1, runs_side2, max_ops_side1,
             max_ops_side2, errors_side1, errors_side2, duration_us, data_version_id,
             engine_version_id, ranks)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
             $18, $19, $20, $21)",
    )?;
    for f in fights {
        tx.execute(
            &stmt,
            &[
                &match_id,
                &f.pair_index,
                &f.swapped,
                &f.seed,
                &f.fight_type,
                &f.ai_side1,
                &f.ai_side2,
                &f.winner,
                &f.turns,
                &f.ops[0],
                &f.ops[1],
                &f.runs[0],
                &f.runs[1],
                &f.max_ops[0],
                &f.max_ops[1],
                &f.errors[0],
                &f.errors[1],
                &f.duration_us,
                &data,
                &engine,
                &f.ranks,
            ],
        )?;
    }
    Ok(())
}

/// Drops repeated fights: fights are deterministic given (suite, pair, sides, versions), so a
/// pair played again by a later match adds no information. Keeps the first occurrence (fights
/// come in match order, so both fights of a pair stay in the same match).
pub fn dedup_fights(fights: Vec<StoredFight>) -> Vec<StoredFight> {
    let mut seen = std::collections::BTreeSet::new();
    fights
        .into_iter()
        .filter(|f| {
            seen.insert((
                f.suite_id,
                f.fight.pair_index,
                f.fight.ai_side1,
                f.fight.ai_side2,
                f.data_version.clone(),
                f.engine_version.clone(),
            ))
        })
        .collect()
}

/// Fails when `fights` come from more than one (data, engine) version pair.
pub fn check_versions(fights: &[StoredFight]) -> Result<(), Error> {
    let mut groups: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for f in fights {
        *groups
            .entry((f.data_version.as_str(), f.engine_version.as_str()))
            .or_default() += 1;
    }
    if groups.len() > 1 {
        return Err(Error::MixedVersions(
            groups
                .into_iter()
                .map(|((d, e), n)| VersionGroup {
                    data: d.to_owned(),
                    engine: e.to_owned(),
                    fights: n,
                })
                .collect(),
        ));
    }
    Ok(())
}

/// Names of AIs and suites: letters, digits, `-`, `_`, `.`, starting with a letter or digit,
/// not looking like a hash prefix or an id.
fn validate_name(name: &str) -> Result<(), Error> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !ok {
        return Err(Error::Invalid(format!(
            "name `{name}`: use letters, digits, `-`, `_` and `.` (64 at most)"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored(match_id: i64, pair: i32, swapped: bool, engine: &str) -> StoredFight {
        StoredFight {
            match_id,
            suite_id: 1,
            data_version: "d".into(),
            engine_version: engine.into(),
            fight: FightRow {
                pair_index: pair,
                swapped,
                seed: 1,
                fight_type: "solo".into(),
                ai_side1: if swapped { 2 } else { 1 },
                ai_side2: if swapped { 1 } else { 2 },
                winner: 1,
                turns: 5,
                ops: [0, 0],
                runs: [0, 0],
                max_ops: [0, 0],
                errors: [0, 0],
                duration_us: 0,
                ranks: None,
                chests: None,
            },
        }
    }

    #[test]
    fn royale_scores_from_ranks() {
        // Slots 0, 2 (side 1) ranked 1 and 3; slots 1, 3 (side 2) ranked 2 and 4.
        assert!((royale_score(&[1, 2, 3, 4]) - 0.75).abs() < 1e-12);
        assert!((royale_score(&[1, 1, 1, 1]) - 0.5).abs() < 1e-12);
        assert!((royale_score(&[4, 1, 3, 2]) - 0.0).abs() < 1e-12);
        // Odd count: side 1 has slots 0, 2, 4.
        assert!((royale_score(&[1, 2, 2, 4, 5]) - 3.5 / 6.0).abs() < 1e-12);
        let row = FightRow {
            ranks: Some(vec![1, 2, 3, 4]),
            ..stored(1, 0, false, "e").fight
        };
        assert!((row.side_points(1) - 0.25).abs() < 1e-12);
        assert_eq!(row.side_ranks(0), vec![1, 3]);
        assert_eq!(row.points(2), Some(0.25));
        // The complement assignment (swapped) of the same fight scores the rest.
        assert!((royale_score(&[1, 2, 3, 4]) + royale_score(&[2, 1, 4, 3]) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn replayed_pairs_count_once_per_version() {
        let fights = vec![
            stored(1, 0, false, "e1"),
            stored(1, 0, true, "e1"),
            stored(2, 0, false, "e1"),
            stored(2, 0, true, "e1"),
            stored(2, 1, false, "e1"),
            stored(3, 0, false, "e2"),
        ];
        let kept = dedup_fights(fights.clone());
        assert_eq!(kept.len(), 4);
        assert_eq!(kept[0].match_id, 1);
        assert!(check_versions(&kept).is_err());
        assert!(check_versions(&fights[..5]).is_ok());
    }

    #[test]
    fn version_keys() {
        let d = DataVersion {
            master_version: "abc".into(),
            data_sha256: "0123456789abcdef".into(),
            fetched_at: None,
        };
        assert_eq!(d.key(), "abc-0123456789ab");
        let e = EngineVersion {
            components: serde_json::json!({"repos": [{"repo": "g", "commit": "a50381a72a", "dirty": true, "source_hash": "39b8"}], "rustc": "rustc 1.99.1 (x)"}),
        };
        assert_eq!(e.key().len(), 16);
        assert_eq!(e.description(), "g a50381a+dirty(39b8) · rustc 1.99.1");
    }
}
