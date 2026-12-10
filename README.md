# leekwars-lab

Evaluation lab of an **unofficial** Rust toolkit for [Leek Wars](https://leekwars.com): runs
many fights between AIs in parallel, decides which AI is stronger with sequential statistics,
produces scorecards per fight type and stores everything in a PostgreSQL ledger. Part of the
multi-repo project described in [leekwars-dev](https://github.com/NyalephTheCat/leekwars-dev).

| Crate | What it does |
|---|---|
| [`lab-ledger`](crates/lab-ledger) | PostgreSQL schema with embedded migrations, synchronous client; content-addressed AI bundles, suites, matches, fight results and scorecards, each result tagged with its game data and engine versions (and no silent mixing of versions); the user-level cluster and throwaway test clusters |
| [`lab-arena`](crates/lab-arena) | Suites (listed builds or builds drawn from real fights), paired fights, sequential matches (two-sided pentanomial GSPRT), Bradley–Terry ratings, scorecards |
| [`lab-loadout`](crates/lab-loadout) | Leek loadouts: model and validator (capital by level and price tiers, item levels, weapon/chip/component slots), import of real leeks, generators by archetype, MAP-Elites search, counter-picking |
| [`lab-tune`](crates/lab-tune) | Tuning of an AI's `@tune` constants: annotations, substitution into new bundles, SPSA and CEM over paired fights, resumable runs in the ledger, confirmation on held-out pairs |
| [`lab-jobs`](crates/lab-jobs) | Distributed execution over the ledger: job queue with leases and heartbeats (`FOR UPDATE SKIP LOCKED`), workers on several machines refusing other engine builds, a coordinator that keeps matches decided exactly as locally |
| [`lab-search`](crates/lab-search) | Native AIs over the engine's step API: a scripted rusher, a greedy baseline, beam search over a turn's actions and Monte-Carlo search across turns, with a hand-written evaluation; `native:<spec>` contestants versioned as pseudo-bundles ([docs/search.md](docs/search.md)) |
| `lab` | Command line: `db`, `ai` (folders, git repositories and their versions), `suite`, `match`, `scorecard`, `matrix`, `results`, `tune`, `loadout`, `worker`, `jobs`, `plan`, `gate`, `boss`, `profile` |

Fights run on [`leekwars-batch`](https://github.com/NyalephTheCat/leekwars-generator) (the
generator's parallel batch runner) with the interpreter, the JIT or native AI plugins.

```sh
just db-start                             # ~/.local/share/leekwars/pg on port 5433, no sudo
cargo install --locked --path crates/lab
lab ai add path/to/verdant --entry verdant.ls --name verdant
lab ai add path/to/my-ai --name mine
lab suite add suites/duel-public.toml
lab match mine verdant --suite duel-public --plugin --data path/to/game-data-snapshot
lab tune mine --suite duel-public --budget 4000 --plugin   # its `// @tune MIN MAX` constants
lab ai repo add mine path/to/my-ai-repo --entry main.ls   # any commit is an AI: mine@HEAD~2, mine@v1
lab match mine@HEAD mine@HEAD~1 --suite duel-public --plugin
lab gate mine --accept                    # baseline: the current HEAD
lab gate mine --suites duel-public --plugin   # after a commit: accepted only if no regression
lab worker                                # on each machine (same commit, SSH tunnel to 5433)
lab match mine verdant --suite duel-public --plugin --distributed
```

`lab match` prints the verdict (A stronger, B stronger, or no difference), W/D/L, the Elo
difference with its 95 % interval, the test's log-likelihood ratios, operations per turn and
throughput; everything is in the ledger (`lab results …`). `lab tune` searches better values
for the constants an AI marks `// @tune MIN MAX` (SPSA or CEM over paired fights) and confirms
the tuned AI against the original on held-out fights ([docs/tuning.md](docs/tuning.md)).
With `--distributed`, matches, scorecards and tuning queue their fights in the ledger and
`lab worker` processes on any machine play them, with the same results
([docs/jobs.md](docs/jobs.md)). AIs can also be read from any git revision
(`mine@HEAD~3`, no checkout), and `lab gate` accepts a new version only if it does not regress
against the last accepted one on any suite ([docs/versions.md](docs/versions.md)).
`lab profile` plays a suite's fights with an AI's leeks profiled by the interpreter and shows
which functions and source lines spend its operations, per turn and against the budget
([docs/cli.md](docs/cli.md#operation-profiles)).

## Development

```sh
just check        # fmt, clippy, tests, docs, deny
just test         # tests; those needing PostgreSQL start a throwaway cluster or skip
```

Tests use a public game data fixture (`tests/fixtures/game-data.json`). Suites built from
private data live in the private repo. Design notes, statistics and the ledger schema:
[`docs/`](docs/introduction.md) (`mdbook serve`).

## Licence

Dual-licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your
option. Not affiliated with Leek Wars.
