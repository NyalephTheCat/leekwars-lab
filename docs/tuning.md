# Tuning

`lab tune` searches better values for an AI's numeric constants by playing fights, then checks
the result with a sequential match on fights the search never saw. Everything is in the crate
`lab-tune`: annotations (`params.rs`), the optimisers (`spsa.rs`, `cem.rs`, pure functions
testable without fights) and the loop (`tuner.rs`).

```sh
lab tune params verdant                       # what can be tuned
lab tune verdant --suite private-solo --params W_KILL,W_DANGER --budget 4000 --plugin
lab tune status                               # runs, iterations, verdicts
lab tune show 3 [--candidates]                # trajectory, tuned values, confirmation
lab tune resume 3                             # after Ctrl-C, a crash, or to confirm
lab tune export 3 --out /somewhere/new        # the tuned AI's files
```

## Annotations

A constant is tunable when it is a **top-level** `global` or `var` declaration of a single
variable, or a **field** (static or instance) of a top-level class, initialised with a number literal,
followed on the **same line** by a line comment whose text starts with `@tune`:

```text
declaration := ("global" | "var") [type] NAME "=" ["-"] NUMBER [";"]    one item on the line
             | [access] ["static"] ["final"] [type] NAME "=" ["-"] NUMBER [";"]    in a class
annotation  := "//" "@tune" MIN MAX { OPTION }
OPTION      := "int" | "real" | "log" | "step=" NUMBER
```

```leekscript
global W_KILL = 250       // @tune 0 1500            integer (literal and bounds are integers)
global W_DANGER = 1.0     // @tune 0.2 3             real
global W_APPROACH = 20    // @tune 0 100 real        forced real: written 20.0, 37.5…
global RADIUS = 3         // @tune 1 9 step=2        integer on the grid 1, 3, 5, 7, 9
global W_EPS = 0.01       // @tune 0.001 1 log       searched on a log scale (MIN > 0)
global W_MIX = -0.5       // @tune -1 1 step=0.05    reals with two decimals
```

- `MIN < MAX`; the search stays in `[MIN, MAX]`. A current value outside the range is allowed
  (the search starts from the nearest bound).
- **Kind**: integer when the literal and both bounds are written as integers and the step, if
  any, is whole; real otherwise; `int` / `real` force it. Reals are written with a decimal
  point (`2.0`, never `2`), rounded to 4 decimals, or to as many decimals as `step` has.
- **`step=S`**: values are `MIN + k·S`.
- **`log`**: the search space maps logarithmically (`u = ln(v/MIN) / ln(MAX/MIN)`), for weights
  whose order of magnitude is the question.
- A field's parameter is named **`Class.FIELD`** (`--params Race.HORIZON,RaceWeights.horizon`),
  a global by its own name. A static field reads like a global (0 operations); a `static final`
  field is a compile-time constant, tunable too (each candidate is a new bundle). An instance
  field's initialiser is its default: tuning it changes the value every new object of the class
  starts with — the shape of a configuration object whose groups are classes (reading
  `config.race.horizon` costs 2 operations, one per field access).

  ```leekscript
  class Race {
      static real HORIZON = 3.0      // @tune 1 6            parameter Race.HORIZON
      static integer DEPTH = 4       // @tune 1 10
  }
  class RaceWeights {
      public real horizon = 2.0      // @tune 1 4            parameter RaceWeights.horizon
  }
  ```
- A comment that only *mentions* `@tune` (not as its first word) is ignored. Every other
  problem is an error, with the file and line: an unknown option, an empty range, a `@tune`
  comment after no tunable declaration (inside a function, alone on its line, after an
  expression that is not a literal, on a field without initialiser), several variables on the line, a
  name tuned twice.
  A typo never silently drops a parameter.

verdant's 39 annotations (`MIN MAX` only) all parse; `lab tune params <AI>` lists them.

