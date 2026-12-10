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

## B-011 — Loadouts hold capital, not characteristic values · 2026-12-09

A loadout is level, capital per characteristic, weapons, chips and components with their
alteration deltas, like the game's own loadout format: capital is what the rules constrain
(total by level, price tiers), what a restat changes and what a counter-pick keeps fixed.
Final characteristics are derived (base + capital bonuses + components), and that is what
suites and the engine receive. Real leeks (fight records) only show final characteristics:
the importer infers capital per characteristic and reports a **residual** when the rules
cannot reproduce the leek, instead of absorbing it into a fudge term (`docs/loadout.md`:
97 % of the private corpus' leeks are reproduced exactly; the rest point at component
alterations missing from records).

## B-012 — Generators repair instead of rejecting; obtainable items by default · 2026-12-09

Random builds, mutants and children always go through repair (drop what the rules forbid,
round capital to what it buys, take back purchases until it fits) and fill (spend the rest),
so no fight is spent on an invalid build and no search can drift outside the rules. Items
players cannot own (boss and event items) are excluded unless asked: the prototype's searches
found "winning" builds built on such items (`chip_apocalypse`), which were worthless.

## B-013 — Builds are compared with one AI on both sides, on common fights · 2026-12-09

Build evaluation reuses the pair of B-006 with builds swapped instead of AIs: same seed, same
AI driving both leeks. In a MAP-Elites generation every candidate plays the same opponents and
seeds, and a cell's elite is re-scored on those fights before a candidate may replace it:
replacement is a paired comparison, not a comparison with scores from other fights. The
archive's best scores are still optimistic (the maximum of noisy scores), so the top builds
are confirmed against the starting build by a sequential head-to-head match (B-007, B-008)
and a pool score on fresh seeds. A single pilot AI can be exploited by a build; confirming
with other AIs stays a manual step.

## B-014 — Counter-picks change items only, judged on held-out seeds · 2026-12-09

In the game, switching items is free while moving capital costs a restat potion, so by
default a counter-pick keeps the base loadout's capital and swaps weapons, chips and
components (`--with-capital` lifts this and flags restats). The pick per opponent archetype
is chosen on half of the seeds and reported on the other half next to the best single
loadout and the base: a recommendation that only fits noise does not look better than them.

## B-015 — `@tune` annotations: top-level literal declarations, strict grammar · 2026-12-09

