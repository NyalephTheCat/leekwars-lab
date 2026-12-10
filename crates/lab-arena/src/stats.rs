//! The statistics of the lab (`docs/statistics.md`).
//!
//! - Elo and expected score: `score = 1 / (1 + 10^(−elo / 400))`.
//! - [`Pentanomial`]: outcomes of *pairs* of fights (same seed and builds, sides swapped);
//!   A's points over the pair are 0, ½, 1, 1½ or 2. Pairs are independent, single fights of
//!   a pair are not, so every statistic works on pairs.
//! - [`Sprt`]: the generalised sequential probability ratio test on the pentanomial model,
//!   with the exact maximum-likelihood log-likelihood ratio (as chess engine testing does).
//! - [`SequentialTest`]: one-sided (is A better?) or two-sided (which one is better?) on top
//!   of [`Sprt`].
//! - [`ScoreSample`]: pair scores anywhere in [0, 1] (battle royales score a fight by the
//!   finishing ranks); the same generalised test runs on the scores observed.
//! - [`bradley_terry`]: ratings of several AIs from their pairwise results, with confidence
//!   intervals from the Fisher information.

use serde::{Deserialize, Serialize};

/// The z value of a 95 % two-sided confidence interval.
pub const Z95: f64 = 1.959_963_984_540_054;

/// Expected score of a player `elo` points stronger.
pub fn score_from_elo(elo: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf(-elo / 400.0))
}

/// Elo difference giving an expected score (clamped to ±1200 at the extremes).
pub fn elo_from_score(score: f64) -> f64 {
    let s = score.clamp(1e-3, 1.0 - 1e-3);
    -400.0 * (1.0 / s - 1.0).log10()
}

/// Counts of pair outcomes from A's point of view: index `k` holds the pairs where A scored
/// `k / 2` points (0 = lost both, 4 = won both; a draw is half a point).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pentanomial(pub [u64; 5]);

/// The pair scores of the outcomes (A's points / 2).
const PAIR_SCORE: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

impl Pentanomial {
    /// Adds a pair where A scored `points` (0, 0.5, …, 2).
    pub fn add(&mut self, points: f64) {
        let k = (points * 2.0).round().clamp(0.0, 4.0) as usize;
        self.0[k] += 1;
    }

    /// Number of pairs.
    pub fn pairs(&self) -> u64 {
        self.0.iter().sum()
    }

    /// A's total points.
    pub fn points(&self) -> f64 {
        self.0
            .iter()
            .enumerate()
            .map(|(k, &n)| k as f64 / 2.0 * n as f64)
            .sum()
    }

    /// Frequencies, with empty outcomes given a tiny weight so that the model never assigns
    /// probability zero to an outcome (fishtest's regularisation).
    fn frequencies(&self) -> [f64; 5] {
        let mut c = self.0.map(|n| n as f64);
        for x in &mut c {
            if *x == 0.0 {
                *x = 1e-3;
            }
        }
        let total: f64 = c.iter().sum();
        c.map(|x| x / total)
    }

    /// Mean and variance of the pair score (regularised).
    pub fn mean_var(&self) -> (f64, f64) {
        let f = self.frequencies();
        let mean: f64 = f.iter().zip(PAIR_SCORE).map(|(p, a)| p * a).sum();
        let var: f64 = f
            .iter()
            .zip(PAIR_SCORE)
            .map(|(p, a)| p * (a - mean).powi(2))
            .sum();
        (mean, var)
    }

    /// Score and Elo difference of A with a 95 % confidence interval (normal approximation on
    /// pair scores).
    pub fn estimate(&self) -> Estimate {
        let n = self.pairs();
        if n == 0 {
            return Estimate::default();
        }
        let (mean, var) = self.mean_var();
        let se = (var / n as f64).sqrt();
        Estimate {
            pairs: n,
            score: self.points() / (2 * n) as f64,
            elo: elo_from_score(mean),
            elo_low: elo_from_score(mean - Z95 * se),
            elo_high: elo_from_score(mean + Z95 * se),
        }
    }
}