**Substitution.** A candidate is the original bundle with each parameter's literal replaced:
the literal's byte span comes from the `leekscript-syntax` tree (the sign included), every other
byte of every file is kept. The candidate is stored as a new content-addressed bundle (B-003);
a value equal to the original keeps the original text, so the original point *is* the original
bundle. Tuning reads the frozen bundle from the ledger, never the AI's folder.

## The loop

Every parameter is normalised to `u ∈ [0, 1]` (linear or log). An optimiser proposes points,
each point becomes a bundle (values quantised: integers, steps, decimals), each bundle plays a
**fixed match** of `--pairs` pairs (two fights each, sides swapped, B-006) and its score is its
mean points per fight.

- **Common seeds.** All candidates of an iteration play the same suite pairs (same seeds, same
  builds), so the noise they share — map, builds, start cells — cancels in their comparison.
- **Fresh seeds.** Iteration `k` plays pairs `k·pairs … (k+1)·pairs − 1`, so the search does not
  over-fit a handful of fights.
- **Opponents.** By default SPSA plays `θ⁺` against `θ⁻` directly (self-play): one paired fight
  is a direct comparison of the two, the most informative use of a fight. With `--vs A,B`, both
  points play every listed opponent on the same pairs and `f±` are their mean scores. CEM always
  needs a reference: the listed opponents, else the original AI.
- **Budget.** `--budget` fights for the loop; the number of iterations is
  `budget / fights per iteration` (SPSA self-play: `2·pairs`; SPSA with `O` opponents:
  `4·O·pairs`; CEM: `population · max(O, 1) · 2·pairs`).

Every candidate is a bundle and every evaluation a stored match, so all fights of a run are in
the ledger with their versions, like any match.

## SPSA (default)

Simultaneous perturbation stochastic approximation (Spall 1992) estimates a gradient from two
evaluations whatever the dimension: draw `Δ ∈ {−1, +1}ⁿ`, play `θ + c_k Δ` against `θ − c_k Δ`,
and estimate `ĝ_i = (f⁺ − f⁻) / (u⁺_i − u⁻_i)`, where `u±` are the points as actually played
(clipped to the box and quantised; a coordinate whose two values coincide gets no gradient
rather than a wrong one). Then `θ ← clip(θ + clamp(a_k ĝ, ±max_step))`.

It is the natural fit for noisy win rates: two evaluations per step regardless of `n`, the pair
of evaluations shares its seeds, and the method tolerates noise by construction (decreasing
gains average it out). It is what chess engines use to tune evaluation weights (fishtest).

| Hyper-parameter | Default | Why |
|---|---|---|
| `c` (`--perturbation`) | 0.1 of the range | Large enough that `θ⁺` and `θ⁻` differ measurably in a few dozen fights (a perturbation of ±10 % of the range on every parameter at once); small enough to stay local |
| `γ` | 0.101 | Spall's practical value: `c_k` decays slowly (≈ 0.07 after 40 iterations) |
| `lr` (`--lr`) | 0.05 | First step, in units of the range, for `f⁺ − f⁻ = 0.1` (a 55 % head-to-head score): `a = lr · 2c / 0.1 · (A + 1)^α` |
| `α` | 0.602 | Spall's practical value for the step decay |
| `A` | 10 % of the iterations | Stability constant: tames the first steps without slowing the last ones |
| `max_step` | 0.1 of the range | A lucky noisy difference cannot throw `θ` across the box |
| result | mean of the iterates of the second half | Polyak–Ruppert averaging: under noise the average is far less variable than the last iterate |
| `--pairs` | 32 | 64 fights per iteration: many small iterations beat few large ones for SPSA |

## CEM

The cross-entropy method samples a population from a diagonal Gaussian `N(μ, σ²)` (clipped;
candidate 0 is `μ` itself, so the trajectory has a reference score), plays every candidate on
the same pairs, keeps the elite, and moves the distribution towards it:
`μ ← (1−β) μ + β mean(elite)`, `σ ← max((1−β) σ + β sd(elite), σ_min)`. The result is the final
`μ`. It needs no gradient and explores more broadly, at the price of `population` evaluations per
iteration and a selection that noise can fool (the elite of a noisy population is partly the
luckiest); use it for few parameters, or to explore before an SPSA run.