Tunable constants are marked in the AI's own source: `// @tune MIN MAX [int|real] [log]
[step=S]` after a top-level `global`/`var` declaration of one variable initialised with a number
literal (`docs/tuning.md`). The kind is inferred from how the literal and bounds are written.
Anything malformed or unattached is an error with its file and line, so a typo cannot silently
drop a parameter. Substitution rewrites only the literal's span from the `leekscript-syntax`
tree (byte-identical elsewhere; the original value keeps the original text), so candidates are
ordinary content-addressed bundles (B-003). Rejected: text anchors or regexes over the source
(fragile, and they match inside comments and strings), a separate parameter file (drifts from
the code it describes).

## B-016 — SPSA by default, θ⁺ against θ⁻ on common seeds · 2026-12-09

SPSA needs two evaluations per step whatever the dimension and is built for noisy objectives;
playing the two perturbed points against each other on the same pairs makes every fight a
direct comparison and cancels the noise they share. Spall's gains (α = 0.602, γ = 0.101,
`A` = 10 % of the iterations) with a step clamp and Polyak–Ruppert averaging of the second
half. CEM is offered for exploration and few parameters; Bayesian optimisation and CMA-ES were
left out (more machinery for the same few-parameter, high-noise regime). Iteration `k` plays
fresh pairs `k·pairs…`, so the search does not over-fit a few seeds.

## B-017 — Tuning runs are resumable and deterministic · 2026-12-09

Random draws are functions of (run seed, iteration), fights of (suite, pair index), so an
iteration replays identically. Each completed iteration is stored in one transaction with the
optimiser's state after it and its candidates; an interrupted one leaves nothing and is
replayed. No generator state, no partial iteration to reconcile. A run is tied to its data and
engine versions (B-005); resuming with others is refused.

## B-018 — Confirmation on held-out pairs, SPRT [0, +10] · 2026-12-09

The search's own scores over-estimate the selected point, so a run ends with a two-sided
pentanomial GSPRT of the tuned bundle against the original on pairs no candidate played (from
pair index 10⁹; `Arena::run_match_from`). H1 is +10 Elo rather than the matches' +20 (B-007):
tuning a few weights of a working AI rarely gains more, and a [0, 10] test resolves that in a
few thousand fights. The verdict is stored with the run.

## B-019 — Exports never touch an AI's source folder · 2026-12-09

`lab tune export` writes into a new or empty folder only, and refuses any folder overlapping a
folder an AI was added from (`ai_names.source_path`). AI sources stay the user's to change; the
export carries a hidden `.lab-tune.json` that bundling skips, so the exported folder re-adds as
the same bundle.

## B-020 — Workers play jobs, the coordinator decides · 2026-12-09

Distributed workers write each job's fight rows into its job row; the coordinator reads them,
feeds pairs to the sequential test in index order and stores the fights up to the deciding
pair, through the same code as a local match (`RemotePairs` replaces only the local batch).
Fights are deterministic given (bundle, suite pair, data, engine), so the stored fights, the
verdict and every count are those of a local run whatever worker played what (B-008 across
machines; tested with three worker processes). The next round is queued while the current one
plays; pairs past the decision are cancelled or discarded, as the rest of a local round is.
Rejected: workers inserting into `fights` directly (pairs past the decision would be stored, or
deleted afterwards, and every match would have several writers).

## B-021 — Leases are (worker, attempt); lost work is retried, failed fights are not · 2026-12-09

Claims use `FOR UPDATE SKIP LOCKED` in one transaction (no two workers get a job); a lease
lasts 60 s and a heartbeat thread with its own connection extends all of a worker's leases
every 10 s. A result, a failure or a release is written only `WHERE worker = $w AND attempts =
$n AND state = 'running'`, so a worker whose job expired and was claimed again cannot write:
one result per job, no duplicate fights, no random tokens. An expired lease is retried
elsewhere up to 3 attempts; a fight that fails fails its job at once (deterministic: another
worker would fail the same way). A worker stopping cleanly gives its jobs back without counting
the claim. Queuing a job notifies `lab_jobs` and finishing one `lab_jobs_done`: idle workers
and waiting coordinators wake at once (with a 1 s poll alone, a match of trivial fights ran 50
times slower than locally), but notifications are only hints; every decision reads the tables
and a missed one costs at most a poll interval. Rejected: advisory locks (held by a session, lost with it,
invisible to queries), notifications as the protocol itself (lost while disconnected).

## B-022 — Workers refuse every other engine build; data travels in the ledger · 2026-12-09

A job carries the engine version key of its coordinator (B-004) and a worker claims only jobs
of its own key, reporting the others with their description (commits, source hashes,
compiler), so a result is never produced by an engine the match does not record. No notion of
"compatible" builds: any engine source change can change fights. The game data's `get-all`
bytes are uploaded once per data version as a blob addressed by `data_sha256`, so workers need
no snapshot on disk and cannot load a different one; AI bundles and suites are read from the
ledger by content address, and plugins are compiled on each worker for its own build.

## B-023 — Native AIs are pseudo-bundles versioned by their code and the engine · 2026-12-09

A native AI (`lab-search`) enters the ledger like any AI: a bundle of one file, `native.toml`,
holding its canonical specification (every parameter explicit), the hash of `lab-search`'s
sources (computed by its build script) and the engine version key; language version 0 marks it
(no LeekScript AI has it). The bundle hash thus changes whenever the specification, the search
code or the engine does, and fights, matches and scorecards need nothing new: no schema
migration, no second kind of contestant. `native:<spec>` records it for the running build and
names it `native-<spec>`; a pseudo-bundle of another build is refused when loaded by name or
hash rather than played by code it was not recorded with. Rejected: an `ais.native` column (a
migration and a second code path everywhere AIs are read), hashing the specification alone
(results of different search code would mix under one AI).

## B-024 — Searches never read the fight's random generator · 2026-12-09

The step API's snapshots copy the fight's generator, whose next draws are the coming critical
hits and damage rolls. A search replaces it in every copy with its own generator, seeded from
the AI's `seed`, the turn, the entity and the search step (each Monte-Carlo rollout differs):
a native AI knows what a LeekScript AI can know, and stays deterministic given its seed.

## B-025 — A native AI's cost is its time, stored as its operations · 2026-12-09

Native runs are recorded like AI runs (`leekwars_ls::NativeAis` reports a cost per run): the
lab reports the microseconds a run took, so ledger rows, batch summaries and `lab match`'s
`ops/turn` give a native AI's time per turn with no new column. Times vary between runs and
machines; they never enter a verdict. Native AIs have no operation budget: their limits are
their search budgets (states, iterations), which keep them deterministic; time caps exist but
are off by default.


## B-026 — A created stat once per leek, checked before the forge and the equip · 2026-12-09

The server refuses a component alteration that would create a stat (one the component's template
lacks) another component of the leek already created (`component/alter`: 409
`duplicate_exception_stat`, nothing spent), refuses equipping such a piece and skips it in
`loadout/apply`; its preview does not check it. The rule is per leek and per stat, across the
leek's components: three refusals of +life on a `thokozani` came after +life on the `core3` of
the same leeks, while +life on components with life in their template went through after it.
The validator reports it as an error, the forge planner drops such recipes and reserves a
created stat for the first component it plans it on (every planned attempt assumed to succeed),
and `lab plan alter` respects it. Rejected: relying on previews (they answer with odds).

## B-027 — Components past the 8 slots count for nothing · 2026-12-09

Leeks can keep more components than their slots hold (pieces returned by a rebalance, recovery
pieces taking 3 slots). The site's totals of the 20 leeks of the user's accounts, in two
snapshots, match the characteristics bought plus the components that fit in slot order, 40 of 40,
and miss 3 when every worn component counts. The model counts only those
(`Loadout::active_components`), keeps the dead ones worn for availability (their copies are not
free), and drops them from implicit targets and before fights. Whether the server stops at the
first piece that overflows or skips it and continues cannot be told from these leeks (the dead
pieces were always last); the model skips it and continues.

## B-028 — Farmer and team tests play whole sides against real compositions · 2026-12-09

A loadout change is judged in each fight type the leek plays: the pool test is generalised to
sides (`side_test`), the candidate side and the base side differing by one leek, against
opponent sides drawn from a suite's compositions (real sides of real fights, kept whole: suites
gained optional `compositions`, absent from older suites' JSON so their hashes stay). Pairing
reuses the solo test's draws and statistics unchanged (a one-leek side is the solo test,
fight for fight). Rejected: farmer and team suites of leeks drawn one by one (random teams of
unrelated leeks do not look like real matchmaking), scoring a leek inside its team by its own
damage or survival (the team's result is what the player gets).

## B-029 — Git revisions are AIs, read without a checkout, bundled by their AI files · 2026-12-09

`<repo>@<rev>` (a repository registered in the ledger) and `git:<path>@<rev>` name AIs wherever a
name is accepted: `Ledger::ai` resolves them, so every command gets them without change. A
revision is read with `git log -1`, `git ls-tree` and one `git cat-file --batch` (the `git`
command, `--end-of-options` before user revisions); the user's working tree and index are never
touched, so another process may read `sprout@HEAD~3` while the owner edits. `worktree` reads
the files on disk (tracked and untracked, minus ignored). The AI's files are those under its root
matching include patterns (default `**/*.ls`) plus the entry: documentation, notes, tools and
suites in the same repository do not make a new AI, so commits with the same AI files share one
content-addressed bundle (B-003) and its results. The bundle is unchanged in form; where it comes
from is extra rows (`ai_sources`: repository, commit, date, subject, dirty), and unnamed bundles
are labelled `<repo>@<oldest commit>`. Registrations live in the ledger (`ai_repos`) so every
machine reaching it resolves the same names. Rejected: `git archive` or a checkout into a
temporary folder (slower, a second copy, and a checkout touches the repository's state); the
`gix` crate (a large dependency for three plumbing commands); bundling every file of the
repository (a README edit would make a new AI and split its results); following `include`s from
the entry (LeekScript include resolution belongs to the toolchain, and patterns are explicit).

## B-030 — The regression gate: no suite worse, better somewhere or overall · 2026-12-09

`lab gate <name>` plays the candidate against the lineage's last accepted version, one sequential
match per suite, each with two tests on the same pairs: gain (H0 0 against H1 `elo1`, default
+5) and regression (H0 0 against H1 `elo0`, default −5), α = β = 5 %. Accepted when no suite is
worse, every suite decided, and it is better on one suite or overall (the 95 % interval of the
pooled Elo difference above 0); rejected at the first worse suite (later suites are not played)
or when neutral everywhere; inconclusive when a suite hits its fight limit. Two one-sided tests
around 0 rather than one test between −5 and +5: a candidate exactly as strong as the baseline on
one suite and better on another would fail the single test half the time; here it is found
neutral there (≈ 90 %) and accepted. Rejected: a fixed number of pairs per suite (slow when
versions differ a lot, blind when they differ little), Bonferroni-corrected error rates per
suite (the gate is a filter for regressions, not a claim of gain; a rejected change can always be
accepted by hand). Exit codes (0, 2, 3) make it a CI step.

## B-031 — Lineages are append-only rows, gates are kept whatever their outcome · 2026-12-09

The accepted versions of an AI are rows of `ai_accepted` in order (bundle, commit, gate, matches,
note); the baseline is the last one, `<name>@accepted` names it, and `--accept` appends one by
hand. Every gate is a `gates` row with its rules, versions, matches and per-suite results,
including rejected, inconclusive and unchanged ones, so `lab ai versions` and `--status` can show
what each commit went through. Rejected: a movable name for the accepted version (`ai_names` is
the folder-name mechanism and its history does not say why a version moved), storing the
lineage in a config file (other machines reaching the ledger would not see it). Migration 6 only
adds tables and the `lab_ai_label` function; older binaries keep working on a migrated ledger.


## B-032 — Battle royales: alternate slots, swapped; scored by ranks, tested on exact scores · 2026-12-10

A battle-royale suite (`fight_type = "battle_royale"`, `players`, default 10) puts N leeks in one
fight, each its own team and farmer. A pair is two royales on the same seed and builds: AI A
controls the even slots and B the odd ones, then the reverse. Every build and start cell is
played once by each AI, slot ids and names never depend on the AI, and an AI against itself
plays the same fight twice, so its pair score is exactly ½ (no noise to cancel). A fight scores A
by the share of (A leek, B leek) couples where A's leek finished ahead, a tie half (the
Mann–Whitney statistic in [0, 1]); ranks follow death order (survivors share the best rank,
deaths during the same entity turn tie). The pair score (the mean of its two fights) is the unit
of the test: the pentanomial GSPRT generalised to the scores observed (the same empirical
maximum-likelihood ratio with the extremes 0 and 1 regularised), so `match`, `gate`, `tune`,
scorecards and the distributed workers reuse the paired machinery unchanged, with the score
mapped to Elo by the logistic model as for duels. Ranks per slot are stored with each fight
(migration 7, a nullable `fights.ranks`). Near-level pairing draws the first slot, then the others
among builds within `level_gap` of it, without repeats while enough are. Rejected: A on one leek
of N fights against N − 1 leeks of B (N fights a unit instead of 2, and the score measures "one
A among B's" rather than A against B); scoring by survival or by A's best rank only (both throw
away most of the ranking); quantising pair scores into the pentanomial's five outcomes (biased
mean, Elo off); a separate t-test (a second sequential procedure to maintain, and the generalised
ratio already reduces to it for large samples).

## B-033 — A gate suite is "same" after 24 pairs of identical fights · 2026-12-11

A change confined to some fights (a team-size branch, a boss path) leaves the other suites'
fights untouched: every pair is a perfect mirror and the gate's two tests only reach neutral
after ~200 split pairs (an hour on an 8v8 suite). When the first `same_pairs` pairs (default 24,
`--same-pairs`, 0 off) are all mirrors, the suite ends **same** (verdict `identical`), counted
as neutral by the rule. A pair is a mirror when its two fights, which differ only by which AI
controls which side, agree on everything the ledger records of the fight: winning side, turns
and, side by side, operations, AI runs, most expensive run, errors and battle royale ranks. One
pair that is not a mirror turns the check off for the rest of the suite. The first round is cut
at `same_pairs` so the check costs no extra pairs. Equal operations are required, not only equal
outcomes: operations are the cheapest strong witness that both AIs executed the same code path
(two AIs that win the same fights by different moves would almost always differ there), at the
cost of missing changes that only add a few operations to untouched fights (those suites run the
tests as before). Rejected: comparing outcomes and turns only (differently playing AIs can
agree on them for 24 pairs on a lopsided suite); a hash of the action log (the best witness, but
the engine's fight summary carries none: a generator release, and a ledger column for the
distributed workers' rows; worth it if op-only differences turn out common).
