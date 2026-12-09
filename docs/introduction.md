# leekwars-lab

The evaluation lab of an **unofficial** Rust toolkit around [Leek Wars](https://leekwars.com):
it plays many fights between AIs in parallel, decides which AI is stronger with sequential
statistics, produces scorecards per fight type, and keeps every result in a PostgreSQL ledger.
Part of the multi-repo project described in
[leekwars-dev](https://nyalephthecat.github.io/leekwars-dev/) (repository plan: `repos/lab.md`).

| Crate | Role |
|---|---|
| `lab-ledger` | PostgreSQL schema (embedded migrations), synchronous client, content-addressed AI bundles, the user-level cluster and throwaway test clusters |
| `lab-arena` | Suites, paired fights, sequential matches (GSPRT), round robins and Bradley–Terry ratings, scorecards |
| `lab` | The command line |

Fights run with [`leekwars-batch`](https://github.com/NyalephTheCat/leekwars-generator) (the
generator's parallel batch runner): a pool of worker threads, each keeping its JIT programs and
loaded AI plugins, results deterministic by scenario and seed whatever the thread count.

## A session

```sh
lab db init && lab db start               # once: the ledger cluster (D-038), no sudo
lab ai add ../leekwars-verdant --entry verdant.ls --name verdant
lab ai add ~/my-ai --entry main.ls --name mine
lab suite add suites/duel-public.toml     # or a private suite drawn from real fights
lab match mine verdant --suite duel-public --plugin --data ~/leekwars-private/data/game
lab scorecard mine --vs verdant --suite duel-public --pairs 100 --plugin
lab results matches
```

`lab match` stops as soon as the test decides (see [Statistics](statistics.md)); everything it
played is in the ledger with the AI bundles' hashes, the suite version, the game data version
and the engine version, and results of different data or engine versions are never aggregated
silently ([Ledger](ledger.md)).

## Scope of this first slice

Matches, scorecards and matrices on solo, farmer and team fights, run on one machine. Still to
come (roadmap P4): numeric tuning of `@tune` constants (`lab-tune`), loadout search and
counter-picks (`lab-loadout`), native search baselines (`lab-search`), ladder and tournament
simulation (`lab-ladder`), and distributed workers on the shared PostgreSQL queue
(`lab-jobs`, [design](https://nyalephthecat.github.io/leekwars-dev/design/lab-jobs.html); now
in place: [Distributed jobs](jobs.md)).