/// A's strength relative to B.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    /// Pairs played.
    pub pairs: u64,
    /// A's score (points / fights).
    pub score: f64,
    /// Elo difference A − B.
    pub elo: f64,
    /// Lower end of the 95 % interval.
    pub elo_low: f64,
    /// Upper end of the 95 % interval.
    pub elo_high: f64,
}

impl Estimate {
    /// Half-width of the interval (for `elo ± x` displays).
    pub fn elo_error(&self) -> f64 {
        (self.elo_high - self.elo_low) / 2.0
    }
}

/// The maximum-likelihood distribution over outcomes of scores `values` with mean score `s`,
/// given the observed frequencies `f` (Lagrange multiplier found by bisection).
fn mle_with_mean(values: &[f64], f: &[f64], s: f64) -> Vec<f64> {
    let d: Vec<f64> = values.iter().map(|a| a - s).collect();
    // p_i = f_i / (1 + λ d_i); every denominator must stay positive.
    let lo = -1.0 / d.iter().copied().fold(f64::MIN, f64::max) + 1e-12;
    let hi = -1.0 / d.iter().copied().fold(f64::MAX, f64::min) - 1e-12;
    let g = |l: f64| -> f64 {
        f.iter()
            .zip(&d)
            .map(|(fi, di)| fi * di / (1.0 + l * di))
            .sum()
    };
    let (mut a, mut b) = (lo, hi);
    for _ in 0..200 {
        let m = 0.5 * (a + b);
        // g is decreasing in λ.
        if g(m) > 0.0 {
            a = m;
        } else {
            b = m;
        }
    }
    let l = 0.5 * (a + b);
    let mut p: Vec<f64> = f
        .iter()
        .zip(&d)
        .map(|(fi, di)| fi / (1.0 + l * di))
        .collect();
    let total: f64 = p.iter().sum();
    for x in &mut p {
        *x /= total;
    }
    p
}

/// The generalised log-likelihood ratio of mean score `s1` against `s0` for `n` pairs whose
/// outcomes `values` have the (regularised) frequencies `f`.
fn generalised_llr(values: &[f64], f: &[f64], n: u64, s0: f64, s1: f64) -> f64 {
    if n == 0 {
        return 0.0;
    }
    let p0 = mle_with_mean(values, f, s0);
    let p1 = mle_with_mean(values, f, s1);
    let per_pair: f64 = (0..f.len()).map(|i| f[i] * (p1[i] / p0[i]).ln()).sum();
    n as f64 * per_pair
}

/// Grid of [`ScoreSample`] scores: a pair score is stored as a multiple of `1 / SCORE_GRID`.
/// 14 400 = 4 · 3 600 makes every battle-royale pair score of up to 10 leeks exact (a fight
/// score is a multiple of `1 / (2 · k · (N − k))`, a pair's mean of two of them) and the
/// pentanomial's quarters too.
pub const SCORE_GRID: u32 = 14_400;

/// Pair scores in [0, 1] (A's mean score over the two fights of a pair) when they are not
/// limited to the pentanomial's five values: battle royales score a fight by the finishing
/// ranks of A's leeks against B's (`docs/statistics.md`). Counts by score, on a grid of
/// `1 / SCORE_GRID`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScoreSample(pub std::collections::BTreeMap<u32, u64>);

impl ScoreSample {
    /// Adds a pair where A scored `score` (0 to 1).
    pub fn add(&mut self, score: f64) {
        let k = (score.clamp(0.0, 1.0) * f64::from(SCORE_GRID)).round() as u32;
        *self.0.entry(k).or_default() += 1;
    }

    /// Adds every pair of another sample.
    pub fn merge(&mut self, other: &ScoreSample) {
        for (&k, &n) in &other.0 {
            *self.0.entry(k).or_default() += n;
        }
    }

    /// Number of pairs.
    pub fn pairs(&self) -> u64 {
        self.0.values().sum()
    }

