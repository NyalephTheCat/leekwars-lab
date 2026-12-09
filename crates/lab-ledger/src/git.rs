//! AIs read from git repositories (B-029): references to a revision, repositories registered
//! under a name, and the files of a revision read with the `git` command — `git ls-tree` and
//! `git cat-file`, never a checkout — so any commit of an AI can play.
//!
//! - `git:<path>@<rev>` (`@<rev>` optional, default `HEAD`): the repository containing `<path>`;
//! - `<name>@<rev>`: a repository registered under `<name>` ([`RepoConfig`],
//!   `Ledger::put_repo`);
//! - `<rev>` is anything `git rev-parse` takes (`HEAD`, `HEAD~3`, `v1`, `a1b2c3d`, a branch),
//!   or [`WORKTREE`] (the files on disk, committed or not, minus ignored ones), or for a
//!   registered name [`ACCEPTED`] (the last version accepted by `lab gate`).
//!
//! The AI's files are those under the repository's AI root (the folder registered, relative to
//! the top of the repository) whose path matches one of the include patterns (default
//! `**/*.ls`), plus the entry file; hidden files are skipped, as in `lab ai add`. Two commits
//! with the same such files give the same bundle.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::{AiBundle, Error};

/// The revision keyword for the working tree (uncommitted files included).
pub const WORKTREE: &str = "worktree";
/// The revision keyword for the last accepted version of a registered AI.
pub const ACCEPTED: &str = "accepted";
/// The include patterns of a repository registered without any.
pub const DEFAULT_INCLUDE: &[&str] = &["**/*.ls"];

/// A reference to an AI in a git repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GitRef {
    /// `<name>@<rev>`: a registered repository.
    Named {
        /// Registered name.
        name: String,
        /// Revision.
        rev: String,
    },
    /// `git:<path>[@<rev>]`: the repository at a path.
    Path {
        /// Path (a repository or a folder inside one).
        path: String,
        /// Revision.
        rev: String,
    },
}

impl GitRef {
    /// Parses a reference: `None` when it is not a git reference (no `git:` prefix and no
    /// `@`), an error when it is one but malformed.
    pub fn parse(reference: &str) -> Result<Option<Self>, Error> {
        if let Some(rest) = reference.strip_prefix("git:") {
            // The last `@` not opening a reflog selector (`HEAD@{1}`) separates the revision.
            let split = rest
                .match_indices('@')
                .rev()
                .map(|(i, _)| i)
                .find(|&i| !rest[i + 1..].starts_with('{'));
            let (path, rev) = match split {
                Some(i) => (&rest[..i], &rest[i + 1..]),
                None => (rest, "HEAD"),
            };
            if path.is_empty() || rev.is_empty() {
                return Err(Error::Invalid(format!(
                    "`{reference}`: expected git:<path>@<revision>"
                )));
            }
            return Ok(Some(GitRef::Path {
                path: path.to_owned(),
                rev: rev.to_owned(),
            }));
        }
        let Some((name, rev)) = reference.split_once('@') else {
            return Ok(None);
        };
        if name.is_empty() || rev.is_empty() || name.starts_with('#') {
            return Err(Error::Invalid(format!(
                "`{reference}`: expected <name>@<revision> (a registered repository) or \
                 git:<path>@<revision>"
            )));
        }
        Ok(Some(GitRef::Named {
            name: name.to_owned(),
            rev: rev.to_owned(),
        }))
    }

    /// The revision.
    pub fn rev(&self) -> &str {
        match self {
            GitRef::Named { rev, .. } | GitRef::Path { rev, .. } => rev,
        }
    }
}

/// How an AI is read from a repository: where, its entry, which files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    /// Registered name (for an unregistered `git:` path: the folder's name).
    pub name: String,
    /// Top of the repository's working tree (absolute).
    pub path: PathBuf,
    /// The AI's root folder relative to `path` (`/`-separated; empty: the top).
    pub root: String,
    /// Entry file, relative to the root.
    pub entry: String,
    /// Patterns of the AI's files, relative to the root (`*`, `?` within a path segment,
    /// `**` for any number of segments).
    pub include: Vec<String>,
    /// LeekScript version (default: the entry's `// @version:N`, else 4).
    pub version: Option<u8>,
    /// Strict mode (default: `// @strict` in the entry).
    pub strict: Option<bool>,
}

