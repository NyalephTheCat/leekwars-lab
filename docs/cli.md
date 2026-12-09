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

## Loadouts

```sh
lab loadout validate <file>… [--obtainable]
lab loadout show <file> [--format text|toml|json|official|build]
lab loadout import <fight-record.json | leek.json | official.json --level N | corpus-dir>
                   [--leek ENTITY] [--out DIR|FILE]
lab loadout random --level N [--archetype strength|magic|science|agility|wisdom|tank|balanced]
                   [--count K] [--seed S] [--any-items] [--out DIR]
lab loadout search --ai A --level N --pool SUITE [--start FILE] [--generations G] [--budget F]
                   [--initial I] [--batch B] [--opponents O] [--seeds S] [--top K] [--out DIR]
lab loadout search --resume RUN
lab loadout counter --ai A --mine BASE [OTHER…] --pool SUITE [--seeds 8] [--with-capital]
lab loadout runs
lab loadout elites RUN [--top K] [--out DIR]
```

Loadout files, rules, the search and the counter-pick: [Loadouts](loadout.md). `validate`,
`show`, `import` and `random` need only game data (`--data`); `search` and `counter` take the
fight options above and store their runs in the ledger.

## Tuning

```sh
lab tune params <AI>
lab tune <AI> --suite S [--method spsa|cem] [--budget 4000] [--params a,b,…] [--vs A,B]
              [--pairs N] [--seed 1] [--lr 0.05 --perturbation 0.1 | --population P --sigma 0.25]
              [--elo0 0 --elo1 10 --alpha 0.05 --beta 0.05 --confirm-fights 20000 | --no-confirm]
              [--plugin|--jit] [--threads N] [--data PATH]
lab tune status [--ai A] [--limit 20]
lab tune show <run> [--candidates]
lab tune resume <run> [--plugin|--jit] [--threads N]
lab tune export <run> --out <new-folder>
```

`params` lists an AI's `@tune` constants. `lab tune <AI>` tunes them (all, or `--params`) by
SPSA (default: θ⁺ against θ⁻) or CEM (against the original, or `--vs`) within `--budget` loop
fights, stores every iteration, then confirms the tuned AI against the original on held-out
pairs. Ctrl-C stops between fights; `resume` continues. `export` writes the tuned AI's files
into a new folder. Annotations, algorithms and the statistics: [Tuning](tuning.md).
