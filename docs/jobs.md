# Distributed jobs

`lab-jobs` lets matches, scorecards, matrices and tuning runs use the cores of several
machines. The ledger's PostgreSQL database is also the job queue (D-020): a **coordinator**
(any `lab` command given `--distributed`) queues the pairs it needs as jobs, **workers**
(`lab worker`, on any machine that reaches the ledger) claim them, play them and write the
fight rows back, and the coordinator decides the match exactly as it would locally.

```sh
# on each machine (same commit, see below)
lab worker                        # all CPUs; Ctrl-C stops cleanly
# anywhere
lab match mine verdant --suite duel-public --plugin --distributed
lab jobs status                   # queue per engine version, live workers
```

## What runs where

| | Coordinator (`--distributed`) | Worker (`lab worker`) |
|---|---|---|
| loads | game data (`--data`), AIs, suite | nothing up front |
| per round | queues jobs of `--job-pairs` pairs (default 4), and the next round ahead; waits | claims jobs of **its own engine version**, enough for 2 pairs per thread |
| needs | the ledger | the ledger; AI bundles, suites and game data come from it and are cached (`~/.cache/leekwars/lab/data/<sha256>.json`, plugins in `~/.cache/leekwars/lab/plugins/<engine>`) |
| writes | the match and its fights, in pair order, cut at the deciding pair | each job's fight rows, under its lease |