impl RepoConfig {
    /// The configuration of the repository containing `dir` (a repository or a folder inside
    /// one, which becomes the AI root), with the default include patterns.
    pub fn locate(name: &str, dir: &Path, entry: &str) -> Result<Self, Error> {
        let dir = dir.canonicalize().map_err(|e| Error::io(dir, e))?;
        let out = git(&dir, &["rev-parse", "--show-toplevel", "--show-prefix"])?;
        let mut lines = out.lines();
        let top = lines.next().unwrap_or_default();
        let prefix = lines.next().unwrap_or_default().trim_end_matches('/');
        if top.is_empty() {
            return Err(Error::Invalid(format!(
                "{}: not inside a git working tree",
                dir.display()
            )));
        }
        Ok(RepoConfig {
            name: name.to_owned(),
            path: PathBuf::from(top),
            root: prefix.to_owned(),
            entry: entry.to_owned(),
            include: DEFAULT_INCLUDE.iter().map(|s| (*s).to_owned()).collect(),
            version: None,
            strict: None,
        })
    }

    /// The AI root's absolute path.
    pub fn root_path(&self) -> PathBuf {
        if self.root.is_empty() {
            self.path.clone()
        } else {
            self.path.join(&self.root)
        }
    }

    /// The path relative to the root of a repository path, when it is one of the AI's files.
    fn select(&self, repo_path: &str) -> Option<String> {
        let rel = if self.root.is_empty() {
            repo_path
        } else {
            repo_path.strip_prefix(&self.root)?.strip_prefix('/')?
        };
        if rel.split('/').any(|c| c.starts_with('.')) {
            return None;
        }
        (rel == self.entry || self.include.iter().any(|p| glob_match(p, rel)))
            .then(|| rel.to_owned())
    }

    /// `git log` pathspecs of the AI's files.
    fn pathspecs(&self) -> Vec<String> {
        let prefix = if self.root.is_empty() {
            String::new()
        } else {
            format!("{}/", self.root)
        };
        let mut specs: Vec<String> = self
            .include
            .iter()
            .map(|p| format!(":(glob){prefix}{p}"))
            .collect();
        specs.push(format!(":(literal){prefix}{}", self.entry));
        specs
    }
}

/// A commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    /// Full hash.
    pub hash: String,
    /// Committer date (ISO 8601).
    pub date: String,
    /// First line of the message.
    pub subject: String,
}

impl Commit {
    /// The hash's first 7 digits.
    pub fn short(&self) -> &str {
        &self.hash[..self.hash.len().min(7)]
    }
}

/// Where a bundle read from git comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Revision {
    /// The commit (for the working tree: `HEAD`).
    pub commit: Commit,
    /// The files are the working tree's, which differ from the commit's.
    pub dirty: bool,
}

/// Reads the AI's files at `rev` ([`WORKTREE`]: the working tree) and bundles them.
pub fn read_revision(cfg: &RepoConfig, rev: &str) -> Result<(AiBundle, Revision), Error> {
    let worktree = rev == WORKTREE;
    let commit = resolve(&cfg.path, if worktree { "HEAD" } else { rev })?;
    let mut files = BTreeMap::new();
    if worktree {
        let listing = git(
            &cfg.path,
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--full-name",
            ],
        )?;
        for path in listing.split('\0').filter(|p| !p.is_empty()) {
            let Some(rel) = cfg.select(path) else {
                continue;
            };
            let file = cfg.path.join(path);
            match std::fs::read(&file) {
                Ok(bytes) => {
                    files.insert(rel, utf8(bytes, path)?);
                }
                // Deleted but not staged.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(Error::io(&file, e)),
            }
        }
    } else {
        let listing = git(
            &cfg.path,
            &["ls-tree", "-r", "-z", "--full-tree", &commit.hash],
        )?;
        let mut wanted = Vec::new();
        for line in listing.split('\0').filter(|l| !l.is_empty()) {
            // `<mode> <type> <object>\t<path>`
            let Some((meta, path)) = line.split_once('\t') else {
                continue;
            };
            let mut meta = meta.split(' ');
            let (mode, kind, object) = (meta.next(), meta.next(), meta.next());
            if kind != Some("blob") || mode == Some("120000") {
                continue;
            }
            if let (Some(rel), Some(object)) = (cfg.select(path), object) {
                wanted.push((rel, object.to_owned(), path.to_owned()));
            }
        }
        let objects: Vec<&str> = wanted.iter().map(|(_, o, _)| o.as_str()).collect();
        for ((rel, _, path), bytes) in wanted.iter().zip(cat_blobs(&cfg.path, &objects)?) {
            files.insert(rel.clone(), utf8(bytes, path)?);
        }
    }
    let origin = format!("{}@{rev} ({})", cfg.name, commit.short());
    let bundle = AiBundle::from_files(files, &cfg.entry, cfg.version, cfg.strict, &origin)?;
    let dirty = worktree && {
        let (head, _) = read_revision(cfg, &commit.hash)?;
        head != bundle
    };
    Ok((bundle, Revision { commit, dirty }))
}

