//! Content-addressed AI bundles: every file of an AI, frozen.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Error;

/// An AI as the lab stores it: every file (by path relative to the AI's root folder), the
/// entry file, the LeekScript version and strict mode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiBundle {
    /// Files by relative path (`/`-separated).
    pub files: BTreeMap<String, String>,
    /// Entry file path.
    pub entry: String,
    /// LeekScript version (1–5).
    pub version: u8,
    /// Strict mode.
    pub strict: bool,
}

/// SHA-256 of bytes, as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    s
}

impl AiBundle {
    /// Reads every file under `dir` (hidden files and folders skipped; files must be UTF-8).
    /// The version and strict flag come from the entry file's pragmas (`// @version:N`,
    /// default 4, and `// @strict`) unless given.
    pub fn from_dir(
        dir: &Path,
        entry: &str,
        version: Option<u8>,
        strict: Option<bool>,
    ) -> Result<Self, Error> {
        let mut files = BTreeMap::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            let entries = std::fs::read_dir(&d).map_err(|e| Error::io(&d, e))?;
            for entry in entries {
                let path = entry.map_err(|e| Error::io(&d, e))?.path();
                let hidden = path
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with('.'));
                if hidden {
                    continue;
                }
                if path.is_dir() {
                    stack.push(path);
                } else if path.is_file() {
                    let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
                    let rel = path
                        .strip_prefix(dir)
                        .unwrap_or(&path)
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy())
                        .collect::<Vec<_>>()
                        .join("/");
                    files.insert(rel, text);
                }
            }
        }
        Self::from_files(files, entry, version, strict, &dir.display().to_string())
    }

    /// A bundle of `files` (relative `/`-separated paths), with the version and strict flag
    /// of [`AiBundle::from_dir`]. `origin` names where the files come from, for errors.
    pub fn from_files(
        files: BTreeMap<String, String>,
        entry: &str,
        version: Option<u8>,
        strict: Option<bool>,
        origin: &str,
    ) -> Result<Self, Error> {
        let Some(main) = files.get(entry) else {
            return Err(Error::Invalid(format!(
                "entry `{entry}` is not among the {} files of {origin}",
                files.len(),
            )));
        };
        let version = version.unwrap_or_else(|| pragma_version(main).unwrap_or(4));
        let strict = strict.unwrap_or_else(|| main.lines().any(|l| l.trim() == "// @strict"));
        Ok(AiBundle {
            files,
            entry: entry.to_owned(),
            version,
            strict,
        })
    }

    /// The bundle's hash: SHA-256 (hex) of its canonical form — `lsai-bundle-v1`, then the
    /// entry, the version, the strict flag and every (path, SHA-256 of the content) in path
    /// order, each field NUL-terminated.
    pub fn hash(&self) -> String {
        let mut h = Sha256::new();
        for part in [
            "lsai-bundle-v1",
            &self.entry,
            &self.version.to_string(),
            if self.strict { "strict" } else { "loose" },
        ] {
            h.update(part.as_bytes());
            h.update([0]);
        }
        for (path, text) in &self.files {
            h.update(path.as_bytes());
            h.update([0]);
            h.update(sha256_hex(text.as_bytes()).as_bytes());
            h.update([0]);
        }
        hex(&h.finalize())
    }

    /// Total size of the files in bytes.
    pub fn size(&self) -> usize {
        self.files.values().map(String::len).sum()
    }
}

/// `// @version:N` in the first lines of a file.
fn pragma_version(text: &str) -> Option<u8> {
    text.lines().take(20).find_map(|l| {
        l.trim()
            .strip_prefix("// @version:")
            .and_then(|v| v.trim().parse().ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(files: &[(&str, &str)]) -> AiBundle {
        AiBundle {
            files: files
                .iter()
                .map(|(p, t)| ((*p).to_owned(), (*t).to_owned()))
                .collect(),
            entry: "main.ls".into(),
            version: 4,
            strict: false,
        }
    }

    #[test]
    fn hash_is_content_addressed() {
        let a = bundle(&[("main.ls", "include('u.ls')"), ("u.ls", "var x = 1")]);
        let b = bundle(&[("u.ls", "var x = 1"), ("main.ls", "include('u.ls')")]);
        assert_eq!(a.hash(), b.hash());
        assert_eq!(a.hash().len(), 64);
        let c = bundle(&[("main.ls", "include('u.ls')"), ("u.ls", "var x = 2")]);
        assert_ne!(a.hash(), c.hash());
        let mut d = a.clone();
        d.strict = true;
        assert_ne!(a.hash(), d.hash());
    }

    #[test]
    fn reads_a_folder_with_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("lib")).unwrap();
        std::fs::write(
            dir.path().join("main.ls"),
            "// @version:3\n// @strict\ninclude('lib/u.ls')",
        )
        .unwrap();
        std::fs::write(dir.path().join("lib/u.ls"), "var x").unwrap();
        std::fs::write(dir.path().join(".lw-ai-root"), "").unwrap();
        let b = AiBundle::from_dir(dir.path(), "main.ls", None, None).unwrap();
        assert_eq!(b.files.keys().collect::<Vec<_>>(), ["lib/u.ls", "main.ls"]);
        assert_eq!((b.version, b.strict), (3, true));
        let b = AiBundle::from_dir(dir.path(), "main.ls", Some(4), Some(false)).unwrap();
        assert_eq!((b.version, b.strict), (4, false));
        assert!(AiBundle::from_dir(dir.path(), "nope.ls", None, None).is_err());
    }
}
