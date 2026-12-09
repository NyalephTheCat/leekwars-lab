//! Versions of an AI (migration 6): registered git repositories, where bundles read from git
//! come from, regression gates and the accepted lineage of an AI (B-029, B-030).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::git::{self, ACCEPTED, GitRef, RepoConfig, Revision};
use crate::{AiBundle, AiRecord, Error, Ledger, validate_name};

/// Where a bundle read from git comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSourceRecord {
    /// Registered repository name (`None`: read through a `git:` path).
    pub repo: Option<String>,
    /// Top of the repository's working tree.
    pub repo_path: String,
    /// AI root inside it.
    pub root: String,
    /// Full commit hash (for working-tree files: `HEAD`'s).
    pub commit: String,
    /// Working-tree files differing from the commit.
    pub dirty: bool,
    /// Committer date.
    pub committed_at: Option<String>,
    /// Commit subject.
    pub subject: Option<String>,
    /// When the ledger first saw it.
    pub recorded_at: String,
}

/// State of a regression gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateStatus {
    /// Matches are being played.
    Running,
    /// Passed: the candidate is the new accepted version.
    Accepted,
    /// A suite regressed, or nothing improved.
    Rejected,
    /// A suite's test did not decide within its fight limit.
    Inconclusive,
    /// The candidate's files are the accepted version's: nothing to play.
    Unchanged,
    /// Cancelled by the user.
    Cancelled,
    /// Stopped by an error.
    Failed,
}

impl GateStatus {
    /// Its database name.
    pub fn as_str(self) -> &'static str {
        match self {
            GateStatus::Running => "running",
            GateStatus::Accepted => "accepted",
            GateStatus::Rejected => "rejected",
            GateStatus::Inconclusive => "inconclusive",
            GateStatus::Unchanged => "unchanged",
            GateStatus::Cancelled => "cancelled",
            GateStatus::Failed => "failed",
        }
    }

    /// From its database name.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "running" => GateStatus::Running,
            "accepted" => GateStatus::Accepted,
            "rejected" => GateStatus::Rejected,
            "inconclusive" => GateStatus::Inconclusive,
            "unchanged" => GateStatus::Unchanged,
            "cancelled" => GateStatus::Cancelled,
            "failed" => GateStatus::Failed,
            _ => return None,
        })
    }
}

/// A gate to create.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewGate {
    /// The lineage (registered repository name).
    pub name: String,
    /// The candidate bundle.
    pub candidate: i64,
    /// The revision asked for (`HEAD`, `v2`…).
    pub candidate_rev: Option<String>,
    /// Its commit.
    pub candidate_commit: Option<String>,
    /// The accepted version it is tested against.
    pub baseline: Option<i64>,
    /// Suites.
    pub suite_ids: Vec<i32>,
    /// Rules, test bounds, versions.
    pub params: Value,
}

/// A gate of the ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GateRecord {
    /// Row id.
    pub id: i64,
    /// The lineage.
    pub name: String,
    /// The candidate bundle.
    pub candidate: i64,
    /// Its label.
    pub candidate_label: String,
    /// The revision asked for.
    pub candidate_rev: Option<String>,
    /// Its commit.
    pub candidate_commit: Option<String>,
    /// The baseline bundle.
    pub baseline: Option<i64>,
    /// Its label.
    pub baseline_label: Option<String>,
    /// Suites.
    pub suite_ids: Vec<i32>,
    /// Parameters.
    pub params: Value,
    /// Status (`running`, `accepted`, `rejected`, `inconclusive`, `unchanged`, `cancelled`,
    /// `failed`).
    pub status: String,
    /// Its matches, one per suite played.
    pub match_ids: Vec<i64>,
    /// Per-suite results and the decision.
    pub summary: Option<Value>,
    /// Start time.
    pub started_at: String,
    /// End time.
    pub finished_at: Option<String>,
}

/// An accepted version of a lineage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AcceptedRecord {
    /// Row id (the lineage's order).
    pub id: i64,
    /// The lineage.
    pub name: String,
    /// The bundle.
    pub ai_id: i64,
    /// Its label.
    pub ai_label: String,
    /// Its hash.
    pub ai_hash: String,
    /// Its commit.
    pub commit: Option<String>,
    /// The commit's subject, when the ledger knows it.
    pub subject: Option<String>,
    /// The gate that accepted it (`None`: by hand).
    pub gate_id: Option<i64>,
    /// The gate's matches.
    pub match_ids: Vec<i64>,
    /// Note.
    pub note: Option<String>,
    /// When.
    pub accepted_at: String,
}

