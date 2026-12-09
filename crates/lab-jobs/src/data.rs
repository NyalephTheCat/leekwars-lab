//! Game data for workers: the coordinator stores the `data/get-all` bytes of its data version
//! in the ledger (a blob whose hash is the version's `data_sha256`); a worker loads them once
//! and caches them on disk by hash.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use lab_arena::GameData;
use lab_ledger::{Ledger, sha256_hex};

use crate::Error;

/// The `data/get-all` bytes behind a loaded game data (a JSON file, or the snapshot's
/// decompressed `data/get-all`), checked against its version's hash.
pub fn data_bytes(data: &GameData) -> Result<Vec<u8>, Error> {
    let bytes = if data.path.is_file() {
        std::fs::read(&data.path).map_err(|e| Error::io(&data.path, e))?
    } else {
        use leekwars_data::snapshot::{DATA_FILE, SnapshotDir};
        SnapshotDir::open(&data.path)
            .and_then(|dir| dir.read(DATA_FILE))
            .map_err(|e| Error::io(&data.path, e))?
    };
    let hash = sha256_hex(&bytes);
    if hash != data.version.data_sha256 {
        return Err(Error::Invalid(format!(
            "game data {}: its bytes hash to {hash}, its version says {}",
            data.path.display(),
            data.version.data_sha256
        )));
    }
    Ok(bytes)
}

/// Game data versions a worker has loaded, by data version row; files cached in a folder.
pub struct DataCache {
    dir: PathBuf,
    loaded: HashMap<i32, GameData>,
}

impl std::fmt::Debug for DataCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataCache")
            .field("dir", &self.dir)
            .field("loaded", &self.loaded.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl DataCache {
    /// A cache keeping files in `dir` (created when needed).
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        DataCache {
            dir: dir.into(),
            loaded: HashMap::new(),
        }
    }

    /// The game data of a data version: from memory, else the disk cache, else the ledger.
    pub fn get(&mut self, ledger: &mut Ledger, data_version_id: i32) -> Result<&GameData, Error> {
        if !self.loaded.contains_key(&data_version_id) {
            let data = self.load(ledger, data_version_id)?;
            self.loaded.insert(data_version_id, data);
        }
        Ok(&self.loaded[&data_version_id])
    }

    fn load(&self, ledger: &mut Ledger, id: i32) -> Result<GameData, Error> {
        let (version, blob) = ledger.data_version(id)?;
        let sha = &version.data_sha256;
        if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::Invalid(format!(
                "data version {}: not a SHA-256 ({sha})",
                version.key()
            )));
        }
        let file = self.dir.join(format!("{sha}.json"));
        let cached = std::fs::read(&file).ok().filter(|b| sha256_hex(b) == *sha);
        let bytes = match cached {
            Some(b) => b,
            None => {
                let hash = blob.ok_or_else(|| {
                    Error::Invalid(format!(
                        "data version {} has no game data in the ledger (its coordinator \
                         uploads it when it queues jobs)",
                        version.key()
                    ))
                })?;
                let bytes = ledger.blob(&hash)?;
                write_atomically(&file, &bytes)?;
                bytes
            }
        };
        let catalog = leekwars_scenario::catalog_from_json(&bytes)
            .map_err(|e| Error::Invalid(format!("data version {}: {e}", version.key())))?;
        Ok(GameData {
            catalog,
            version,
            path: file,
        })
    }
}

/// Writes next to the target and renames, so a concurrent reader never sees half a file.
fn write_atomically(file: &Path, bytes: &[u8]) -> Result<(), Error> {
    let dir = file
        .parent()
        .ok_or_else(|| Error::Invalid(format!("{}: no parent folder", file.display())))?;
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir, e))?;
    let tmp = dir.join(format!(
        ".{}.{}.tmp",
        file.file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default(),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes).map_err(|e| Error::io(&tmp, e))?;
    std::fs::rename(&tmp, file).map_err(|e| Error::io(file, e))
}
