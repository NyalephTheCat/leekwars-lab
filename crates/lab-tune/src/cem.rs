//! The cross-entropy method, maximising a noisy score over `[0, 1]^n`.
//!
//! Iteration `k` samples a population from a diagonal Gaussian `N(μ, σ²)` (clipped to the
//! box; candidate 0 is `μ` itself, a reference for the trajectory), plays every candidate on
//! the same fights (common seeds), keeps the elite (the best `⌈ρ·P⌉`, ties by index) and
//! moves towards it: `μ ← (1 − β) μ + β · mean(elite)`, `σ ← (1 − β) σ + β · sd(elite)`,
//! with a floor `σ_min` so that noise cannot collapse the search too early. The result is
//! the final `μ`.

use serde::{Deserialize, Serialize};

use crate::rng::Rng;

/// Hyper-parameters (`docs/tuning.md`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct CemConfig {
    /// Candidates per iteration (μ included).
    pub population: u32,
    /// Fraction kept as the elite.
    pub elite: f64,
    /// Weight `β` of the elite in the update.
    pub smoothing: f64,
    /// Initial standard deviation, in units of the range.
    pub sigma0: f64,
    /// Smallest standard deviation.
    pub sigma_min: f64,
}

impl CemConfig {
    /// The defaults for `n` parameters: population `max(8, 4 + ⌊3 ln n⌋)` (the CMA-ES rule
    /// with a floor), elite 30 %, β = 0.7, σ₀ = 0.25, σ_min = 0.02.
    pub fn for_dimension(n: usize) -> Self {
        let pop = 4 + (3.0 * (n.max(1) as f64).ln()).floor() as u32;
        CemConfig {
            population: pop.max(8),
            elite: 0.3,
            smoothing: 0.7,
            sigma0: 0.25,
            sigma_min: 0.02,
        }
    }

    /// Elite size.
    pub fn elite_count(&self) -> usize {
        ((self.elite * f64::from(self.population)).ceil() as usize)
            .clamp(1, self.population as usize)
    }
}

/// The optimiser's state between iterations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CemState {
    /// Iterations done.
    pub k: u32,
    /// Mean.
    pub mean: Vec<f64>,
    /// Standard deviations.
    pub sigma: Vec<f64>,
}

/// What an iteration did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CemStep {
    /// Scores of the candidates.
    pub scores: Vec<f64>,
    /// Indices of the elite, best first.
    pub elite: Vec<usize>,
    /// Mean after the update.
    pub mean: Vec<f64>,
    /// Standard deviations after the update.
    pub sigma: Vec<f64>,
}

impl CemState {
    /// The state before the first iteration.
    pub fn new(mean: Vec<f64>, config: &CemConfig) -> Self {
        let sigma = vec![config.sigma0; mean.len()];
        CemState { k: 0, mean, sigma }
    }

    /// The candidates of iteration `self.k`: `μ`, then samples (deterministic given `seed`).
    pub fn ask(&self, config: &CemConfig, seed: u64) -> Vec<Vec<f64>> {
        let mut rng = Rng::for_iteration(seed, self.k, 2);
        let mut out = vec![self.mean.clone()];
        for _ in 1..config.population.max(2) {
            out.push(
                self.mean
                    .iter()
                    .zip(&self.sigma)
                    .map(|(m, s)| (m + s * rng.normal()).clamp(0.0, 1.0))
                    .collect(),
            );
        }
        out
    }

    /// Updates with the scores of the candidates as played (quantized points).
    pub fn tell(&mut self, config: &CemConfig, points: &[Vec<f64>], scores: &[f64]) -> CemStep {
        let mut order: Vec<usize> = (0..points.len()).collect();
        order.sort_by(|&i, &j| scores[j].total_cmp(&scores[i]).then(i.cmp(&j)));
        let elite: Vec<usize> = order[..config.elite_count().min(points.len())].to_vec();
        let n = elite.len() as f64;
        let beta = config.smoothing;
        let dims = self.mean.iter_mut().zip(self.sigma.iter_mut()).enumerate();
        for (d, (mean, sigma)) in dims {
            let m = elite.iter().map(|&i| points[i][d]).sum::<f64>() / n;
            let v = elite
                .iter()
                .map(|&i| (points[i][d] - m).powi(2))
                .sum::<f64>()
                / n;
            *mean = ((1.0 - beta) * *mean + beta * m).clamp(0.0, 1.0);
            *sigma = ((1.0 - beta) * *sigma + beta * v.sqrt()).max(config.sigma_min);
        }
        self.k += 1;
        CemStep {
            scores: scores.to_vec(),
            elite,
            mean: self.mean.clone(),
            sigma: self.sigma.clone(),
        }
    }

    /// The result: the mean.
    pub fn result(&self) -> Vec<f64> {
        self.mean.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(x: &[f64], opt: &[f64]) -> f64 {
        let d2: f64 = x.iter().zip(opt).map(|(a, b)| (a - b).powi(2)).sum();
        1.0 / (1.0 + (4.0 * d2).exp()) * 2.0
    }

    fn run(seed: u64, iterations: u32, noise: f64, opt: &[f64]) -> Vec<f64> {
        let config = CemConfig::for_dimension(opt.len());
        let mut s = CemState::new(vec![0.5; opt.len()], &config);
        let mut noise_rng = Rng::for_iteration(seed, 0, 77);
        for _ in 0..iterations {
            let pts = s.ask(&config, seed);
            let common = noise * noise_rng.normal();
            let scores: Vec<f64> = pts
                .iter()
                .map(|p| score(p, opt) + common + noise * noise_rng.normal())
                .collect();
            s.tell(&config, &pts, &scores);
        }
        s.result()
    }

    fn dist(a: &[f64], b: &[f64]) -> f64 {
        a.iter()
            .zip(b)
            .map(|(x, y)| (x - y).powi(2))
            .sum::<f64>()
            .sqrt()
    }

    #[test]
    fn converges_without_noise() {
        let opt = [0.85, 0.15, 0.6];
        let r = run(1, 40, 0.0, &opt);
        assert!(dist(&r, &opt) < 0.05, "{r:?}");
    }

    #[test]
    fn improves_under_noise() {
        let opt = [0.9, 0.1, 0.7];
        let d0 = dist(&[0.5; 3], &opt);
        let mut better = 0;
        for seed in 1..=10 {
            if dist(&run(seed, 40, 0.06, &opt), &opt) < d0 / 2.0 {
                better += 1;
            }
        }
        assert!(better >= 9, "{better}/10");
    }

    #[test]
    fn deterministic_population() {
        let config = CemConfig::for_dimension(5);
        assert_eq!(config.population, 8);
        assert_eq!(config.elite_count(), 3);
        let s = CemState::new(vec![0.5; 5], &config);
        let a = s.ask(&config, 9);
        assert_eq!(a, s.ask(&config, 9));
        assert_eq!(a.len(), 8);
        assert_eq!(a[0], vec![0.5; 5]);
        assert_ne!(a, s.ask(&config, 10));
        assert!(a.iter().flatten().all(|x| (0.0..=1.0).contains(x)));
    }
}