/// The commit `rev` names.
pub fn resolve(repo: &Path, rev: &str) -> Result<Commit, Error> {
    let spec = format!("{rev}^{{commit}}");
    let out = git(
        repo,
        &[
            "log",
            "-1",
            "--no-walk",
            "--format=%H%x00%cI%x00%s",
            "--end-of-options",
            &spec,
            "--",
        ],
    )?;
    parse_commits(&out)
        .into_iter()
        .next()
        .ok_or_else(|| Error::NotFound(format!("revision `{rev}` in {}", repo.display())))
}

/// The commits reachable from `from` (newest first) that change the AI's files, at most
/// `limit`.
pub fn history(cfg: &RepoConfig, from: &str, limit: usize) -> Result<Vec<Commit>, Error> {
    let start = resolve(&cfg.path, from)?;
    let n = format!("-n{limit}");
    let mut args = vec![
        "log",
        n.as_str(),
        "--format=%H%x00%cI%x00%s",
        start.hash.as_str(),
        "--",
    ];
    let specs = cfg.pathspecs();
    args.extend(specs.iter().map(String::as_str));
    Ok(parse_commits(&git(&cfg.path, &args)?))
}

/// Whether the working tree's AI files differ from `HEAD`'s.
pub fn worktree_dirty(cfg: &RepoConfig) -> Result<bool, Error> {
    Ok(read_revision(cfg, WORKTREE)?.1.dirty)
}

