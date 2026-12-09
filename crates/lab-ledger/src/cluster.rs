//! PostgreSQL clusters owned by the user (D-038): the persistent ledger cluster under
//! `~/.local/share/leekwars/pg`, and throwaway clusters for tests ([`TempCluster`]).
//!
//! A cluster directory holds `data/` (the `initdb` cluster), `run/` (its unix socket, mode
//! 0700), `postgres.log` and, when it listens on TCP, `password` (the `lab` role's password,
//! mode 0600). Local connections go through the socket (trust: only the owner can reach it);
//! TCP connections need the password (SCRAM). Nothing needs root.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::Error;

/// The superuser role of lab clusters.
pub const SUPERUSER: &str = "lab";
/// The ledger's database.
pub const DATABASE: &str = "leekwars";
/// The port of the user-level cluster (D-038).
pub const DEFAULT_PORT: u16 = 5433;

/// Where the PostgreSQL server binaries are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PgBin {
    dir: PathBuf,
}

impl PgBin {
    /// Finds `initdb` and `pg_ctl`: `$LEEKWARS_PG_BIN`, then `PATH`, then the Debian/Ubuntu
    /// layout (`/usr/lib/postgresql/<major>/bin`, highest major first), then
    /// `/usr/local/pgsql/bin`.
    pub fn find() -> Option<Self> {
        let usable = |dir: &Path| dir.join("initdb").is_file() && dir.join("pg_ctl").is_file();
        if let Some(dir) = std::env::var_os("LEEKWARS_PG_BIN") {
            let dir = PathBuf::from(dir);
            return usable(&dir).then_some(PgBin { dir });
        }
        let mut candidates: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        let mut debian: Vec<(u32, PathBuf)> = std::fs::read_dir("/usr/lib/postgresql")
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let major = e.file_name().to_string_lossy().parse().ok()?;
                Some((major, e.path().join("bin")))
            })
            .collect();
        debian.sort_by_key(|d| std::cmp::Reverse(d.0));
        candidates.extend(debian.into_iter().map(|(_, p)| p));
        candidates.push(PathBuf::from("/usr/local/pgsql/bin"));
        candidates
            .into_iter()
            .find(|d| usable(d))
            .map(|dir| PgBin { dir })
    }

    /// A tool of this installation.
    pub fn tool(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Whether a cluster runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No cluster in the directory.
    Missing,
    /// Initialised, not running.
    Stopped,
    /// Running.
    Running,
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Status::Missing => "not initialised",
            Status::Stopped => "stopped",
            Status::Running => "running",
        })
    }
}

/// A user-owned cluster in a directory.
#[derive(Clone, Debug)]
pub struct Cluster {
    root: PathBuf,
    port: u16,
    tcp: bool,
    bin: PgBin,
}