    /// Mean pair score (0.5 when empty).
    pub fn mean(&self) -> f64 {
        let n = self.pairs();
        if n == 0 {
            return 0.5;
        }
        self.0
            .iter()
            .map(|(&k, &c)| f64::from(k) / f64::from(SCORE_GRID) * c as f64)
            .sum::<f64>()
            / n as f64
    }

    /// The observed scores, with 0 and 1 always present, and their frequencies: unobserved
    /// extremes get a weight of 10⁻³ pairs, so that every hypothesis' mean lies inside the
    /// support (the pentanomial's regularisation, applied to the extremes only).
    fn support(&self) -> (Vec<f64>, Vec<f64>) {
        let mut counts = self.0.clone();
        counts.entry(0).or_default();
        counts.entry(SCORE_GRID).or_default();
        let values: Vec<f64> = counts
            .keys()
            .map(|&k| f64::from(k) / f64::from(SCORE_GRID))
            .collect();
        let c: Vec<f64> = counts
            .values()
            .map(|&n| if n == 0 { 1e-3 } else { n as f64 })
            .collect();
        let total: f64 = c.iter().sum();
        (values, c.iter().map(|x| x / total).collect())
    }

    /// Mean and variance of the pair score (regularised).
    pub fn mean_var(&self) -> (f64, f64) {
        let (values, f) = self.support();
        let mean: f64 = f.iter().zip(&values).map(|(p, a)| p * a).sum();
        let var: f64 = f
            .iter()
            .zip(&values)
            .map(|(p, a)| p * (a - mean).powi(2))
            .sum();
        (mean, var)
    }

    /// Score and Elo difference of A with a 95 % confidence interval (normal approximation on
    /// pair scores), as [`Pentanomial::estimate`].
    pub fn estimate(&self) -> Estimate {
        let n = self.pairs();
        if n == 0 {
            return Estimate::default();
        }
        let (mean, var) = self.mean_var();
        let se = (var / n as f64).sqrt();
        Estimate {
            pairs: n,
            score: self.mean(),
            elo: elo_from_score(mean),
            elo_low: elo_from_score(mean - Z95 * se),
            elo_high: elo_from_score(mean + Z95 * se),
        }
    }

    /// The pentanomial view: every pair rounded to the nearest of A's points 0, ½, … 2.
    pub fn binned(&self) -> Pentanomial {
        let mut p = Pentanomial::default();
        for (&k, &n) in &self.0 {
            let points = 2.0 * f64::from(k) / f64::from(SCORE_GRID);
            p.0[(points * 2.0).round().clamp(0.0, 4.0) as usize] += n;
        }
        p
    }
}

impl From<&Pentanomial> for ScoreSample {
    fn from(p: &Pentanomial) -> Self {
        ScoreSample(
            p.0.iter()
                .enumerate()
                .filter(|&(_, &n)| n > 0)
                .map(|(k, &n)| (k as u32 * SCORE_GRID / 4, n))
                .collect(),
        )
    }
}

/// Which hypothesis a test accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hypothesis {
    /// H0: the Elo difference is `elo0`.
    H0,
    /// H1: the Elo difference is `elo1`.
    H1,
}

/// A sequential probability ratio test between two Elo differences.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sprt {
    /// Elo difference under H0.
    pub elo0: f64,
    /// Elo difference under H1.
    pub elo1: f64,
    /// Probability of accepting H1 when H0 holds.
    pub alpha: f64,
    /// Probability of accepting H0 when H1 holds.
    pub beta: f64,
}

impl Sprt {
    /// The test's stopping bounds on the log-likelihood ratio: (accept H0 at or below,
    /// accept H1 at or above).
    pub fn bounds(&self) -> (f64, f64) {
        (
            (self.beta / (1.0 - self.alpha)).ln(),
            ((1.0 - self.beta) / self.alpha).ln(),
        )
    }

    /// The generalised log-likelihood ratio of H1 against H0 given the pairs played.
    pub fn llr(&self, p: &Pentanomial) -> f64 {
        generalised_llr(
            &PAIR_SCORE,
            &p.frequencies(),
            p.pairs(),
            score_from_elo(self.elo0),
            score_from_elo(self.elo1),
        )
    }