const GATE_SELECT: &str = "SELECT g.id, g.name, g.candidate, lab_ai_label(g.candidate), \
     g.candidate_rev, g.candidate_commit, g.baseline, \
     CASE WHEN g.baseline IS NOT NULL THEN lab_ai_label(g.baseline) END, g.suite_ids, g.params, \
     g.status, g.match_ids, g.summary, g.started_at::text, g.finished_at::text FROM gates g";

const ACCEPTED_SELECT: &str = "SELECT x.id, x.name, x.ai_id, lab_ai_label(x.ai_id), a.hash, \
     x.commit_hash, (SELECT s.subject FROM ai_sources s WHERE s.ai_id = x.ai_id \
        AND s.commit_hash = x.commit_hash LIMIT 1), \
     x.gate_id, x.match_ids, x.note, x.accepted_at::text \
     FROM ai_accepted x JOIN ais a ON a.id = x.ai_id";

const REPO_SELECT: &str =
    "SELECT name, path, root, entry, include, ls_version, strict FROM ai_repos";

fn repo_config(row: &postgres::Row) -> RepoConfig {
    RepoConfig {
        name: row.get(0),
        path: PathBuf::from(row.get::<_, String>(1)),
        root: row.get(2),
        entry: row.get(3),
        include: row.get(4),
        version: row
            .get::<_, Option<i16>>(5)
            .and_then(|v| u8::try_from(v).ok()),
        strict: row.get(6),
    }
}

fn gate_record(r: &postgres::Row) -> GateRecord {
    GateRecord {
        id: r.get(0),
        name: r.get(1),
        candidate: r.get(2),
        candidate_label: r.get(3),
        candidate_rev: r.get(4),
        candidate_commit: r.get(5),
        baseline: r.get(6),
        baseline_label: r.get(7),
        suite_ids: r.get(8),
        params: r.get(9),
        status: r.get(10),
        match_ids: r.get(11),
        summary: r.get(12),
        started_at: r.get(13),
        finished_at: r.get(14),
    }
}

fn accepted_record(r: &postgres::Row) -> AcceptedRecord {
    AcceptedRecord {
        id: r.get(0),
        name: r.get(1),
        ai_id: r.get(2),
        ai_label: r.get(3),
        ai_hash: r.get(4),
        commit: r.get(5),
        subject: r.get(6),
        gate_id: r.get(7),
        match_ids: r.get(8),
        note: r.get(9),
        accepted_at: r.get(10),
    }
}

impl Ledger {
    // ---- repositories ----

    /// Registers a repository under its name, or updates it. Returns whether it is new.
    pub fn put_repo(&mut self, cfg: &RepoConfig) -> Result<bool, Error> {
        validate_name(&cfg.name)?;
        if cfg.include.is_empty() {
            return Err(Error::Invalid("a repository needs include patterns".into()));
        }
        let path = cfg.path.display().to_string();
        let version = cfg.version.map(i16::from);
        let row = self.client.query_one(
            "INSERT INTO ai_repos (name, path, root, entry, include, ls_version, strict)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (name) DO UPDATE SET path = $2, root = $3, entry = $4, include = $5,
                 ls_version = $6, strict = $7, updated_at = now()
             RETURNING (xmax = 0)",
            &[
                &cfg.name,
                &path,
                &cfg.root,
                &cfg.entry,
                &cfg.include,
                &version,
                &cfg.strict,
            ],
        )?;
        Ok(row.get(0))
    }

    /// A registered repository.
    pub fn repo(&mut self, name: &str) -> Result<RepoConfig, Error> {
        self.client
            .query_opt(&format!("{REPO_SELECT} WHERE name = $1"), &[&name])?
            .map(|r| repo_config(&r))
            .ok_or_else(|| {
                Error::NotFound(format!(
                    "repository `{name}` (register it with `lab ai repo add {name} <path> --entry <file>`)"
                ))
            })
    }

    /// Every registered repository, by name.
    pub fn repos(&mut self) -> Result<Vec<RepoConfig>, Error> {
        Ok(self
            .client
            .query(&format!("{REPO_SELECT} ORDER BY name"), &[])?
            .iter()
            .map(repo_config)
            .collect())
    }

