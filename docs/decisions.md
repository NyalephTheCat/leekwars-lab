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