    /// [`Sprt::llr`] on pair scores that are not limited to the pentanomial's five values: the
    /// same generalised (empirical-likelihood) ratio over the scores observed.
    pub fn llr_sample(&self, s: &ScoreSample) -> f64 {
        let (values, f) = s.support();
        generalised_llr(
            &values,
            &f,
            s.pairs(),
            score_from_elo(self.elo0),
            score_from_elo(self.elo1),
        )
    }

    /// The hypothesis accepted, if any.
    pub fn decide(&self, p: &Pentanomial) -> Option<Hypothesis> {
        self.decide_llr(self.llr(p))
    }

    /// The hypothesis accepted on pair scores, if any.
    pub fn decide_sample(&self, s: &ScoreSample) -> Option<Hypothesis> {
        self.decide_llr(self.llr_sample(s))
    }

    fn decide_llr(&self, llr: f64) -> Option<Hypothesis> {
        let (low, high) = self.bounds();
        if llr >= high {
            Some(Hypothesis::H1)
        } else if llr <= low {
            Some(Hypothesis::H0)
        } else {
            None
        }
    }
}

/// What a sequential match concluded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// A is stronger (by at least `elo1`, at the test's error rates).
    AStronger,
    /// B is stronger.
    BStronger,
    /// Neither is stronger by `elo1` (two-sided), or A is not (one-sided).
    NoDifference,
    /// Not a test decision: every pair so far was a perfect mirror, A and B playing the
    /// same fights (see [`crate::runner::MatchOptions::same_after`]).
    Identical,
}

impl Verdict {
    /// Short text.
    pub fn describe(self, a: &str, b: &str) -> String {
        match self {
            Verdict::AStronger => format!("{a} is stronger than {b}"),
            Verdict::BStronger => format!("{b} is stronger than {a}"),
            Verdict::NoDifference => format!("no significant difference between {a} and {b}"),
            Verdict::Identical => format!("{a} and {b} played identical fights"),
        }
    }

    /// Text naming what the test actually established. With the usual bounds
    /// (`elo0` ≥ 0 < `elo1`) a decision means "stronger"; with non-regression bounds
    /// (`elo1` ≤ 0, e.g. [−15, 0]) accepting H1 only means A is not worse by more than
    /// `−elo0`, and the mirror decision that A is not better than B by more than that.
    pub fn describe_for(self, a: &str, b: &str, sprt: &Sprt) -> String {
        if sprt.elo1 > 0.0 {
            return self.describe(a, b);
        }
        let margin = (sprt.elo1 - sprt.elo0).abs();
        match self {
            Verdict::AStronger => format!(
                "{a} is not worse than {b} (A − B ≥ {:+} Elo rather than ≤ {:+})",
                sprt.elo1, sprt.elo0
            ),
            Verdict::BStronger => {
                format!("{a} is not better than {b} by {margin} Elo or more (mirror test)")
            }
            Verdict::NoDifference => format!("undecided between {a} and {b}"),
            Verdict::Identical => self.describe(a, b),
        }
    }
}

/// Parameters of a sequential match.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TestParams {
    /// The test: H0 `elo0` against H1 `elo1` (A − B).
    pub sprt: Sprt,
    /// Also test the mirror hypotheses (−`elo0` against −`elo1`): decides which AI is
    /// stronger instead of only whether A is.
    pub two_sided: bool,
    /// The mirror test when it is not the negation of `sprt` (`None`: H0 −`elo0` against
    /// H1 −`elo1`), for asymmetric bounds: a regression gate tests "better by 5" with `sprt`
    /// (0 against +5) and "worse by 3" with `Sprt { elo0: 0, elo1: -3, .. }` here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirror: Option<Sprt>,
}

impl Default for TestParams {
    fn default() -> Self {
        TestParams {
            sprt: Sprt {
                elo0: 0.0,
                elo1: 20.0,
                alpha: 0.05,
                beta: 0.05,
            },
            two_sided: true,
            mirror: None,
        }
    }
}