impl Cluster {
    /// The user-level ledger cluster's directory: `$XDG_DATA_HOME/leekwars/pg`, by default
    /// `~/.local/share/leekwars/pg`.
    pub fn default_root() -> Result<PathBuf, Error> {
        let base = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
            Some(d) => PathBuf::from(d),
            None => std::env::var_os("HOME")
                .map(|h| PathBuf::from(h).join(".local/share"))
                .ok_or_else(|| Error::Cluster("HOME is not set".into()))?,
        };
        Ok(base.join("leekwars/pg"))
    }

    /// The cluster in `root` listening on `port` (TCP on localhost when `tcp`, else only the
    /// unix socket). Fails when no PostgreSQL binaries are found.
    pub fn new(root: impl Into<PathBuf>, port: u16, tcp: bool) -> Result<Self, Error> {
        let bin = PgBin::find().ok_or_else(|| {
            Error::Cluster(
                "PostgreSQL server binaries (initdb, pg_ctl) not found: install PostgreSQL or set \
                 LEEKWARS_PG_BIN to their directory"
                    .into(),
            )
        })?;
        Ok(Cluster {
            root: root.into(),
            port,
            tcp,
            bin,
        })
    }

    /// The user-level ledger cluster (D-038): default directory, port 5433, TCP on localhost.
    pub fn user() -> Result<Self, Error> {
        Self::new(Self::default_root()?, DEFAULT_PORT, true)
    }

    /// The cluster's directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The `initdb` data directory.
    pub fn data_dir(&self) -> PathBuf {
        self.root.join("data")
    }

    /// The unix socket directory.
    pub fn socket_dir(&self) -> PathBuf {
        self.root.join("run")
    }

    /// The server log.
    pub fn log_file(&self) -> PathBuf {
        self.root.join("postgres.log")
    }

    fn password_file(&self) -> PathBuf {
        self.root.join("password")
    }

    /// The port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Whether `initdb` ran.
    pub fn is_initialised(&self) -> bool {
        self.data_dir().join("PG_VERSION").is_file()
    }

    /// Creates the cluster; `false` when it already exists.
    pub fn init(&self) -> Result<bool, Error> {
        if self.is_initialised() {
            return Ok(false);
        }
        create_private_dir(&self.root)?;
        create_private_dir(&self.socket_dir())?;
        let data = self.data_dir();
        let mut cmd = Command::new(self.bin.tool("initdb"));
        cmd.arg("-D")
            .arg(&data)
            .args([
                "-U",
                SUPERUSER,
                "-E",
                "UTF8",
                "--locale=C",
                "--no-instructions",
            ])
            .arg("--auth-local=trust");
        if self.tcp {
            let pw = self.password_file();
            write_private(&pw, &random_password()?)?;
            cmd.arg("--auth-host=scram-sha-256")
                .arg(format!("--pwfile={}", pw.display()));
        } else {
            cmd.args(["--auth-host=reject", "--no-sync"]);
        }
        check(
            &cmd.output()
                .map_err(|e| Error::io(&self.bin.tool("initdb"), e))?,
            "initdb",
        )?;
        let mut conf = format!(
            "\n# leekwars-lab\nport = {}\nlisten_addresses = '{}'\nunix_socket_directories = '{}'\n\
             unix_socket_permissions = 0700\n",
            self.port,
            if self.tcp { "localhost" } else { "" },
            self.socket_dir().display().to_string().replace('\'', "''"),
        );
        if !self.tcp {
            conf.push_str("fsync = off\nsynchronous_commit = off\nfull_page_writes = off\n");
        }
        let conf_path = data.join("postgresql.conf");
        let mut text = std::fs::read_to_string(&conf_path).map_err(|e| Error::io(&conf_path, e))?;
        text.push_str(&conf);
        std::fs::write(&conf_path, text).map_err(|e| Error::io(&conf_path, e))?;
        Ok(true)
    }

    /// Whether the cluster exists and runs.
    pub fn status(&self) -> Result<Status, Error> {
        if !self.is_initialised() {
            return Ok(Status::Missing);
        }
        let out = Command::new(self.bin.tool("pg_ctl"))
            .arg("status")
            .arg("-D")
            .arg(self.data_dir())
            .output()
            .map_err(|e| Error::io(&self.bin.tool("pg_ctl"), e))?;
        Ok(if out.status.success() {
            Status::Running
        } else {
            Status::Stopped
        })
    }

    /// Starts the server and creates the ledger database; `false` when it was running.
    pub fn start(&self) -> Result<bool, Error> {
        match self.status()? {
            Status::Missing => {
                return Err(Error::Cluster(format!(
                    "no cluster in {} (run `lab db init`)",
                    self.root.display()
                )));
            }
            Status::Running => {
                self.ensure_database(DATABASE)?;
                return Ok(false);
            }
            Status::Stopped => {}
        }
        create_private_dir(&self.socket_dir())?;
        let out = Command::new(self.bin.tool("pg_ctl"))
            .arg("start")
            .arg("-D")
            .arg(self.data_dir())
            .arg("-l")
            .arg(self.log_file())
            .args(["-w", "-t", "60"])
            .output()
            .map_err(|e| Error::io(&self.bin.tool("pg_ctl"), e))?;
        check(&out, "pg_ctl start")
            .map_err(|e| Error::Cluster(format!("{e} (log: {})", self.log_file().display())))?;
        self.ensure_database(DATABASE)?;
        Ok(true)
    }

    /// Stops the server (fast shutdown); `false` when it was not running.
    pub fn stop(&self) -> Result<bool, Error> {
        self.stop_with("fast")
    }

    fn stop_with(&self, mode: &str) -> Result<bool, Error> {
        if self.status()? != Status::Running {
            return Ok(false);
        }
        let out = Command::new(self.bin.tool("pg_ctl"))
            .arg("stop")
            .arg("-D")
            .arg(self.data_dir())
            .args(["-m", mode, "-w"])
            .output()
            .map_err(|e| Error::io(&self.bin.tool("pg_ctl"), e))?;
        check(&out, "pg_ctl stop")?;
        Ok(true)
    }

    /// Connection string (key/value form, the `postgres` crate's) through the unix socket.
    pub fn conn_string(&self, database: &str) -> String {
        format!(
            "host='{}' port={} user={SUPERUSER} dbname={database}",
            self.socket_dir().display().to_string().replace('\'', "\\'"),
            self.port
        )
    }

    /// A `postgresql://` URL over TCP (for other machines through an SSH tunnel), with the
    /// password when the cluster has one.
    pub fn url(&self, database: &str) -> Result<String, Error> {
        let pw = self.password_file();
        let auth = if pw.is_file() {
            let p = std::fs::read_to_string(&pw).map_err(|e| Error::io(&pw, e))?;
            format!("{SUPERUSER}:{}", p.trim())
        } else {
            SUPERUSER.to_owned()
        };
        Ok(format!(
            "postgresql://{auth}@localhost:{}/{database}",
            self.port
        ))
    }

    /// Creates `database` if missing.
    pub fn ensure_database(&self, database: &str) -> Result<(), Error> {
        if !database
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(Error::Invalid(format!("database name `{database}`")));
        }
        let mut client = postgres::Client::connect(&self.conn_string("postgres"), postgres::NoTls)?;
        let exists = client
            .query_opt("SELECT 1 FROM pg_database WHERE datname = $1", &[&database])?
            .is_some();
        if !exists {
            client.batch_execute(&format!("CREATE DATABASE {database}"))?;
        }
        Ok(())
    }
}

