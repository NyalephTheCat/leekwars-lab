//! Game data and engine versions of results.

use std::path::{Path, PathBuf};

use lab_ledger::{DataVersion, EngineVersion};
use leekwars_engine::catalog::Catalog;

use crate::Error;

/// The engine this crate was built against: the `leekwars-*` and `leekscript-*` repositories
/// in the build (versions, commits, dirty flags, source hashes), the compiler and the target,
/// recorded by the build script (B-004).
pub fn engine_version() -> EngineVersion {
    let components = serde_json::from_str(env!("LAB_ENGINE_COMPONENTS"))
        .unwrap_or_else(|_| serde_json::json!({ "error": "unreadable build record" }));
    EngineVersion { components }
}

/// Game data loaded for fights, with its version.
pub struct GameData {
    /// The engine's catalog.
    pub catalog: Catalog,
    /// Its version.
    pub version: DataVersion,
    /// Where it was read from.
    pub path: PathBuf,
}

impl std::fmt::Debug for GameData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GameData")
            .field("version", &self.version)
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl GameData {
    /// Loads a game data snapshot directory (one holding `snapshot.toml`), the latest snapshot
    /// of a directory of snapshots, or a plain `data/get-all` JSON file (its version is then
    /// `file` and the hash of its bytes).
    pub fn load(path: &Path) -> Result<Self, Error> {
        use leekwars_data::snapshot::SnapshotDir;
        if path.is_file() {
            let bytes =
                std::fs::read(path).map_err(|e| Error::Data(format!("{}: {e}", path.display())))?;
            let catalog = leekwars_scenario::catalog_from_json(&bytes)
                .map_err(|e| Error::Data(e.to_string()))?;
            return Ok(GameData {
                catalog,
                version: DataVersion {
                    master_version: "file".into(),
                    data_sha256: lab_ledger::sha256_hex(&bytes),
                    fetched_at: None,
                },
                path: path.to_path_buf(),
            });
        }
        let err = |e: leekwars_data::snapshot::SnapshotError| Error::Data(e.to_string());
        let dir = if path.join("snapshot.toml").is_file() {
            SnapshotDir::open(path).map_err(err)?
        } else {
            SnapshotDir::latest(path)
                .map_err(err)?
                .ok_or_else(|| Error::Data(format!("no snapshot under {}", path.display())))?
        };
        let manifest = dir.manifest();
        let data_sha256 = manifest
            .files
            .iter()
            .find(|f| f.endpoint == "data/get-all")
            .map(|f| f.sha256.clone())
            .ok_or_else(|| Error::Data("snapshot without data/get-all".into()))?;
        let catalog = Catalog::new(&dir.game_data().map_err(err)?);
        Ok(GameData {
            catalog,
            version: DataVersion {
                master_version: manifest.master_version.clone(),
                data_sha256,
                fetched_at: Some(manifest.fetched_at.clone()),
            },
            path: dir.path().to_path_buf(),
        })
    }
}
