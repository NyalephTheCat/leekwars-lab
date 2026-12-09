# Decisions

Local decisions of this repo. Project-wide decisions:
[leekwars-dev decisions log](https://nyalephthecat.github.io/leekwars-dev/decisions.html)
(D-005 dependencies, D-016 async only at the edges, D-020 and D-038 the ledger).

## B-001 — Synchronous PostgreSQL client (`postgres` crate) · 2026-12-09

The lab core is synchronous (D-016): fights run on a thread pool and results are written between
rounds, a few transactions per second at most. The `postgres` crate gives a blocking API over
`tokio-postgres` (it drives a private runtime internally), so no async leaks into `lab-ledger`'s
API or its callers. Rejected: `sqlx` (async-first, compile-time checked queries need a database
or offline metadata at build time), `diesel` (ORM and code generation for a dozen simple tables).
Distributed workers (`lab-jobs`) can keep the same client: `FOR UPDATE SKIP LOCKED` and leases
are plain SQL.

## B-002 — The generator is pinned by commit until it has a tag · 2026-12-09 · superseded

D-005 asks for git dependencies pinned by tag. `leekwars-generator` has no tag yet, so its crates
are pinned by `rev` (the commit current at this slice); local builds use the umbrella `[patch]`.
`leekwars-batch` is new in the generator's working tree: CI of this repo needs the generator
commit that adds it, then a tag, and the `rev` replaced by it.

*Superseded the same day:* the generator is tagged `v0.1.0` (with `leekwars-batch`) and the lab
depends on that tag, as D-005 asks.

## B-003 — AI bundles are content-addressed · 2026-12-09

An AI is stored as all its files (deduplicated blobs by SHA-256) plus entry, LeekScript version
and strict mode; its identity is the hash of that canonical form (`docs/ledger.md`). Matches and
tuning read frozen bundles, never live folders, and a result always says exactly which code
played. Names are movable tags with a history.

## B-004 — Engine version recorded at build time from the dependency graph · 2026-12-09

`lab-arena`'s build script runs `cargo metadata --offline --filter-platform <target>` and records,
for each repository providing `leekwars-*` / `leekscript-*` crates, the crate versions, the commit
(git source, or local checkout with a dirty flag) and a hash of the crates' sources; plus rustc
and the target. The key is a hash of that record. Commits alone cannot tell two dirty working
trees apart during development; source hashes can. Rejected: hashing the binary (any CLI change
would invalidate results), version numbers only (unchanged between commits).

## B-005 — No silent mixing of versions · 2026-12-09

Every fight row has its data and engine version. Aggregating queries refuse fights from more than
one (data, engine) pair and list the groups; `--allow-mixed` is explicit and a scorecard built
that way stores null versions and `mixed_versions = true`. A match itself never mixes: it runs
in one process with one data snapshot.

## B-006 — Paired fights, statistics on pairs · 2026-12-09

Each pair plays the same seed and builds twice with the AIs swapped, cancelling side, start
order and build matchup effects. Fights of a pair are correlated, so statistics use the pair as
unit (pentanomial model), never the single fight.

## B-007 — Two-sided pentanomial GSPRT, Elo [0, 20], α = β = 5 % · 2026-12-09

The question asked of a match is "which AI is stronger", so the default is two simultaneous
one-sided GSPRTs (A better by 20, B better by 20), concluding "no difference" when both accept
H0. The LLR is the exact maximum-likelihood one on the pentanomial model (robust with few pairs),
not the normal approximation. Bounds are configurable (`--elo0/--elo1` or `--p0/--p1`,
`--alpha/--beta`, `--one-sided`). 20 Elo is about a 53 % score: small enough to matter on the
ladder, large enough to decide in hundreds of pairs rather than tens of thousands.

## B-008 — Results independent of thread count · 2026-12-09

Fights are deterministic by scenario; pairs are fed to the test in index order and the match is
cut at the deciding pair, so verdict, fight count and stored fights do not depend on threads or
round size. Pairs played past the deciding one in the same round are discarded.

## B-009 — Suites resolved at add time · 2026-12-09

Builds drawn from a corpus are resolved when the suite is added, and the resolved suite is
stored by content hash: a suite version is immutable and self-contained (a worker needs no
corpus), and pair `k` is always the same fight setup. Default pairing is near-level (±20), like
garden matchmaking; `mirror` is available for pure AI comparisons.

## B-010 — Cluster layout and authentication · 2026-12-09

The user-level cluster keeps its socket in its own 0700 directory with trust authentication
(only the owner can reach it), and TCP on localhost with SCRAM and a generated password file
(0600) for SSH tunnels. Test clusters are socket-only, without fsync, on a free port, and skip
cleanly when no PostgreSQL binaries are installed.
