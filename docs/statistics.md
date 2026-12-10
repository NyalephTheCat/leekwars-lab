# Statistics

All of it lives in `lab-arena/src/stats.rs`.

## Paired fights

A match plays **pairs**: pair `k` of a suite fixes an engine seed and the leek build of every
slot; the pair's two fights put AI A on side 1 then on side 2, everything else equal. This
cancels the side and first-move bias and the build matchup (A plays build X against Y once and
build Y against X once), which removes most of the variance that is not about the AIs.

The two fights of a pair are correlated, so the unit of every statistic is the pair, scored by
A's points over its two fights: 0, ½, 1, 1½ or 2 (a win is 1 point, a **draw ½**). The counts of
these five outcomes are the **pentanomial** distribution of the match.

## Elo and score

A's expected score `s` and the Elo difference `d = elo(A) − elo(B)` are linked by the logistic
model `s = 1 / (1 + 10^(−d/400))`. The score includes draws (`s = P(win) + P(draw)/2`), so a test
"on win probability" and a test on Elo are the same test: `lab match --p0 0.5 --p1 0.55` is
converted to Elo bounds.

The estimate printed with every match is the mean pair score with a 95 % normal interval
(`mean ± 1.96 · sd / √pairs`), mapped to Elo.

## The sequential test (GSPRT)

`lab match` plays until a **sequential probability ratio test** decides, which needs far fewer
fights than a fixed sample when the AIs differ a lot and still controls the error rates when they
do not. Hypotheses are Elo differences:

- H0: `d = elo0` (default 0), H1: `d = elo1` (default +20);
- α (accept H1 when H0 holds) and β (accept H0 when H1 holds), default 5 % each;
- stop when the log-likelihood ratio leaves `[ln(β/(1−α)), ln((1−β)/α)]` = `[−2.94, +2.94]`.

The draw rate and the pair correlation are unknown, so the likelihood is the **generalised**
one: under each hypothesis, the pentanomial distribution of maximum likelihood whose mean is the
hypothesis' score (a Lagrange multiplier found by bisection), as in chess engine testing
(fishtest's pentanomial GSPRT). Empty outcomes get a weight of 10⁻³ so no outcome has probability
zero. Unlike the normal approximation, this LLR stays small after a handful of pairs.

**Two-sided by default.** The classic test only answers "is A better by `elo1`?". `lab match`
also runs the mirror test (H0 `−elo0` against H1 `−elo1`) and concludes:

| Upper test | Mirror test | Verdict |
|---|---|---|
| H1 | — | A is stronger |
| — | H1 | B is stronger |
| H0 | H0 | no difference of `elo1` either way |

Each test stops at its first crossing. `--one-sided` runs the classic test alone.

The mirror test may also have its own bounds (`TestParams::mirror`): the regression gate tests
"better by `elo1`" (H0 0 against H1 +5) and "worse by `−elo0`" (H0 0 against H1 −5) on the same
pairs ([Versions and gates](versions.md)).

**Deterministic stopping.** Pairs are played in rounds over the thread pool, but they are fed to
the test in index order and the match is cut at the pair that decides: the verdict, the number
of fights and the stored fights do not depend on the thread count or the round size.

`--max-fights` (default 20 000) ends an undecided match; `--fixed N` plays exactly `N` pairs.

## Battle royales

A battle-royale pair (see [Suites](suites.md#battle-royales)) is two fights on the same seed and
builds, A on the even slots then on the odd ones. A fight scores A by the finishing ranks:

```text
score = (#{(a, b) : rank(a) < rank(b)} + ½ · #{(a, b) : rank(a) = rank(b)}) / (|A| · |B|)
```

over every couple of one of A's leeks `a` and one of B's leeks `b` (the Mann–Whitney statistic
scaled to [0, 1]: 1 when all of A's leeks outlive all of B's, ½ for an even split). The pair
score is the mean of its two fights' scores. B's score is `1 − score`, and since the second fight
gives every leek of the first to the other AI, an AI against itself (or a copy) scores exactly ½
on every pair: builds, start cells and turn order cancel within the pair, as sides do in a duel.
Wins, draws and losses count fights scored above, at or below ½; the match also reports the mean
rank of each AI's leeks and the royales each won (last leek standing).

Pair scores are no longer five values, so they are kept exactly (`ScoreSample`, multiples of
1/14 400, exact for up to ten leeks) and the **same generalised test** runs on the scores
observed: under each hypothesis the maximum-likelihood distribution over the observed values
with the hypothesis' mean (empirical likelihood), the extremes 0 and 1 always in the support
with a weight of 10⁻³ pairs when unobserved. For pentanomial data both give the same ratio; for
many distinct values it tends to the normal-approximation ratio
`n (s₁ − s₀)(2 m − s₀ − s₁) / (2 σ²)`. The score maps to Elo by the logistic model, so `elo0`,
`elo1`, the estimate, the gate's bounds and the tuner's objective keep their meaning ("A's leeks
outrank B's this often"). The pentanomial printed for a royale match rounds each pair to the
nearest half point (display only); gates pool exact scores when a suite is a royale.

## Ratings (round robins)

`lab matrix` plays every couple of AIs on a suite and fits a **Bradley–Terry** model (the
logistic model behind Elo, all players at once) by the minorisation–maximisation algorithm, draws
counted as half wins, with one virtual draw between every pair of players that met (keeps an
unbeaten player finite). Ratings are centred on 0 on the Elo scale. The 95 % intervals come from
the inverse Fisher information (pseudo-inverse of its Laplacian); they treat the fights as
independent, which slightly understates the error of paired fights.

## Scorecards

Per suite and opponent, and per fight type over every opponent: fights, wins/draws/losses, score
and Elo difference with its interval (complete pairs only), mean turns, the AI's operations per
AI run (mean and 95th percentile of the per-fight means), its most expensive single run, the
opponent's operations per run and the system errors in the AI's farmer logs (crashes, invalid
AI…). Operations count the leeks' own turns; summons' closures are not included.