fn parse_commits(out: &str) -> Vec<Commit> {
    out.lines()
        .filter_map(|l| {
            let mut parts = l.splitn(3, '\0');
            let hash = parts.next()?.trim();
            if hash.len() < 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            Some(Commit {
                hash: hash.to_owned(),
                date: parts.next().unwrap_or_default().to_owned(),
                subject: parts.next().unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

fn utf8(bytes: Vec<u8>, path: &str) -> Result<String, Error> {
    String::from_utf8(bytes).map_err(|_| Error::Invalid(format!("{path}: not UTF-8")))
}

/// Runs `git -C repo args…` and returns its standard output.
fn git(repo: &Path, args: &[&str]) -> Result<String, Error> {
    let out = git_command(repo)
        .args(args)
        .output()
        .map_err(|e| Error::Invalid(format!("running git: {e}")))?;
    if !out.status.success() {
        return Err(Error::Invalid(format!(
            "git {} ({}): {}",
            args.first().unwrap_or(&""),
            repo.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    String::from_utf8(out.stdout).map_err(|_| Error::Invalid("git output is not UTF-8".into()))
}

fn git_command(repo: &Path) -> Command {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(repo)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    c
}

/// The contents of blobs, in order, through one `git cat-file --batch`.
fn cat_blobs(repo: &Path, objects: &[&str]) -> Result<Vec<Vec<u8>>, Error> {
    if objects.is_empty() {
        return Ok(Vec::new());
    }
    let mut child = git_command(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Invalid(format!("running git: {e}")))?;
    let input: String = objects.iter().map(|o| format!("{o}\n")).collect();
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::Invalid("git cat-file: no stdin".into()))?;
    // Written from a thread: git's output could fill its pipe before it read all the input.
    let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let out = child
        .wait_with_output()
        .map_err(|e| Error::Invalid(format!("git cat-file: {e}")))?;
    let _ = writer.join();
    if !out.status.success() {
        return Err(Error::Invalid(format!(
            "git cat-file: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    // `<object> <type> <size>\n<content>\n` per object.
    let data = out.stdout;
    let mut pos = 0;
    let mut blobs = Vec::with_capacity(objects.len());
    for object in objects {
        let end = data[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|i| pos + i)
            .ok_or_else(|| Error::Invalid(format!("git cat-file: truncated at {object}")))?;
        let header = String::from_utf8_lossy(&data[pos..end]).into_owned();
        let size: usize = header
            .split(' ')
            .nth(2)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| Error::Invalid(format!("git cat-file: `{header}`")))?;
        let start = end + 1;
        if start + size > data.len() {
            return Err(Error::Invalid(format!(
                "git cat-file: truncated at {object}"
            )));
        }
        blobs.push(data[start..start + size].to_vec());
        pos = start + size + 1;
    }
    Ok(blobs)
}

/// Whether `path` (`/`-separated) matches `pattern`: `*` and `?` match within a segment,
/// a `**` segment matches any number of segments (git's `:(glob)` pathspecs).
pub fn glob_match(pattern: &str, path: &str) -> bool {
    let pattern: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let path: Vec<&str> = path.split('/').collect();
    segments_match(&pattern, &path)
}

fn segments_match(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((&"**", rest)) => (0..=path.len()).any(|skip| segments_match(rest, &path[skip..])),
        Some((first, rest)) => path
            .split_first()
            .is_some_and(|(seg, tail)| segment_match(first, seg) && segments_match(rest, tail)),
    }
}

fn segment_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Iterative wildcard matching with backtracking on the last `*`.
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && (p[i] == '?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_references() {
        assert_eq!(GitRef::parse("verdant").unwrap(), None);
        assert_eq!(GitRef::parse("#12").unwrap(), None);
        assert_eq!(
            GitRef::parse("sprout@HEAD~3").unwrap(),
            Some(GitRef::Named {
                name: "sprout".into(),
                rev: "HEAD~3".into()
            })
        );
        assert_eq!(
            GitRef::parse("git:/a/b@v1").unwrap(),
            Some(GitRef::Path {
                path: "/a/b".into(),
                rev: "v1".into()
            })
        );
        assert_eq!(
            GitRef::parse("git:../x").unwrap(),
            Some(GitRef::Path {
                path: "../x".into(),
                rev: "HEAD".into()
            })
        );
        assert_eq!(
            GitRef::parse("git:/r@main@{1}").unwrap().unwrap().rev(),
            "main@{1}"
        );
        assert!(GitRef::parse("sprout@").is_err());
        assert!(GitRef::parse("@HEAD").is_err());
        assert!(GitRef::parse("git:@HEAD").is_err());
    }

    #[test]
    fn globs() {
        assert!(glob_match("**/*.ls", "main.ls"));
        assert!(glob_match("**/*.ls", "lib/deep/u.ls"));
        assert!(!glob_match("**/*.ls", "docs/design.md"));
        assert!(glob_match("*.ls", "main.ls"));
        assert!(!glob_match("*.ls", "lib/u.ls"));
        assert!(glob_match("lib/**", "lib/a/b.txt"));
        assert!(glob_match("l?b/*_x.ls", "lib/a_b_x.ls"));
        assert!(!glob_match("lib/*.ls", "lib/a/b.ls"));
    }

    #[test]
    fn selects_the_ai_files() {
        let cfg = RepoConfig {
            name: "x".into(),
            path: PathBuf::from("/r"),
            root: "ai".into(),
            entry: "main".into(),
            include: vec!["**/*.ls".into()],
            version: None,
            strict: None,
        };
        assert_eq!(cfg.select("ai/main").as_deref(), Some("main"));
        assert_eq!(cfg.select("ai/lib/u.ls").as_deref(), Some("lib/u.ls"));
        assert_eq!(cfg.select("ai/.hidden/u.ls"), None);
        assert_eq!(cfg.select("other/u.ls"), None);
        assert_eq!(cfg.select("aix/u.ls"), None);
        assert_eq!(cfg.select("ai/README.md"), None);
    }
}