| Hyper-parameter | Default | Why |
|---|---|---|
| `population` (`--population`) | `max(8, 4 + ⌊3 ln n⌋)` | The CMA-ES rule of thumb, floored: fewer candidates cannot tell an elite from noise |
| elite | 30 % (≥ 1) | The usual 10–30 %; the high end because selection under noise needs averaging |
| `β` | 0.7 | Smoothing: a noisy elite moves the distribution only part of the way |
| `σ₀` (`--sigma`) | 0.25 of the range | Covers most of the box around the start in the first iterations |
| `σ_min` | 0.02 | Noise must not collapse the search on a lucky point |
| `--pairs` | 16 | Per candidate and opponent: populations are large |

## Determinism and resuming

Every random draw (SPSA signs, CEM samples) is a function of the run seed and the iteration
(SplitMix64), fights are deterministic given their suite pair (B-008), and pair ranges are fixed
by the iteration number. A run therefore replays identically, on any thread count, and resuming
needs no generator state: each completed iteration is stored **with the optimiser's state after
it**, in one transaction with its candidates. An interrupted iteration leaves no row (its
matches stay in the ledger, cancelled or complete, unreferenced) and is replayed identically by
`lab tune resume`; an interrupted confirmation match is played again from its first pair. The
end-to-end test checks that a run interrupted and resumed on another
thread count gives the same tuned bundle as an uninterrupted one.

A run is tied to its data and engine versions (B-005): resuming with another binary or another
data snapshot is refused.

## Confirmation

The tuned point was **selected** by fights: the scores seen during the search over-estimate it
(the winner's curse), and SPSA's last evaluations compare `θ±`, not the result to the original.
So the result is never reported from the search's own fights. The run ends with a sequential
match of the tuned bundle against the original, on **held-out pairs** (from pair
1 000 000 000; a run's iterations stay far below), i.e. seeds and build draws no candidate
played:

- two-sided pentanomial GSPRT (the `lab match` test, `docs/statistics.md`), default
  H0: +0 Elo, H1: +10 Elo, α = β = 5 % (`--elo0 --elo1 --alpha --beta`);
- at most `--confirm-fights` (default 20 000); an undecided match reports the Elo estimate
  with its interval;
- verdicts: *tuned stronger* (it is better, by about 10 Elo or more, at error rate α),
  *original stronger* (the search went wrong: over-fit or a noisy drift), *no difference of
  10 Elo either way* (keep the original, or tune longer).

Why +10 and not the matches' +20: tuning a few weights of a working AI rarely gains 20 Elo;
a [0, 10] test resolves differences of that size, at the cost of a few thousand fights. A
tuned AI should still meet its real opponents (`lab match`, `lab scorecard`) before it is
deployed; the confirmation only says it beats the version it came from.

## What is stored

Three tables (migration 2, `docs/ledger.md`): `tune_runs` (AI, suite, method, parameter
specifications, configuration, opponents, versions, status, tuned bundle and values,
confirmation match and verdict), `tune_iterations` (state after the iteration, first pair,
fights, summary: `f±`, gradient, `a_k`, `c_k` / scores, elite, `μ`, `σ`) and `tune_candidates`
(point, values, bundle, matches, pairs, score). The tuned bundle is named `<AI>-tune<run>`.

`lab tune export` writes the tuned bundle's files into a new (or empty) folder, never into a
folder an AI was added from, with a hidden `.lab-tune.json` (run, values, verdict) that
`lab ai add` skips, so re-adding the folder gives back the same bundle.

## Caveats

- An AI may override its `@tune` globals at run time: verdant replaces them with its team
  profile in farmer and team fights (`TEAM_PROFILE`), so tuning them there changes nothing.
  Tune solo constants on a solo suite.
- Self-play tunes against the AI itself. If the target is a specific opponent pool, pass it
  with `--vs`.
- Constants that change the operation budget (`BUDGET`, search widths) trade strength against
  operations; the scorecard's operations per turn tells whether a gain is only "think longer".
