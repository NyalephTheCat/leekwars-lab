# Versions and gates

Any commit of an AI's git repository can play: a new version is matched against previous ones
without copying folders around, and a **regression gate** keeps a lineage of accepted versions,
each one tested against the one before (B-029, B-030).

## Registering a repository

```sh
lab ai repo add sprout ~/leekwars-sprout --entry sprout.ls [--version 4] [--strict true]
                [--include '**/*.ls']
lab ai repo list
lab ai repo remove sprout
```

The path may be the repository or a folder inside it, which becomes the AI's root (paths in the
bundle are relative to it, so `include("lib/u.ls")` keeps working). The AI's files are those
under the root matching an `--include` pattern (default `**/*.ls`; `*` and `?` within a path
segment, `**` for any number of segments), plus the entry file; hidden files are skipped. So
READMEs, notes, tools and suites of the repository are not part of the AI, and a commit that
changes only them gives the **same bundle** as its parent. The registration is stored in the
ledger (`ai_repos`); adding it again updates it.

## References

Wherever an AI name is accepted (`match`, `scorecard --vs`, `matrix`, `tune`, `loadout`,
`plan`, `results`):

| Reference | AI |
|---|---|
| `sprout@HEAD` | the last commit |
| `sprout@HEAD~3`, `sprout@v1`, `sprout@a1b2c3d`, `sprout@main` | any revision `git rev-parse` knows |
| `sprout@worktree` | the files on disk now, committed or not (ignored files left out) |
| `sprout@accepted` | the last version accepted by the gate |
| `git:<path>@<rev>` | a repository by path (`@<rev>` optional, default `HEAD`); a registered repository's settings apply when the path is one, else entry `main.ls` |

A revision is read with `git log -1`, `git ls-tree` and one `git cat-file --batch` — never a
checkout: the working tree and the index are not touched, and reading `sprout@HEAD~3` while
editing is safe. The files become an ordinary content-addressed bundle (B-003), stored once;
`ai_sources` records the repository, the commit hash, its date and subject (for `worktree`:
`HEAD` and whether the files differ from it). Bundles without a name are labelled by the oldest
commit the ledger has read them from, `sprout@7c5bc0a` (`+dirty` for working-tree files), in
every listing and report (`lab ai versions --bundle` reads every commit, so labels name the
commit that introduced the files).

Names (`lab ai add … --name`) are unaffected: `sprout` and `sprout@HEAD` coexist, the first
being whatever folder was last added under that name.

```sh
lab match sprout@HEAD sprout@HEAD~1 --suite duel-public --plugin
lab scorecard sprout@HEAD --vs sprout@v1,verdant --suite solo-random,farmer-real --pairs 100
lab matrix sprout@HEAD sprout@HEAD~2 sprout@HEAD~4 --suite duel-public
```

## Versions

```sh
lab ai versions sprout [--from HEAD] [--limit 30] [--bundle]
```

Lists the commits that change the AI's files (newest first), each with its bundle when the ledger
has read it (`--bundle` reads them all), the last gate it went through, how many matches it
played, and marks: `*` the accepted version now, `+` an earlier accepted one. It also says when
the working tree has uncommitted changes to the AI's files.

## The regression gate

```sh
lab gate sprout --accept [--rev HEAD] [--note TEXT]      # set the baseline by hand
lab gate sprout --suites S1,S2,… [--rev HEAD] [--elo0 -5 --elo1 5] [--alpha 0.05 --beta 0.05]
                [--max-fights 20000] [--same-pairs 24] [--plugin|--jit] [--threads N] [--distributed]
                [--data PATH]
lab gate sprout --status [--limit 10]
```

`lab gate` plays the candidate revision (default `HEAD`) against the **last accepted version**
on each suite in turn: a sequential match per suite, with two tests on the same pairs (an
asymmetric two-sided GSPRT, [Statistics](statistics.md)):

- the **gain** test: H0 `d = 0` against H1 `d = elo1` (+5 Elo);
- the **regression** test: H0 `d = 0` against H1 `d = elo0` (−5 Elo).

A suite is **better** when the gain test accepts H1, **worse** when the regression test accepts
H1, **neutral** when both accept H0, **undecided** at `--max-fights` (per suite).

A suite is **same** when its first `--same-pairs` pairs (default 24; 0 turns it off) are all
perfect mirrors: in each pair, the fight with the candidate on side 1 and the one with the
baseline on side 1 are the same fight — same winning side, turns, and, side by side, operations,
AI runs, most expensive run, errors (and battle royale ranks). The pair's fights differ only by
which AI controls which side, so that is the candidate making the baseline's moves for the
baseline's operations: the change does not touch this suite's fights (e.g. a team-size branch
the suite never takes), and the tests would only reach neutral after ~200 split pairs. A single
pair that is not a mirror (even by one operation) and the suite runs the tests as usual. A same
suite counts as neutral below (neither better nor worse); its pairs are pooled like any other.

| Outcome | Rule | Exit code |
|---|---|---|
| accepted | no suite worse, every suite decided, and better on at least one suite **or** an overall gain: the 95 % interval of the Elo difference over the pairs of every suite pooled is above 0 | 0 |
| rejected | a suite is worse (the remaining suites are not played), or neutral or same everywhere without an overall gain | 2 |
| inconclusive | a suite undecided (raise `--max-fights`) | 3 |
| unchanged | the candidate's files are the accepted version's: nothing played | 0 |
| cancelled | Ctrl-C | 3 |

Every gate is stored (`gates`: candidate, baseline, suites, rules, versions, status, matches,
per-suite results); an accepted candidate is appended to the lineage (`ai_accepted`) with the
gate and its matches, and becomes the baseline of the next gate and `sprout@accepted`.
`--status` prints the lineage, newest first, and the recent gates. `--accept` appends a version
without playing (the first baseline, or a deliberate override such as a refactor that changes
nothing measurable, which the gate would reject as "no gain").

The defaults trade speed for sensitivity: a version that wins or loses every pair decides in
about 200 pairs per suite; a 5 Elo difference takes thousands. Pass wider bounds
(`--elo0 -20 --elo1 20`) for a quick smoke test, narrower ones for fine tuning. With the default
α = β = 5 %, a candidate equal in strength is found neutral (and so rejected unless it gains
elsewhere) on about 90 % of suites, and one 5 Elo worse passes a suite about 5 % of the time.

Gates play like matches: `--jit`, `--plugin` (plugins of each version compiled once and cached), `--distributed` (`lab worker` processes play the pairs; the gate decides on the
coordinator, same results), and the same refusal of mixed data or engine versions in
aggregations.

### A routine

```sh
lab ai repo add sprout ~/leekwars-sprout --entry sprout.ls        # once
lab gate sprout --accept --rev HEAD                               # once: the baseline
# … commit an improvement …
lab gate sprout --suites solo-random,farmer-real --plugin         # accepted or not
lab ai versions sprout
lab gate sprout --status
```