The coordinator uploads the `data/get-all` bytes of its data version into the ledger once
(a blob whose hash is the version's `data_sha256`), so workers need no snapshot. AI bundles are
content-addressed rows (B-003): a job names them, a worker reads them and checks their hash.

Matches stay decided by the coordinator: it receives each round's pairs in index order and feeds
them to the sequential test exactly as a local run does (B-008), stores the fights up to the
deciding pair and drops the rest. Fights are deterministic given (bundle, suite pair, data,
engine), so a distributed match stores the **same fights** as a local one — only their wall
time differs — whatever worker played what (`crates/lab/tests/distributed.rs` checks it with
three worker processes). The match row records `threads = 0` and `params.distributed = true`.

## Protocol

Tables (migration 4): `jobs`, `job_workers`, and `data_versions.blob_hash`.

- **Job**: kind `pairs`, the match, AI A and B, the suite, pairs `first_pair ..
  first_pair + pairs` (both fights each), AI mode (`interpreter`, `jit`, `plugin`), the data
  version and the engine version it must be played with, priority, attempts and their maximum
  (3), state `pending → running → done | failed | cancelled`. `(match, first_pair)` is unique,
  so queuing a range twice adds nothing.
- **Claim**: one transaction, `SELECT … FOR UPDATE SKIP LOCKED` over pending jobs and running
  jobs whose lease expired, of the worker's engine version, highest priority then oldest; the
  claim sets `running`, the worker, `attempts + 1` and the lease end. Concurrent workers never
  get the same job. A worker claims one job, then more of the same AI mode and data version so
  they run in one batch.
- **Lease**: a lease is (worker, attempt); `lease_expires` is now + 60 s (`--lease`), and a
  heartbeat thread with its own connection extends every lease of the worker every 10 s
  (`--lease / 6`) and refreshes `job_workers.last_seen`.
- **Result**: `done` with the fight rows, in one `UPDATE … WHERE worker = $w AND attempts = $n
  AND state = 'running'`: a worker whose lease expired and whose job was claimed again (or
  cancelled) writes nothing, so a job has **at most one result** and a retried job never
  duplicates fights. The coordinator moves results into `fights` (whose
  `(match, pair, swapped)` key is unique anyway) and clears them.
- **Expiry and retry**: a lost worker's jobs become claimable when their lease expires; a job
  whose lease expired on its last attempt is marked failed at the next claim. A fight that fails
  (invalid scenario, AI that does not compile) fails the job at once: fights are deterministic,
  another worker would fail the same way.
- **Wake-ups**: queuing jobs notifies `lab_jobs` (idle workers `LISTEN`), finishing one
  notifies `lab_jobs_done` (the waiting coordinator `LISTEN`s); both still poll (every second,
  every half second), so a missed notification only delays.
- **Stop**: Ctrl-C lets fights in progress finish, completes the jobs they finish and gives the
  others back (`pending`, the claim not counted); a second Ctrl-C exits at once (leases expire).

## Engine versions

A worker only claims jobs whose engine version is the key of its own build (B-004: repositories,
commits, source hashes of the engine crates, compiler, target). Jobs of other builds stay
queued for a matching worker, and the worker reports them:

```text
refusing 12 pending jobs of engine 3f0c…: leekwars-generator 1a2b3c4 · leekscript-rs 5d6e7f8 · rustc 1.99.1;
this worker runs engine 9a8b…; build that commit to play them
```

`lab jobs status` lists the queue per engine version with its description, the live workers and
the engine of the current binary; `lab results engines` lists every version the ledger knows.

## A worker on another machine

1. Build the **same engine**: the commit of `leekwars-lab` the coordinator was built from, with
   the same dependency sources (the git tags of `Cargo.toml`, or the same local checkouts with
   the same changes), the toolchain of `rust-toolchain.toml` and the same target triple:
   `cargo install --locked --path crates/lab`. `lab jobs status` on both machines must print
   the same engine key.
2. Reach the ledger through an SSH tunnel (the cluster only listens on `localhost`, B-010):
   `ssh -N -L 5433:localhost:5433 home-machine`.
3. Pass the connection from the environment, never on a command line others can read: on the
   ledger's machine `lab db url` prints `postgresql://lab:<password>@localhost:5433/leekwars`;
   on the worker, `export LEEKWARS_LAB_DB='postgresql://lab:…@localhost:5433/leekwars'`.
4. `lab worker [--threads N] [--name laptop]`; `--once` exits when the queue is empty,
   `--max-jobs N` after N jobs.

The coordinator's machine can run a worker too (`lab worker` in another terminal): a
`--distributed` command plays nothing itself.

## Failure modes

| What happens | Effect |
|---|---|
| A worker crashes, loses the network or is suspended | its leases expire (60 s); other workers claim the jobs again; a late result is refused |
| A job's lease expires on each of its 3 attempts | the job fails ("lease expired …"); the coordinator stops the match with that error; `lab jobs retry --match M` re-queues it |
| A fight fails or an AI does not compile on the worker | the job fails with the reason; the match fails |
| No worker runs the coordinator's engine | jobs stay pending; the coordinator warns after 5 s and keeps waiting (Ctrl-C cancels); workers of other builds report the refused jobs |
| The coordinator is interrupted (Ctrl-C) | it cancels the match's jobs, stores the complete pairs and marks the match cancelled, as locally |
| The coordinator crashes | its jobs stay queued and workers still play them; `lab jobs cancel --match M` drops them, `lab jobs purge --all` deletes finished jobs |
| The game data version was never uploaded | jobs fail with "no game data in the ledger" (a coordinator uploads it before queuing) |
| `lab jobs cancel` while a worker plays a job | the worker finishes the fights and its result is refused |

## Commands

```sh
lab worker [--threads N] [--once] [--max-jobs N] [--name NAME] [--lease 60] [--pairs-per-thread 2]
lab jobs list [--state S]… [--match M] [--limit 30]
lab jobs status [--all]
lab jobs cancel <ID…> | --match M | --all
lab jobs retry <ID…> | --match M | --all
lab jobs purge <ID…> | --match M | --all [--workers]
```

`--distributed [--job-pairs 4]` is accepted by `match`, `scorecard`, `matrix`, `tune` and
`tune resume`. Rounds default to 128 pairs; with the next round queued ahead, up to two rounds
are in flight, enough for a few dozen threads (raise `--round` for more).

## Throughput

Each job costs a claim and a result write (a few milliseconds) on top of its fights, and a
worker's batch waits for its slowest fight before claiming again. Measured on one 12-thread
machine (JIT, `duel-public`, fixed matches, local workers, the machine partly busy with another
run):

| Fights | Local | Distributed |
|---|---|---|
| verdant vs a toy AI, 600 fights (≈ 0.2 s each) | 6 threads: 27 fights/s · 12 threads: 37 | 1 × 6: 25 · 3 × 2: 30 · 6 × 1: 31 · 2 × 6: 38 · 3 × 4: 40 |
| two toy AIs, 1 200 fights (≈ 0.3 ms each) | 6 threads: 21 000 fights/s | 1 × 6: 8 900 · 3 × 2: 12 800 · 6 × 1: 15 900 |

On real fights the queue costs nothing measurable and several processes even beat one (less
waiting for the slowest fight of a batch); only fights of a fraction of a millisecond show its
latency. More machines add their threads: raise `--round` past 128 pairs when the workers have
more than about 60 threads in total, so two rounds in flight keep them busy.

## Not distributed yet

- Loadout searches and counter-picks (`lab loadout search|counter`): their evaluator plays
  build-swapped pairs outside the arena; they need a job kind of their own and refuse
  `--distributed`.
- CEM tuning plays its candidates one after another; each candidate's match is distributed,
  but an iteration's candidates are not queued together (SPSA self-play plays one match per
  iteration and is unaffected).
- Native AIs that are not LeekScript bundles cannot be sent to workers.
- Jobs have no coordinator heartbeat: jobs of a crashed coordinator are played until
  cancelled by hand.