/// A sequential test fed pair by pair. Each one-sided test stops the first time it crosses a
/// bound; the match stops when the verdict is known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SequentialTest {
    /// Parameters.
    pub params: TestParams,
    /// Pairs so far (battle royales: each pair rounded to the nearest half point).
    pub counts: Pentanomial,
    /// Exact pair scores when they are not limited to the pentanomial's values (battle
    /// royales): the test then runs on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scores: Option<ScoreSample>,
    /// Decision of the test of A being better (`elo0` vs `elo1`).
    pub upper: Option<Hypothesis>,
    /// Decision of the mirror test (two-sided only).
    pub lower: Option<Hypothesis>,
}

impl SequentialTest {
    /// A test with no pair yet.
    pub fn new(params: TestParams) -> Self {
        SequentialTest {
            params,
            counts: Pentanomial::default(),
            scores: None,
            upper: None,
            lower: None,
        }
    }

    /// A test on pair scores of any value in [0, 1] ([`ScoreSample`]), for battle royales.
    pub fn continuous(params: TestParams) -> Self {
        SequentialTest {
            scores: Some(ScoreSample::default()),
            ..Self::new(params)
        }
    }

    fn decide(&self, sprt: &Sprt) -> Option<Hypothesis> {
        match &self.scores {
            Some(s) => sprt.decide_sample(s),
            None => sprt.decide(&self.counts),
        }
    }

    fn llr_of(&self, sprt: &Sprt) -> f64 {
        match &self.scores {
            Some(s) => sprt.llr_sample(s),
            None => sprt.llr(&self.counts),
        }
    }

    /// Pairs so far.
    pub fn pairs(&self) -> u64 {
        self.counts.pairs()
    }

    fn mirror(&self) -> Sprt {
        self.params.mirror.unwrap_or(Sprt {
            elo0: -self.params.sprt.elo0,
            elo1: -self.params.sprt.elo1,
            ..self.params.sprt
        })
    }

    /// Adds a pair (A's points over it, 0 to 2) and returns the verdict once known.
    pub fn push(&mut self, points: f64) -> Option<Verdict> {
        self.counts.add(points);
        if let Some(s) = &mut self.scores {
            s.add(points / 2.0);
        }
        if self.upper.is_none() {
            self.upper = self.decide(&self.params.sprt);
        }
        if self.params.two_sided && self.lower.is_none() {
            self.lower = self.decide(&self.mirror());
        }
        self.verdict()
    }

    /// The verdict, once known.
    pub fn verdict(&self) -> Option<Verdict> {
        match (self.upper, self.lower, self.params.two_sided) {
            (Some(Hypothesis::H1), _, _) => Some(Verdict::AStronger),
            (_, Some(Hypothesis::H1), true) => Some(Verdict::BStronger),
            (Some(Hypothesis::H0), Some(Hypothesis::H0), true) => Some(Verdict::NoDifference),
            (Some(Hypothesis::H0), _, false) => Some(Verdict::NoDifference),
            _ => None,
        }
    }

    /// Log-likelihood ratios now: (A better test, mirror test when two-sided).
    pub fn llr(&self) -> (f64, Option<f64>) {
        (
            self.llr_of(&self.params.sprt),
            self.params.two_sided.then(|| self.llr_of(&self.mirror())),
        )
    }
}

/// Pairwise results of several players: `points[i][j]` = points of `i` against `j` (a draw is
/// half a point), `games[i][j]` = games between them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Results {
    /// Points of row against column.
    pub points: Vec<Vec<f64>>,
    /// Games between row and column (symmetric).
    pub games: Vec<Vec<f64>>,
}

impl Results {
    /// `n` players, no game.
    pub fn new(n: usize) -> Self {
        Results {
            points: vec![vec![0.0; n]; n],
            games: vec![vec![0.0; n]; n],
        }
    }

    /// Records a game: `i` scored `score` (1, 0.5, 0) against `j`.
    pub fn add(&mut self, i: usize, j: usize, score: f64) {
        self.points[i][j] += score;
        self.points[j][i] += 1.0 - score;
        self.games[i][j] += 1.0;
        self.games[j][i] += 1.0;
    }
}