/// A throwaway cluster in a temporary directory: unix socket only, no fsync, stopped and
/// deleted on drop. For tests.
#[derive(Debug)]
pub struct TempCluster {
    cluster: Cluster,
    // Dropped after the cluster is stopped (field order).
    _dir: tempfile::TempDir,
}

impl TempCluster {
    /// Creates and starts a cluster with the ledger database. `Ok(None)` when no PostgreSQL
    /// binaries are installed (tests then skip: see [`TempCluster::or_skip`]).
    pub fn start() -> Result<Option<Self>, Error> {
        if PgBin::find().is_none() {
            return Ok(None);
        }
        // Short path: unix socket paths are limited to ~100 bytes.
        let dir = tempfile::Builder::new()
            .prefix("lab-pg-")
            .tempdir_in(std::env::temp_dir())
            .map_err(|e| Error::io(&std::env::temp_dir(), e))?;
        let cluster = Cluster::new(dir.path(), free_port()?, false)?;
        cluster.init()?;
        cluster.start()?;
        Ok(Some(TempCluster { cluster, _dir: dir }))
    }

    /// [`TempCluster::start`], printing why a test is skipped when there are no binaries.
    /// Panics when the binaries exist but the cluster cannot start.
    pub fn or_skip(test: &str) -> Option<Self> {
        match Self::start() {
            Ok(Some(c)) => Some(c),
            Ok(None) => {
                eprintln!(
                    "skipping {test}: PostgreSQL server binaries not found (install PostgreSQL \
                     or set LEEKWARS_PG_BIN)"
                );
                None
            }
            Err(e) => panic!("throwaway PostgreSQL cluster: {e}"),
        }
    }

    /// Connection string of the ledger database.
    pub fn conn_string(&self) -> String {
        self.cluster.conn_string(DATABASE)
    }

    /// The cluster.
    pub fn cluster(&self) -> &Cluster {
        &self.cluster
    }
}

impl Drop for TempCluster {
    fn drop(&mut self) {
        let _ = self.cluster.stop_with("immediate");
    }
}

fn free_port() -> Result<u16, Error> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| Error::io(Path::new("127.0.0.1:0"), e))?;
    let port = l
        .local_addr()
        .map_err(|e| Error::io(Path::new("127.0.0.1:0"), e))?
        .port();
    Ok(port)
}

fn check(out: &Output, what: &str) -> Result<(), Error> {
    if out.status.success() {
        return Ok(());
    }
    Err(Error::Cluster(format!(
        "{what} failed: {}{}",
        String::from_utf8_lossy(&out.stderr).trim(),
        String::from_utf8_lossy(&out.stdout).trim()
    )))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| Error::io(path, e))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), Error> {
    Ok(())
}

fn create_private_dir(path: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(path).map_err(|e| Error::io(path, e))?;
    set_mode(path, 0o700)
}

fn write_private(path: &Path, text: &str) -> Result<(), Error> {
    std::fs::write(path, text).map_err(|e| Error::io(path, e))?;
    set_mode(path, 0o600)
}

/// 24 random bytes as hex, from the OS.
fn random_password() -> Result<String, Error> {
    use std::io::Read;
    let path = Path::new("/dev/urandom");
    let mut bytes = [0u8; 24];
    std::fs::File::open(path)
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Error::io(path, e))?;
    Ok(crate::bundle::hex(&bytes))
}
