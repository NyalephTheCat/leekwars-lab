//! Records the engine version this crate is built against (B-004): for every repository
//! providing `leekwars-*` or `leekscript-*` crates to the build, its crate versions, its commit
//! (from the git source, or the local checkout with a dirty flag) and a hash of the crates'
//! sources; plus the compiler and the target. Exposed as `LAB_ENGINE_COMPONENTS` (JSON).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LAB_ENGINE_COMPONENTS_OVERRIDE");
    let components = match std::env::var("LAB_ENGINE_COMPONENTS_OVERRIDE") {
        Ok(v) => v,
        Err(_) => components().unwrap_or_else(|e| {
            println!("cargo:warning=engine version unknown: {e}");
            json!({ "error": e, "rustc": rustc(), "target": env("TARGET") }).to_string()
        }),
    };
    println!("cargo:rustc-env=LAB_ENGINE_COMPONENTS={components}");
}

fn env(name: &str) -> String {
    std::env::var(name).unwrap_or_default()
}

fn rustc() -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    run(Command::new(rustc).arg("--version")).unwrap_or_default()
}

fn run(cmd: &mut Command) -> Option<String> {
    let out = cmd.output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// A repository's share of the build.
#[derive(Default)]
struct Repo {
    crates: BTreeMap<String, String>,
    commit: Option<String>,
    dirty: bool,
    dirs: Vec<PathBuf>,
}

fn components() -> Result<String, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let manifest = Path::new(&env("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--filter-platform",
        ])
        .arg(env("TARGET"))
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let meta: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
    let mut repos: BTreeMap<String, Repo> = BTreeMap::new();
    for p in meta["packages"].as_array().into_iter().flatten() {
        let name = p["name"].as_str().unwrap_or_default();
        if !(name.starts_with("leekwars-") || name.starts_with("leekscript-")) {
            continue;
        }
        let dir = Path::new(p["manifest_path"].as_str().unwrap_or_default())
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let (repo_name, commit, dirty) = match p["source"].as_str() {
            // git+https://github.com/<owner>/<repo>?tag=v0.1.1#<commit>
            Some(src) if src.starts_with("git+") => {
                let url = src.trim_start_matches("git+");
                let base = url.split(['?', '#']).next().unwrap_or(url);
                let repo = base.rsplit('/').next().unwrap_or(base).to_owned();
                let commit = src.rsplit_once('#').map(|(_, c)| c.to_owned());
                (repo, commit, false)
            }
            Some(src) => (src.to_owned(), None, false),
            None => {
                let top = run(Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(["rev-parse", "--show-toplevel"]));
                let repo = top
                    .as_deref()
                    .and_then(|t| Path::new(t).file_name())
                    .map_or_else(|| "local".to_owned(), |n| n.to_string_lossy().into_owned());
                let commit = run(Command::new("git")
                    .arg("-C")
                    .arg(&dir)
                    .args(["rev-parse", "HEAD"]));
                let dirty = run(Command::new("git").arg("-C").arg(&dir).args([
                    "status",
                    "--porcelain",
                    "--",
                    ".",
                ]))
                .is_some_and(|s| !s.is_empty());
                (repo, commit, dirty)
            }
        };
        let repo = repos.entry(repo_name).or_default();
        repo.crates.insert(
            name.to_owned(),
            p["version"].as_str().unwrap_or_default().to_owned(),
        );
        repo.commit = repo.commit.take().or(commit);
        repo.dirty |= dirty;
        repo.dirs.push(dir);
    }
    let mut list = Vec::new();
    for (name, mut repo) in repos {
        repo.dirs.sort();
        let mut h = Sha256::new();
        for dir in &repo.dirs {
            for sub in ["Cargo.toml", "build.rs", "src"] {
                let path = dir.join(sub);
                if path.exists() {
                    println!("cargo:rerun-if-changed={}", path.display());
                }
                hash_tree(&path, dir, &mut h);
            }
        }
        let digest = h.finalize();
        let mut source_hash = String::new();
        for b in &digest[..8] {
            let _ = write!(source_hash, "{b:02x}");
        }
        list.push(json!({
            "repo": name,
            "crates": repo.crates,
            "commit": repo.commit,
            "dirty": repo.dirty,
            "source_hash": source_hash,
        }));
    }
    Ok(json!({ "repos": list, "rustc": rustc(), "target": env("TARGET") }).to_string())
}

/// Hashes a file or every file under a directory, by path relative to `base`, in path order.
fn hash_tree(path: &Path, base: &Path, h: &mut Sha256) {
    if path.is_file() {
        if let Ok(bytes) = std::fs::read(path) {
            let rel = path.strip_prefix(base).unwrap_or(path);
            h.update(rel.to_string_lossy().as_bytes());
            h.update([0]);
            h.update((bytes.len() as u64).to_le_bytes());
            h.update(&bytes);
        }
    } else if path.is_dir() {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        entries.sort();
        for e in entries {
            hash_tree(&e, base, h);
        }
    }
}