/// A Bradley–Terry rating.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rating {
    /// Elo scale, relative to the players' mean (0).
    pub elo: f64,
    /// Half-width of the 95 % interval.
    pub error: f64,
}

/// Bradley–Terry ratings (draws as half wins) by the minorisation–maximisation algorithm, with
/// one virtual draw between every pair that played (keeps unbeaten players finite), centred
/// on 0; 95 % intervals from the inverse Fisher information (pairs of games treated as
/// independent games, so slightly optimistic).
pub fn bradley_terry(results: &Results) -> Vec<Rating> {
    let n = results.points.len();
    if n == 0 {
        return Vec::new();
    }
    let mut w = results.points.clone();
    let mut g = results.games.clone();
    for i in 0..n {
        for j in 0..n {
            if i != j && g[i][j] > 0.0 {
                w[i][j] += 0.5;
                g[i][j] += 1.0;
            }
        }
    }
    let mut p = vec![1.0f64; n];
    for _ in 0..10_000 {
        let mut next = p.clone();
        let mut change = 0.0f64;
        for i in 0..n {
            let wins: f64 = w[i].iter().sum();
            let denom: f64 = (0..n)
                .filter(|&j| j != i && g[i][j] > 0.0)
                .map(|j| g[i][j] / (p[i] + p[j]))
                .sum();
            if denom > 0.0 && wins > 0.0 {
                next[i] = wins / denom;
            }
        }
        let mean_log = next.iter().map(|x| x.ln()).sum::<f64>() / n as f64;
        for (x, old) in next.iter_mut().zip(&p) {
            *x /= mean_log.exp();
            change = change.max((x.ln() - old.ln()).abs());
        }
        p = next;
        if change < 1e-10 {
            break;
        }
    }
    // Fisher information of θ = ln p: a weighted graph Laplacian.
    let mut h = vec![vec![0.0f64; n]; n];
    for i in 0..n {
        for j in 0..n {
            if i != j && g[i][j] > 0.0 {
                let pij = p[i] / (p[i] + p[j]);
                let v = results.games[i][j].max(1.0) * pij * (1.0 - pij);
                h[i][j] -= v;
                h[i][i] += v;
            }
        }
    }
    // Pseudo-inverse of the Laplacian: (H + J/n)⁻¹ − J/n (connected comparison graph).
    let inv_n = 1.0 / n as f64;
    for row in &mut h {
        for x in row.iter_mut() {
            *x += inv_n;
        }
    }
    let cov = invert(h);
    let scale = 400.0 / std::f64::consts::LN_10;
    (0..n)
        .map(|i| Rating {
            elo: scale * p[i].ln(),
            error: cov.as_ref().map_or(f64::INFINITY, |c| {
                Z95 * scale * (c[i][i] - inv_n).max(0.0).sqrt()
            }),
        })
        .collect()
}

/// Inverse of a small matrix (Gauss–Jordan with partial pivoting); `None` when singular.
fn invert(mut a: Vec<Vec<f64>>) -> Option<Vec<Vec<f64>>> {
    let n = a.len();
    let mut inv: Vec<Vec<f64>> = (0..n)
        .map(|i| (0..n).map(|j| f64::from(u8::from(i == j))).collect())
        .collect();
    for col in 0..n {
        let pivot = (col..n).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        inv.swap(col, pivot);
        let d = a[col][col];
        for j in 0..n {
            a[col][j] /= d;
            inv[col][j] /= d;
        }
        for r in 0..n {
            if r != col {
                let f = a[r][col];
                if f != 0.0 {
                    for j in 0..n {
                        a[r][j] -= f * a[col][j];
                        inv[r][j] -= f * inv[col][j];
                    }
                }
            }
        }
    }
    Some(inv)
}

/// Mean, median, 95th percentile and maximum of a sample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Sample size.
    pub n: usize,
    /// Mean.
    pub mean: f64,
    /// Median.
    pub p50: f64,
    /// 95th percentile.
    pub p95: f64,
    /// Maximum.
    pub max: f64,
}

