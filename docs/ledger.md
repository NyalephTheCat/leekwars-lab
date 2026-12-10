# Ledger

The ledger is a PostgreSQL database (`leekwars`) in a cluster owned by the user (D-038):
`~/.local/share/leekwars/pg` (or `$XDG_DATA_HOME/leekwars/pg`), port **5433**, started and
stopped on demand, no system service, no sudo, deletable as a folder.

| Path | What |
|---|---|
| `data/` | the cluster (`initdb`) |
| `run/` | its unix socket (mode 0700) |
| `postgres.log` | the server log |
| `password` | password of the `lab` role for TCP connections (mode 0600) |

Local connections use the socket (trust: only the owner can open the directory); TCP listens on
`localhost` and needs the password (SCRAM), so other machines come in through an SSH tunnel:
`ssh -L 5433:localhost:5433 host`, then `lab --db "$(lab db url)" …` (or `LEEKWARS_LAB_DB`).
Any other PostgreSQL works too: pass `--db`.

`lab` starts the cluster when a command needs it and it is stopped; `lab db stop` stops it.

## Schema

Migrations are SQL files embedded in `lab-ledger` (`migrations/`), applied on connect in one
transaction under an advisory lock and recorded in `schema_migrations`.

| Table | Content |
|---|---|
| `blobs` | file contents by SHA-256 |
| `ais` | AI bundles: hash, entry file, LeekScript version, strict mode |
| `ai_files` | (AI, path) → blob |
| `ai_names`, `ai_name_history` | names pointing at bundles (movable tags) and their moves |
| `data_versions` | game data snapshots: `master_version`, SHA-256 of `data/get-all` |
| `engine_versions` | engine builds: key, description, components (JSON) |
| `suites` | resolved suites (JSON), by content hash; a name has many versions |
| `matches` | A, B, suite, versions, AI mode, threads, parameters, status, verdict, summary |
| `fights` | one row per fight: pair index, swapped, seed, fight type, AI of each side, winner (1, 2, 0 = draw), turns, operations / AI runs / most expensive run / system errors per side, wall time, data and engine versions; battle royales: `ranks`, the finishing rank of every slot's leek (side 1 = even slots; migration 7) |
| `scorecards` | computed scorecards (JSON), the matches they read, their versions (null when mixing was allowed) |
| `loadouts`, `loadout_runs`, `loadout_elites`, `loadout_scores` | loadout searches and counter-picks ([Loadouts](loadout.md)) |

### Tuning (migration 2)

| Table | Content |
|---|---|
| `tune_runs` | AI tuned (original bundle), suite, method, parameter specifications (JSON), configuration (JSON), opponents (empty: self-play), data and engine versions, AI mode, status (`running`, `tuned`, `confirmed`, `cancelled`, `failed`), tuned bundle and values, confirmation match and verdict, last error |
| `tune_iterations` | (run, iteration): first suite pair played, optimiser state after the iteration (enough to resume), fights, summary |
| `tune_candidates` | (run, iteration, index): label (`plus`, `minus`, `mean`, `sample-k`), bundle, normalised point, values, matches, pairs, score |

An iteration and its candidates are written in one transaction ([Tuning](tuning.md)).

### Distributed jobs (migration 4)

| Table | Content |
|---|---|
| `jobs` | kind (`pairs`), match, AI A and B, suite, `first_pair` and `pairs`, AI mode, the data and engine versions to play with, priority, state (`pending`, `running`, `done`, `failed`, `cancelled`), attempts and their maximum, the worker holding it and its lease end, the result (fight rows as JSON, until the coordinator stores them), error; `(match, first_pair)` unique |
| `job_workers` | worker processes: machine name, pid, engine version, threads, last heartbeat, stop time, jobs and fights done |
| `data_versions.blob_hash` | the `data/get-all` bytes of a data version (a blob), for workers on other machines |

Claims, leases, heartbeats and retries: [Distributed jobs](jobs.md).

### Planned loadout changes (migration 5)

`loadout_runs.kind` also takes `validate`: a pool test of a planned change (`lab plan test`),
its parameters (both loadouts, opponent AI, test bounds) and summary (verdict, pool Elo gain
with its interval, scores), both builds' scores in `loadout_scores` (generation −1)
([Planning under an account's means](plan.md)).

### Versions and gates (migration 6)

| Table | Content |
|---|---|
| `ai_repos` | git repositories registered under a name: path (top of the working tree), AI root inside it, entry, include patterns, LeekScript version and strict mode (null: the entry's pragmas) |
| `ai_sources` | where bundles read from git come from: (bundle, repository path, commit) with the registered name, root, whether the files are uncommitted working-tree files, commit date and subject; a bundle has one row per commit with its files |
| `gates` | regression gates: lineage name, candidate (revision and commit) and baseline bundles, suites, rules and versions (JSON), status (`running`, `accepted`, `rejected`, `inconclusive`, `unchanged`, `cancelled`, `failed`), matches, per-suite results |
| `ai_accepted` | the accepted versions of a lineage, in order: bundle, commit, the gate and its matches (none when set by hand), note |

`lab_ai_label(id)` gives an AI's display label (first name, else `<repo>@<short commit>` of its
oldest source, else the hash's first 12 digits); listings of matches, jobs, tuning and loadout
runs use it ([Versions and gates](versions.md)).

## AI bundles

`lab ai add <folder>` stores **every file** of the folder (hidden files skipped) with the entry
file, the LeekScript version and strict mode (from the entry's `// @version:N` and
`// @strict` pragmas unless given). The bundle hash is the SHA-256 of
`lsai-bundle-v1 \0 entry \0 version \0 strict|loose \0` followed by `path \0 sha256(content) \0`
for every file in path order: the same AI always maps to the same row, and matches read frozen
copies, never live files. Names (`verdant`) move to the latest bundle added under them; older
bundles stay addressable by hash prefix (`lab match e5dfe937 …`) or `#id`.

## Versions and refusal

Every fight row carries the **data version** (key `<master_version>-<12 hex of the data
hash>`) and the **engine version**. The engine version is recorded when `lab-arena` is built:
for each repository providing `leekwars-*` or `leekscript-*` crates to the build, its crate
versions, its commit (from the git source, or the local checkout plus a dirty flag) and a hash of
the crates' sources, plus the compiler and the target. Its key is the first 16 hex digits of the
SHA-256 of that record, so two builds share a key only if every engine source file is the same.

Results of different versions are not comparable (a rule fix changes fights). Queries that
aggregate fights (`Ledger::fights` with `Versions::Strict`, used by `lab results summary`,
`lab scorecard --from-ledger`, `lab matrix --from-ledger`) **fail** with the list of version
groups when the fights span more than one (data, engine) pair; `--allow-mixed` aggregates them
anyway and the stored scorecard is marked as mixed.

Fights are deterministic given (suite, pair, sides, versions): when matches replay pairs already
stored (a scorecard run twice starts at pair 0 again), aggregations keep one copy
(`lab_ledger::dedup_fights`), so repeated runs do not inflate the sample.

## Tests

Tests that need PostgreSQL create a throwaway cluster (`TempCluster`): `initdb` into a
temporary directory, socket only, no fsync, a free port, stopped and deleted on drop. The server
binaries are found through `$LEEKWARS_PG_BIN`, `PATH`, `/usr/lib/postgresql/<major>/bin`
(Debian, Ubuntu, GitHub runners) or `/usr/local/pgsql/bin`; without them the tests print why
and pass.
