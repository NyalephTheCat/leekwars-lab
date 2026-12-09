//! Simultaneous perturbation stochastic approximation (Spall), maximising a noisy score over
//! `[0, 1]^n`.
//!
//! Iteration `k` draws a random sign vector `Δ`, evaluates `θ + c_k Δ` and `θ − c_k Δ` on the
//! same fights (common seeds: the noise they share cancels in the difference), and steps
//! along the estimated gradient `ĝ_i = (f⁺ − f⁻) / (u⁺_i − u⁻_i)` — `u±` being the points as
//! actually played (clipped to the box and quantized; a coordinate whose two values coincide
//! gets no gradient). Gains follow Spall's schedule `a_k = a / (A + k + 1)^α`,
//! `c_k = c / (k + 1)^γ` with α = 0.602, γ = 0.101. Each step is clamped to `max_step` per
//! coordinate (a lucky noisy difference cannot throw θ across the box), and the result is the
//! Polyak–Ruppert average of the iterates over the second half of the run, which has a much
//! smaller variance than the last iterate under noise.

use serde::{Deserialize, Serialize};

use crate::rng::Rng;

/// Hyper-parameters (`docs/tuning.md`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpsaConfig {
    /// Iterations planned (sets `A` and the averaging window).
    pub iterations: u32,
    /// First-iteration step for a score difference `f⁺ − f⁻` of 0.1, in units of the range.
    pub lr: f64,
    /// Initial perturbation, in units of the range.
    pub c: f64,
    /// Exponent of the step decay.
    pub alpha: f64,
    /// Exponent of the perturbation decay.
    pub gamma: f64,
    /// Stability constant `A`, as a fraction of the iterations.
    pub stability: f64,
    /// Largest move of one coordinate in one iteration.
    pub max_step: f64,
}

impl Default for SpsaConfig {
    fn default() -> Self {
        SpsaConfig {
            iterations: 50,
            lr: 0.05,
            c: 0.1,
            alpha: 0.602,
            gamma: 0.101,
            stability: 0.1,
            max_step: 0.1,
        }
    }
}

impl SpsaConfig {
    fn big_a(&self) -> f64 {
        (self.stability * f64::from(self.iterations)).max(1.0)
    }

    /// `a`: the step gain giving a first step of `lr` for `f⁺ − f⁻ = 0.1`.
    pub fn a(&self) -> f64 {
        self.lr * 2.0 * self.c / 0.1 * (self.big_a() + 1.0).powf(self.alpha)
    }

    /// `a_k`.
    pub fn a_k(&self, k: u32) -> f64 {
        self.a() / (self.big_a() + f64::from(k) + 1.0).powf(self.alpha)
    }

    /// `c_k`.
    pub fn c_k(&self, k: u32) -> f64 {
        self.c / (f64::from(k) + 1.0).powf(self.gamma)
    }

    /// First iteration of the averaging window.
    pub fn average_from(&self) -> u32 {
        self.iterations / 2
    }
}

/// The optimiser's state between iterations (stored in the ledger after each one).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpsaState {
    /// Iterations done.
    pub k: u32,
    /// Current point.
    pub theta: Vec<f64>,
    /// Sum of the iterates in the averaging window.
    pub sum: Vec<f64>,
    /// Iterates summed.
    pub summed: u32,
}

/// The two points of an iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpsaAsk {
    /// `θ + c_k Δ`, clipped.
    pub plus: Vec<f64>,
    /// `θ − c_k Δ`, clipped.
    pub minus: Vec<f64>,
    /// `Δ`.
    pub delta: Vec<f64>,
    /// `c_k`.
    pub c_k: f64,
}

/// What an iteration did.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpsaStep {
    /// Score of `θ⁺`.
    pub f_plus: f64,
    /// Score of `θ⁻`.
    pub f_minus: f64,
    /// Gradient estimate.
    pub gradient: Vec<f64>,
    /// `a_k`.
    pub a_k: f64,
    /// `c_k`.
    pub c_k: f64,
    /// θ after the step.
    pub theta: Vec<f64>,
}

impl SpsaState {
    /// The state before the first iteration.
    pub fn new(theta: Vec<f64>) -> Self {
        let n = theta.len();
        SpsaState {
            k: 0,
            theta,
            sum: vec![0.0; n],
            summed: 0,
        }
    }

    /// The points to evaluate at iteration `self.k` (deterministic given `seed`).
    pub fn ask(&self, config: &SpsaConfig, seed: u64) -> SpsaAsk {
        let mut rng = Rng::for_iteration(seed, self.k, 1);
        let c_k = config.c_k(self.k);
        let delta: Vec<f64> = self.theta.iter().map(|_| rng.sign()).collect();
        let at = |s: f64| -> Vec<f64> {
            self.theta
                .iter()
                .zip(&delta)
                .map(|(t, d)| (t + s * c_k * d).clamp(0.0, 1.0))
                .collect()
        };
        SpsaAsk {
            plus: at(1.0),
            minus: at(-1.0),
            delta,
            c_k,
        }
    }

