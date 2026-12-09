# leekwars-lab

Evaluation lab of an **unofficial** Rust toolkit for [Leek Wars](https://leekwars.com): runs
many fights between AIs in parallel, decides which AI is stronger with sequential statistics,
produces scorecards per fight type and stores everything in a PostgreSQL ledger. Part of the
multi-repo project described in [leekwars-dev](https://github.com/NyalephTheCat/leekwars-dev).

| Crate | What it does |
|---|---|
| [`lab-ledger`](crates/lab-ledger) | PostgreSQL schema with embedded migrations, synchronous client; content-addressed AI bundles, suites, matches, fight results and scorecards, each result tagged with its game data and engine versions (and no silent mixing of versions); the user-level cluster and throwaway test clusters |
| [`lab-arena`](crates/lab-arena) | Suites (listed builds or builds drawn from real fights), paired fights, sequential matches (two-sided pentanomial GSPRT), Bradley–Terry ratings, scorecards |
| `lab` | Command line: `db`, `ai`, `suite`, `match`, `scorecard`, `matrix`, `results` |

Fights run on [`leekwars-batch`](https://github.com/NyalephTheCat/leekwars-generator) (the
generator's parallel batch runner) with the interpreter, the JIT or native AI plugins.

```sh
just db-start                             # ~/.local/share/leekwars/pg on port 5433, no sudo
cargo install --locked --path crates/lab
lab ai add path/to/verdant --entry verdant.ls --name verdant
lab ai add path/to/my-ai --name mine
lab suite add suites/duel-public.toml
lab match mine verdant --suite duel-public --plugin --data path/to/game-data-snapshot
```

`lab match` prints the verdict (A stronger, B stronger, or no difference), W/D/L, the Elo
difference with its 95 % interval, the test's log-likelihood ratios, operations per turn and
throughput; everything is in the ledger (`lab results …`).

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
