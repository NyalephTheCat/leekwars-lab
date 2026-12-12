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
lab ai repo add <name> <path> [--entry main.ls] [--include '**/*.ls'] [--version 4] [--strict true]
lab ai repo list
lab ai repo remove <name>
lab ai versions <name> [--from HEAD] [--limit 30] [--bundle]
lab suite add <file.toml> [--private $LEEKWARS_PRIVATE]
lab suite list
lab suite show <suite>
```

AIs are referenced by name, hash prefix (6+ hex digits) or `#id`, or as a git revision:
`<repo>@<rev>` for a repository registered with `lab ai repo add` (`sprout@HEAD`,
`sprout@HEAD~3`, `sprout@v1`, `sprout@a1b2c3d`, `sprout@worktree` for uncommitted files,
`sprout@accepted` for the gate's last accepted version) or `git:<path>@<rev>` for any
repository. The revision's files are read with git (no checkout) and stored as a bundle on first
use; commits with the same AI files share it. `ai versions` lists the commits changing the AI's
files with their bundles, gates and matches. Details: [Versions and gates](versions.md).
Suites are referenced by name (latest version), hash prefix or `#id`.

## Running fights

Options shared by `match`, `scorecard` and `matrix`:

| Option | Meaning |
|---|---|
| `--jit` | run AIs with the Cranelift JIT |
| `--plugin` | run AIs from native plugins compiled ahead of time (cached in `~/.cache/leekwars/lab/plugins/<engine>`) — the fastest |
| `--threads N` | worker threads (default: all CPUs) |
| `--data PATH` | game data: snapshot directory, directory of snapshots or `get-all` JSON (default `$LEEKWARS_DATA`, else `$LEEKWARS_PRIVATE/data/game`). In a directory of snapshots, the one the command's suites require (`data = …`) when they agree on one, else the latest: fetching newer data does not stop suites pinned to older data |
| `--round N` | pairs per round (default 4 per thread, at least 16; 128 with `--distributed`); does not change results |
| `--distributed` | play the fights on `lab worker` processes of any machine reaching the ledger (same engine build) instead of local threads; same results ([Distributed jobs](jobs.md)) |
| `--job-pairs N` | pairs per job with `--distributed` (default 4) |

All modes give identical fights. Ctrl-C cancels: fights in progress finish, complete pairs are
stored, the match is marked cancelled.

```sh
lab match <A> <B> --suite S [--max-fights 20000] [--elo0 0 --elo1 20 | --p0 0.5 --p1 0.55]
          [--alpha 0.05 --beta 0.05] [--one-sided] [--fixed PAIRS]
```

Plays pairs until the sequential test decides (see [Statistics](statistics.md)); prints the
verdict, W/D/L, the pentanomial counts, the Elo difference with its interval, the LLRs,
operations per turn, errors and throughput. On a battle-royale suite a pair is two royales
(A on the even slots, then on the odd ones), fights are scored by finishing ranks, and the
report adds the mean rank of each AI's leeks and the royales each won
([Statistics](statistics.md#battle-royales)); scorecards add the AI's mean rank.

An AI reference of `match` may also be a native AI, `native:<spec>` (`native:beam:width=8`,
`native:mcts:iters=2000`; see [Native search AIs](search.md)): it is recorded as a
pseudo-bundle named `native-<spec>` (usable by name in `scorecard` and `matrix` afterwards, as
long as the build is the same) and plays locally (not with `--distributed`). Its "operations
per turn" are microseconds per turn.

```sh
lab scorecard <A> --vs <B> [<C>…] --suite S1 [S2…] [--pairs 50] [--from-ledger [--allow-mixed]]
lab matrix <A> <B> [<C>…] --suite S [--pairs 50] [--from-ledger [--allow-mixed]]
```

`--vs` and `--suite` take several values, repeated or comma-separated
(`--vs sprout@v1,verdant`). `scorecard` plays `--pairs` pairs per (suite, opponent) — or, with `--from-ledger`, reads the
fights already stored — and prints and stores the scorecard. `matrix` plays every couple of AIs
and prints the score matrix with Bradley–Terry ratings.

## Debug fights

```sh
lab fight <A> <B> --suite S [--pairs 2] [--first 0] [--debug] [--errors 6] [--cores N]
          [--register-a KEY=VALUE …] [--register-b KEY=VALUE …] [--save out.jsonl] [--scenarios sc.jsonl]
```

A few fights shown one by one, not a measure (matches and ratings come from `lab match`): the
suite's pairs `--first`… (the pairs `lab match` plays), each twice with the sides swapped; per
fight the winner, turns, both sides' most operations in a turn and their AI errors (`debugE` and
system errors, the first `--errors`), and with `--debug` A's `debug`/`debugW` lines. An AI is a
ledger reference (`verdant`, `sprout@HEAD~1`) or a folder read as it is on disk (`DIR:entry.ls`,
or `DIR` when one file is included by no other), so a working tree is tried without
registering it; registers (`--register-a sprout-debug=1`) are set on that side's leeks.
`--save` writes the fight results (`leekwars-scenario` JSON lines: record, AI logs, operations
per turn, registers), `--scenarios` the scenarios themselves (for other runners, the Java
oracle included). Fights run on up to 4 threads (`--threads`); `--jit` as elsewhere.

## Operation profiles

```sh
lab profile <AI> --suite S [--vs B] [--fights 20] [--entity mine|K] [--top 40] [--lines]
            [--phases f,g] [--out report.json] [fight options]
```

Plays `--fights` fights of the suite (pairs in order, the AI on side 1 then on side 2, against
`--vs`, by default itself) and profiles the AI's leeks (`--entity mine`, or only its K-th leek):
the interpreter attributes every operation they spend to the LeekScript function and source
line that spent it (leekscript-rs `docs/profiling.md`). The opponent runs in the chosen mode
(`--jit`, `--plugin`); the profiled AI always runs interpreted, and the fights are the same as
in a match. Nothing is stored in the ledger.

The report gives:

- the operations of every run of the AI objects (own turns, summons' turns, plant awakenings,
  hooks) and their distribution **per own turn** (mean, p50, p95, max) against the budget
  (cores × 1,000,000; turns that ran out of operations);
- per **function** (`f`, `Class.method`, `Class.constructor`, `lambda@file:line`, `<main>` for
  the top-level code, `<run>` for the whole run): self operations (its own code, library and
  fight functions it calls included) and inclusive operations (calls included, recursion
  counted once), their share of the total, the mean per own turn, the p95 of a turn's
  inclusive operations, calls per turn and where it is defined, sorted by self operations;
- **phases**: functions named `phase_*` (or `--phases`), their inclusive operations per own
  turn — name the steps of a turn `phase_scan`, `phase_move`… to see what each costs;
- with `--lines`, the hottest **source lines** (self and inclusive operations, statements
  started, the line's text).

`--top N` limits the tables; `--out FILE` writes the whole report (every function and line) as
JSON, `--json` prints it.

```sh
lab profile sprout@HEAD --suite private-solo --fights 20 --lines
lab profile sprout@worktree --suite ait8-r4-8v8 --fights 4 --entity 1 --out prof.json
```

## Regression gate

```sh
lab gate <name> --suites S1,S2,… [--rev HEAD] [--elo0 -5 --elo1 5] [--alpha 0.05 --beta 0.05]
         [--max-fights 20000] [--same-pairs 24] [fight options]
lab gate <name> --accept [--rev HEAD] [--note TEXT]
lab gate <name> --status [--limit 10]
```

Plays revision `--rev` of a registered AI against its last accepted version, one sequential
match per suite (better by `elo1`, worse by `−elo0`, neutral, or same: the first `--same-pairs`
pairs were identical fights); accepts it when no suite is
worse and it is better on one suite or overall, and records it in the AI's accepted lineage with
the gate's matches. Exit code 0 accepted (or unchanged), 2 rejected, 3 inconclusive or
cancelled. `--accept` sets a baseline by hand; `--status` shows the lineage and recent gates.
Rules and defaults: [Versions and gates](versions.md).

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

## Planning

```sh
lab plan acquire --inventory INV [--market LISTING] ITEM…
lab plan check ACCOUNT.toml [--market LISTING] [--habs-per-crystal N] [--no-craft] [--no-buy]
lab plan profile ACCOUNT.toml --leek NAME --profile strength|magic|science|hybrid [--restat]
                 [--keep-items] [--unspent-to STAT] [--out FILE]
lab plan alter ACCOUNT.toml --out-dir DIR [--leek NAME…]
lab plan forge ACCOUNT.toml [--previews FILE] [--candidates-out FILE] [--out FILE] [--max-break 0.02]
               [--max-tries 3] [--chain 2] [--values FILE | --elo-per-unit X] [--habs-per-elo N]
lab plan improve ACCOUNT.toml --leek NAME --ai A [--opponent-ai B] --pool SUITE [--restat] [--out FILE]
lab plan test --ai A [--opponent-ai B] --pool SUITE --base NOW --candidate NEW [--elo0 0 --elo1 20]
              [--fight-type solo|farmer|team --ally FILE… --ally-builds FILE --slot N]
```

What an account owns and can get (stock, crafts, purchases, singletons, restat potions), the
feasibility of a proposal for all its leeks, damage-profile builds, forge attempts valued with
the server's odds, a constrained local search,
and the sequential pool test of a candidate against the worn loadout, in solo fights or with
its farmer or team against real compositions (stored as a `validate` run): [Planning under an
account's means](plan.md).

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

## Distributed jobs

```sh
lab worker [--threads N] [--once] [--max-jobs N] [--name NAME] [--lease 60] [--pairs-per-thread 2]
lab jobs list [--state S]… [--match M] [--limit 30]
lab jobs status [--all]
lab jobs cancel|retry|purge <ID…> | --match M | --all      (purge: [--workers])
```

`lab worker` plays queued jobs of its own engine version until Ctrl-C (which completes or
gives back what it holds). `match`, `scorecard`, `matrix` and `tune` queue their fights as jobs
with `--distributed`; loadout commands do not run distributed yet. Protocol, remote workers and
failure modes: [Distributed jobs](jobs.md).