impl Summary {
    /// Summarises a sample (empty: all zero).
    pub fn of(values: &[f64]) -> Self {
        if values.is_empty() {
            return Summary::default();
        }
        let mut v = values.to_vec();
        v.sort_by(f64::total_cmp);
        let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
        Summary {
            n: v.len(),
            mean: v.iter().sum::<f64>() / v.len() as f64,
            p50: q(0.5),
            p95: q(0.95),
            max: v[v.len() - 1],
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn verdicts_name_what_non_regression_tests_establish() {
        let usual = Sprt {
            elo0: 0.0,
            elo1: 20.0,
            alpha: 0.05,
            beta: 0.05,
        };
        assert_eq!(
            Verdict::AStronger.describe_for("x", "y", &usual),
            "x is stronger than y"
        );
        let nonreg = Sprt {
            elo0: -15.0,
            elo1: 0.0,
            alpha: 0.05,
            beta: 0.05,
        };
        let text = Verdict::AStronger.describe_for("x", "y", &nonreg);
        assert!(text.starts_with("x is not worse than y"), "{text}");
        assert!(!text.contains("stronger"), "{text}");
    }

    use super::*;

    /// A deterministic generator for the simulations.
    struct Rng(u64);
    impl Rng {
        fn unit(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        /// Points of a player with expected score `s` and draw rate `d` in one game.
        fn game(&mut self, s: f64, d: f64) -> f64 {
            let u = self.unit();
            let win = s - d / 2.0;
            if u < win {
                1.0
            } else if u < win + d {
                0.5
            } else {
                0.0
            }
        }
    }

    #[test]
    fn elo_and_score_are_inverse() {
        for e in [-400.0, -35.0, 0.0, 12.5, 200.0] {
            assert!((elo_from_score(score_from_elo(e)) - e).abs() < 1e-9);
        }
        assert!((score_from_elo(0.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn mle_respects_the_mean() {
        let f = Pentanomial([3, 10, 40, 12, 5]).frequencies();
        for s in [0.3, 0.5, 0.62] {
            let p = mle_with_mean(&PAIR_SCORE, &f, s);
            let mean: f64 = p.iter().zip(PAIR_SCORE).map(|(p, a)| p * a).sum();
            assert!((mean - s).abs() < 1e-9, "{s}: {mean}");
            assert!((p.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        }
    }

    #[test]
    fn llr_is_bounded_for_few_pairs() {
        let sprt = TestParams::default().sprt;
        let mut p = Pentanomial::default();
        p.add(2.0);
        assert!(sprt.llr(&p) < 0.2, "{}", sprt.llr(&p));
        assert_eq!(sprt.decide(&p), None);
    }

    fn simulate(elo: f64, params: TestParams, seed: u64) -> (Option<Verdict>, u64) {
        let mut rng = Rng(seed);
        let s = score_from_elo(elo);
        let mut t = SequentialTest::new(params);
        for _ in 0..200_000 {
            let points = rng.game(s, 0.2) + rng.game(s, 0.2);
            if let Some(v) = t.push(points) {
                return (Some(v), t.counts.pairs());
            }
        }
        (None, t.counts.pairs())
    }

    #[test]
    fn sequential_test_finds_the_stronger_side() {
        let params = TestParams::default();
        let mut decided = [0usize; 3];
        for seed in 0..40 {
            for (k, elo) in [80.0, -80.0, 0.0].into_iter().enumerate() {
                let (v, _) = simulate(elo, params, seed * 3 + k as u64 + 1);
                let expected = [
                    Verdict::AStronger,
                    Verdict::BStronger,
                    Verdict::NoDifference,
                ][k];
                if v == Some(expected) {
                    decided[k] += 1;
                }
            }
        }
        // α = β = 5 %: allow a few wrong calls out of 40.
        assert!(decided.iter().all(|&n| n >= 34), "{decided:?}");
    }

    #[test]
    fn sample_llr_agrees_with_the_pentanomial() {
        let sprt = TestParams::default().sprt;
        // Every outcome observed: the two regularisations coincide.
        let p = Pentanomial([30, 120, 400, 140, 40]);
        let s = ScoreSample::from(&p);
        assert_eq!(s.pairs(), p.pairs());
        assert_eq!(s.binned(), p);
        assert!((sprt.llr(&p) - sprt.llr_sample(&s)).abs() < 1e-9);
        assert!((s.estimate().score - p.estimate().score).abs() < 1e-12);
        assert!((s.estimate().elo - p.estimate().elo).abs() < 1e-9);
    }

    /// A battle-royale-like pair score: A's mean share of won couples, noisy around `s`.
    fn royale_pair(rng: &mut Rng, s: f64) -> f64 {
        let mut points = 0.0;
        for _ in 0..2 {
            let won = (0..25).filter(|_| rng.unit() < s).count();
            points += won as f64 / 25.0;
        }
        points
    }

    #[test]
    fn continuous_test_finds_the_stronger_side() {
        let params = TestParams::default();
        let mut right = 0;
        for seed in 0..30u64 {
            for (elo, expected) in [
                (60.0, Verdict::AStronger),
                (-60.0, Verdict::BStronger),
                (0.0, Verdict::NoDifference),
            ] {
                let mut rng = Rng(seed * 7 + 3);
                let s = score_from_elo(elo);
                let mut t = SequentialTest::continuous(params);
                let v = (0..100_000).find_map(|_| t.push(royale_pair(&mut rng, s)));
                if v == Some(expected) {
                    right += 1;
                }
            }
        }
        assert!(right >= 84, "{right} of 90");
    }

    #[test]
    fn identical_ais_are_quickly_neutral() {
        // An AI against itself: every pair scores exactly ½ (the rotation).
        let mut t = SequentialTest::continuous(TestParams::default());
        let v = (0..10_000).find_map(|_| t.push(1.0));
        assert_eq!(v, Some(Verdict::NoDifference));
        assert!(t.pairs() < 100, "{}", t.pairs());
        assert!((t.scores.as_ref().unwrap().estimate().score - 0.5).abs() < 1e-12);
    }

    #[test]
    fn big_differences_stop_early() {
        let (v, pairs) = simulate(300.0, TestParams::default(), 7);
        assert_eq!(v, Some(Verdict::AStronger));
        assert!(pairs < 60, "{pairs} pairs");
    }

    #[test]
    fn estimate_covers_the_truth() {
        let mut rng = Rng(42);
        let s = score_from_elo(50.0);
        let mut p = Pentanomial::default();
        for _ in 0..4000 {
            p.add(rng.game(s, 0.1) + rng.game(s, 0.1));
        }
        let e = p.estimate();
        assert!(e.elo_low < 50.0 && 50.0 < e.elo_high, "{e:?}");
        assert!(e.elo_error() < 15.0);
    }

    #[test]
    fn bradley_terry_orders_players() {
        let elos = [200.0, 0.0, -150.0, 50.0];
        let mut rng = Rng(9);
        let mut r = Results::new(4);
        for i in 0..4 {
            for j in (i + 1)..4 {
                let s = score_from_elo(elos[i] - elos[j]);
                for _ in 0..600 {
                    r.add(i, j, rng.game(s, 0.1));
                }
            }
        }
        let ratings = bradley_terry(&r);
        let mean = elos.iter().sum::<f64>() / 4.0;
        for (rating, truth) in ratings.iter().zip(elos) {
            assert!(
                (rating.elo - (truth - mean)).abs() < 3.0 * rating.error.max(10.0),
                "{rating:?} vs {}",
                truth - mean
            );
            assert!(rating.error.is_finite() && rating.error > 0.0);
        }
        assert!(ratings[0].elo > ratings[3].elo && ratings[3].elo > ratings[1].elo);
    }

    #[test]
    fn summary_quantiles() {
        let s = Summary::of(&[5.0, 1.0, 3.0, 2.0, 4.0]);
        assert_eq!((s.n, s.p50, s.max), (5, 3.0, 5.0));
        assert!((s.mean - 3.0).abs() < 1e-12);
    }
}