    /// Unregisters a repository (its bundles, sources and lineage stay). Returns whether it
    /// was registered.
    pub fn remove_repo(&mut self, name: &str) -> Result<bool, Error> {
        Ok(self
            .client
            .execute("DELETE FROM ai_repos WHERE name = $1", &[&name])?
            > 0)
    }

    // ---- bundles from git ----

    /// Resolves a git reference: reads the revision's AI files, stores the bundle (the same
    /// files always give the same bundle) and its source. Returns the AI and the revision
    /// (`None` for `<name>@accepted`, read from the lineage).
    pub fn resolve_git(&mut self, r: &GitRef) -> Result<(AiRecord, Option<Revision>), Error> {
        let (cfg, registered) = match r {
            GitRef::Named { name, rev } => {
                if rev == ACCEPTED {
                    let last = self.accepted(name)?.into_iter().next().ok_or_else(|| {
                        Error::NotFound(format!(
                            "an accepted version of `{name}` (set one with `lab gate {name} --accept`)"
                        ))
                    })?;
                    return Ok((self.ai_by_id(last.ai_id)?, None));
                }
                (self.repo(name)?, true)
            }
            GitRef::Path { path, .. } => {
                let dir = Path::new(path);
                let located = RepoConfig::locate("", dir, "main.ls")?;
                let registered = self
                    .repos()?
                    .into_iter()
                    .find(|c| c.path == located.path && c.root == located.root);
                match registered {
                    Some(c) => (c, true),
                    None => {
                        let name = located
                            .root_path()
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "repo".into());
                        (RepoConfig { name, ..located }, false)
                    }
                }
            }
        };
        let (bundle, revision) = git::read_revision(&cfg, r.rev())?;
        let ai = self.put_git_bundle(&cfg, registered, &bundle, &revision)?;
        Ok((ai, Some(revision)))
    }

    /// Stores a bundle read from git and where it comes from.
    pub fn put_git_bundle(
        &mut self,
        cfg: &RepoConfig,
        registered: bool,
        bundle: &AiBundle,
        revision: &Revision,
    ) -> Result<AiRecord, Error> {
        let (ai, _) = self.put_ai(bundle, None, None)?;
        let repo = registered.then_some(cfg.name.as_str());
        let path = cfg.path.display().to_string();
        self.client.execute(
            "INSERT INTO ai_sources (ai_id, repo, repo_path, root, commit_hash, dirty,
                 committed_at, subject)
             VALUES ($1, $2, $3, $4, $5, $6, CAST($7::text AS timestamptz), $8)
             ON CONFLICT DO NOTHING",
            &[
                &ai.id,
                &repo,
                &path,
                &cfg.root,
                &revision.commit.hash,
                &revision.dirty,
                &revision.commit.date,
                &revision.commit.subject,
            ],
        )?;
        self.ai_by_id(ai.id)
    }

    /// Where an AI read from git comes from, oldest commit first.
    pub fn ai_sources(&mut self, ai_id: i64) -> Result<Vec<AiSourceRecord>, Error> {
        Ok(self
            .client
            .query(
                "SELECT repo, repo_path, root, commit_hash, dirty, committed_at::text, subject,
                     recorded_at::text
                 FROM ai_sources WHERE ai_id = $1
                 ORDER BY dirty, committed_at NULLS LAST, recorded_at",
                &[&ai_id],
            )?
            .iter()
            .map(|r| AiSourceRecord {
                repo: r.get(0),
                repo_path: r.get(1),
                root: r.get(2),
                commit: r.get(3),
                dirty: r.get(4),
                committed_at: r.get(5),
                subject: r.get(6),
                recorded_at: r.get(7),
            })
            .collect())
    }

    /// The bundles already read from these commits of a repository (clean files only):
    /// commit → AI id.
    pub fn commit_bundles(
        &mut self,
        cfg: &RepoConfig,
        commits: &[String],
    ) -> Result<BTreeMap<String, i64>, Error> {
        let path = cfg.path.display().to_string();
        let rows = self.client.query(
            "SELECT s.commit_hash, s.ai_id FROM ai_sources s JOIN ais a ON a.id = s.ai_id
             WHERE s.repo_path = $1 AND s.root = $2 AND s.commit_hash = ANY($3)
               AND NOT s.dirty AND a.entry = $4
             ORDER BY s.recorded_at DESC",
            &[&path, &cfg.root, &commits, &cfg.entry],
        )?;
        let mut out = BTreeMap::new();
        for r in rows {
            // The newest reading of a commit wins (the include patterns may have changed).
            out.entry(r.get::<_, String>(0))
                .or_insert(r.get::<_, i64>(1));
        }
        Ok(out)
    }

    /// How many matches an AI played.
    pub fn match_count(&mut self, ai_id: i64) -> Result<i64, Error> {
        Ok(self
            .client
            .query_one(
                "SELECT count(*) FROM matches WHERE ai_a = $1 OR ai_b = $1",
                &[&ai_id],
            )?
            .get(0))
    }

    // ---- gates and the accepted lineage ----

    /// Creates a running gate.
    pub fn create_gate(&mut self, g: &NewGate) -> Result<i64, Error> {
        Ok(self
            .client
            .query_one(
                "INSERT INTO gates (name, candidate, candidate_rev, candidate_commit, baseline,
                     suite_ids, params, status)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, 'running') RETURNING id",
                &[
                    &g.name,
                    &g.candidate,
                    &g.candidate_rev,
                    &g.candidate_commit,
                    &g.baseline,
                    &g.suite_ids,
                    &g.params,
                ],
            )?
            .get(0))
    }

    /// Records a gate's matches so far.
    pub fn set_gate_matches(&mut self, id: i64, match_ids: &[i64]) -> Result<(), Error> {
        self.client.execute(
            "UPDATE gates SET match_ids = $2 WHERE id = $1",
            &[&id, &match_ids],
        )?;
        Ok(())
    }

    /// Ends a gate.
    pub fn finish_gate(
        &mut self,
        id: i64,
        status: GateStatus,
        match_ids: &[i64],
        summary: &Value,
    ) -> Result<(), Error> {
        self.client.execute(
            "UPDATE gates SET status = $2, match_ids = $3, summary = $4, finished_at = now()
             WHERE id = $1",
            &[&id, &status.as_str(), &match_ids, summary],
        )?;
        Ok(())
    }

    /// A gate.
    pub fn gate(&mut self, id: i64) -> Result<GateRecord, Error> {
        self.client
            .query_opt(&format!("{GATE_SELECT} WHERE g.id = $1"), &[&id])?
            .map(|r| gate_record(&r))
            .ok_or_else(|| Error::NotFound(format!("gate #{id}")))
    }

    /// Gates, newest first: of a lineage and/or of a candidate.
    pub fn gates(
        &mut self,
        name: Option<&str>,
        candidate: Option<i64>,
        limit: i64,
    ) -> Result<Vec<GateRecord>, Error> {
        Ok(self
            .client
            .query(
                &format!(
                    "{GATE_SELECT} WHERE ($1::text IS NULL OR g.name = $1)
                       AND ($2::bigint IS NULL OR g.candidate = $2)
                     ORDER BY g.id DESC LIMIT $3"
                ),
                &[&name, &candidate, &limit],
            )?
            .iter()
            .map(gate_record)
            .collect())
    }

    /// Records `ai_id` as the new accepted version of lineage `name`.
    pub fn accept(
        &mut self,
        name: &str,
        ai_id: i64,
        commit: Option<&str>,
        gate_id: Option<i64>,
        match_ids: &[i64],
        note: Option<&str>,
    ) -> Result<AcceptedRecord, Error> {
        validate_name(name)?;
        let id: i64 = self
            .client
            .query_one(
                "INSERT INTO ai_accepted (name, ai_id, commit_hash, gate_id, match_ids, note)
                 VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
                &[&name, &ai_id, &commit, &gate_id, &match_ids, &note],
            )?
            .get(0);
        let row = self
            .client
            .query_one(&format!("{ACCEPTED_SELECT} WHERE x.id = $1"), &[&id])?;
        Ok(accepted_record(&row))
    }

    /// The accepted versions of a lineage, newest (the current baseline) first.
    pub fn accepted(&mut self, name: &str) -> Result<Vec<AcceptedRecord>, Error> {
        Ok(self
            .client
            .query(
                &format!("{ACCEPTED_SELECT} WHERE x.name = $1 ORDER BY x.id DESC"),
                &[&name],
            )?
            .iter()
            .map(accepted_record)
            .collect())
    }
}