    /// Steps with the scores of the points as played (`plus` / `minus` quantized).
    pub fn tell(
        &mut self,
        config: &SpsaConfig,
        plus: &[f64],
        minus: &[f64],
        f_plus: f64,
        f_minus: f64,
    ) -> SpsaStep {
        let a_k = config.a_k(self.k);
        let gradient: Vec<f64> = plus
            .iter()
            .zip(minus)
            .map(|(p, m)| {
                let du = p - m;
                if du.abs() < 1e-12 {
                    0.0
                } else {
                    (f_plus - f_minus) / du
                }
            })
            .collect();
        for (t, g) in self.theta.iter_mut().zip(&gradient) {
            let step = (a_k * g).clamp(-config.max_step, config.max_step);
            *t = (*t + step).clamp(0.0, 1.0);
        }
        if self.k >= config.average_from() {
            for (s, t) in self.sum.iter_mut().zip(&self.theta) {
                *s += t;
            }
            self.summed += 1;
        }
        let c_k = config.c_k(self.k);
        self.k += 1;
        SpsaStep {
            f_plus,
            f_minus,
            gradient,
            a_k,
            c_k,
            theta: self.theta.clone(),
        }
    }

    /// The result: the average of the iterates in the window, or θ before it is reached.
    pub fn result(&self) -> Vec<f64> {
        if self.summed == 0 {
            return self.theta.clone();
        }
        self.sum
            .iter()
            .map(|s| s / f64::from(self.summed))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A noisy concave score with its optimum at `opt`, like a win rate: 0.5 at the optimum
    /// against itself, logistic in the squared distance, plus Gaussian noise shared by the
    /// two points of an iteration (common seeds) and independent noise.
    fn score(x: &[f64], opt: &[f64], noise: f64, rng: &mut Rng) -> f64 {
        let d2: f64 = x.iter().zip(opt).map(|(a, b)| (a - b).powi(2)).sum();
        1.0 / (1.0 + (4.0 * d2).exp()) * 2.0 + noise * rng.normal()
    }

    fn run(seed: u64, iterations: u32, noise: f64, start: Vec<f64>, opt: &[f64]) -> Vec<f64> {
        let config = SpsaConfig {
            iterations,
            ..SpsaConfig::default()
        };
        let mut s = SpsaState::new(start);
        let mut noise_rng = Rng::for_iteration(seed, 0, 99);
        for _ in 0..iterations {
            let ask = s.ask(&config, seed);
            let common = noise * noise_rng.normal();
            let fp = score(&ask.plus, opt, noise, &mut noise_rng) + common;
            let fm = score(&ask.minus, opt, noise, &mut noise_rng) + common;
            s.tell(&config, &ask.plus, &ask.minus, fp, fm);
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
        let opt = [0.8, 0.2, 0.6, 0.35];
        let start = vec![0.2, 0.7, 0.5, 0.5];
        let r = run(1, 200, 0.0, start.clone(), &opt);
        assert!(dist(&r, &opt) < 0.05, "{r:?}");
    }

    #[test]
    fn improves_under_win_rate_noise() {
        // Noise of a 64-fight score (σ ≈ 0.06) on each point.
        let opt = [0.8, 0.2, 0.6];
        let start = vec![0.1, 0.9, 0.5];
        let d0 = dist(&start, &opt);
        let mut better = 0;
        for seed in 1..=10 {
            let r = run(seed, 150, 0.06, start.clone(), &opt);
            if dist(&r, &opt) < d0 / 2.0 {
                better += 1;
            }
        }
        assert!(better >= 9, "{better}/10 runs halved the distance");
    }

    #[test]
    fn deterministic_and_bounded() {
        let opt = [1.5, -0.5];
        let a = run(3, 60, 0.1, vec![0.5, 0.5], &opt);
        let b = run(3, 60, 0.1, vec![0.5, 0.5], &opt);
        assert_eq!(a, b);
        assert!(a.iter().all(|x| (0.0..=1.0).contains(x)));
        assert!(a[0] > 0.9 && a[1] < 0.1, "{a:?}");
    }

    #[test]
    fn quantized_coordinates_without_difference_do_not_move() {
        let config = SpsaConfig::default();
        let mut s = SpsaState::new(vec![0.5, 0.5]);
        let step = s.tell(&config, &[0.6, 0.5], &[0.4, 0.5], 0.7, 0.3);
        assert_eq!(step.gradient[1], 0.0);
        assert!(step.gradient[0] > 0.0);
        assert_eq!(s.theta[1], 0.5);
        assert!(s.theta[0] > 0.5 && s.theta[0] <= 0.5 + config.max_step);
    }
}
