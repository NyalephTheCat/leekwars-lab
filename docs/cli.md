# Command line

`lab` is a thin front-end: the logic is in `lab-ledger` and `lab-arena`. Every command prints
text, or JSON with `--json`. The ledger is the user-level cluster unless `--db` (or
`LEEKWARS_LAB_DB`) gives another connection.

## Ledger cluster

| Command | Does |
|---|---|
| `lab db init` | `initdb` the cluster in `~/.local/share/leekwars/pg` (idempotent) |
| `lab db start` | start it on port 5433 and create the database (idempotent) |
| `lab db stop` | stop it (idempotent) |
| `lab db status` | running or not, schema version |
| `lab db url` | `postgresql://lab:<password>@localhost:5433/leekwars`, for SSH tunnels |

`just db-start` / `just db-stop` do the same from the repo.

## AIs and suites

```sh
lab ai add <folder> [--entry main.ls] [--name N] [--version 4] [--strict true]
lab ai list
lab suite add <file.toml> [--private $LEEKWARS_PRIVATE]
lab suite list
lab suite show <suite>
```

AIs are referenced by name, hash prefix (6+ hex digits) or `#id`; suites by name (latest
version), hash prefix or `#id`.

## Running fights

Options shared by `match`, `scorecard` and `matrix`:

| Option | Meaning |
|---|---|
| `--jit` | run AIs with the Cranelift JIT |
| `--plugin` | run AIs from native plugins compiled ahead of time (cached in `~/.cache/leekwars/lab/plugins/<engine>`) — the fastest |
| `--threads N` | worker threads (default: all CPUs) |
| `--data PATH` | game data: snapshot directory, directory of snapshots (latest) or `get-all` JSON (default `$LEEKWARS_DATA`, else `$LEEKWARS_PRIVATE/data/game`) |
| `--round N` | pairs per round (default 4 per thread, at least 16); does not change results |

All modes give identical fights. Ctrl-C cancels: fights in progress finish, complete pairs are
stored, the match is marked cancelled.

```sh
lab match <A> <B> --suite S [--max-fights 20000] [--elo0 0 --elo1 20 | --p0 0.5 --p1 0.55]
          [--alpha 0.05 --beta 0.05] [--one-sided] [--fixed PAIRS]
```

Plays pairs until the sequential test decides (see [Statistics](statistics.md)); prints the
verdict, W/D/L, the pentanomial counts, the Elo difference with its interval, the LLRs,
operations per turn, errors and throughput.

```sh
lab scorecard <A> --vs <B> [<C>…] --suite S1 [S2…] [--pairs 50] [--from-ledger [--allow-mixed]]
lab matrix <A> <B> [<C>…] --suite S [--pairs 50] [--from-ledger [--allow-mixed]]
```

`scorecard` plays `--pairs` pairs per (suite, opponent) — or, with `--from-ledger`, reads the
fights already stored — and prints and stores the scorecard. `matrix` plays every couple of AIs
and prints the score matrix with Bradley–Terry ratings.

## Results

```sh
lab results matches [--ai A] [--limit 20]
lab results match <id> [--fights]
lab results summary <A> <B> [--suite S] [--allow-mixed]
lab results scorecards <A>
lab results engines
```

`summary` aggregates every stored fight of A against B; like every aggregation it refuses fights
of different data or engine versions unless `--allow-mixed` is given. `engines` lists the
engine versions in the ledger and the one of the running binary.
