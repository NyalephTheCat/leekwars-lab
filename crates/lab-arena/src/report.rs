//! Scorecards and win-rate matrices, computed from stored fights.

use std::collections::BTreeMap;

use lab_ledger::StoredFight;
use serde::{Deserialize, Serialize};

use crate::stats::{Estimate, Pentanomial, Rating, Results, ScoreSample, Summary, bradley_terry};

/// One line of a scorecard: the AI against one opponent on one suite, or against every
/// opponent of a fight type (`opponent` = `all`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScorecardRow {
    /// Fight type.
    pub fight_type: String,
    /// Suite name (`*` on fight-type totals).
    pub suite: String,
    /// Opponent label (`all` on fight-type totals).
    pub opponent: String,
    /// Fights.
    pub fights: u64,
    /// Wins.
    pub wins: u64,
    /// Draws.
    pub draws: u64,
    /// Losses.
    pub losses: u64,
    /// Score and Elo difference over complete pairs.
    pub estimate: Estimate,
    /// Mean turns per fight.
    pub avg_turns: f64,
    /// The AI's operations per AI run, per fight (mean over its leeks' turns).
    pub ops_per_turn: Summary,
    /// The AI's most expensive single run.
    pub max_run_ops: i64,
    /// The opponent's mean operations per AI run.
    pub opponent_ops_per_turn: f64,
    /// System errors of the AI's leeks.
    pub errors: u64,
    /// Battle royales: mean finishing rank of the AI's leeks (1 = best).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mean_rank: Option<f64>,
}

/// A scorecard: how an AI does per fight type and opponent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Scorecard {
    /// The AI.
    pub ai: String,
    /// Its bundle hash.
    pub ai_hash: String,
    /// Data versions of the fights read (one unless mixing was allowed).
    pub data_versions: Vec<String>,
    /// Engine versions of the fights read.
    pub engine_versions: Vec<String>,
    /// Per suite and opponent.
    pub rows: Vec<ScorecardRow>,
    /// Per fight type, every opponent together.
    pub totals: Vec<ScorecardRow>,
}

#[derive(Default)]
struct Acc {
    fights: u64,
    wins: u64,
    draws: u64,
    losses: u64,
    turns: u64,
    ops_per_turn: Vec<f64>,
    max_run_ops: i64,
    opp_ops: i64,
    opp_runs: i64,
    errors: u64,
    pairs: BTreeMap<(i64, i32), (f64, u8)>,
    /// Battle royales: fights seen, rank sum and leeks of the AI.
    royale: Option<(u64, u64)>,
}

impl Acc {
    fn add(&mut self, f: &StoredFight, side: usize, points: f64) {
        let r = &f.fight;
        let other = 1 - side;
        self.fights += 1;
        match crate::runner::outcome(points) {
            std::cmp::Ordering::Greater => self.wins += 1,
            std::cmp::Ordering::Less => self.losses += 1,
            std::cmp::Ordering::Equal => self.draws += 1,
        }
        if r.ranks.is_some() {
            let ranks = r.side_ranks(side);
            let acc = self.royale.get_or_insert((0, 0));
            acc.0 += ranks.iter().map(|&x| x.max(0) as u64).sum::<u64>();
            acc.1 += ranks.len() as u64;
        }
        self.turns += r.turns.max(0) as u64;
        if r.runs[side] > 0 {
            self.ops_per_turn
                .push(r.ops[side] as f64 / f64::from(r.runs[side]));
        }
        self.max_run_ops = self.max_run_ops.max(r.max_ops[side]);
        self.opp_ops += r.ops[other];
        self.opp_runs += i64::from(r.runs[other]);
        self.errors += r.errors[side].max(0) as u64;
        let pair = self.pairs.entry((f.match_id, r.pair_index)).or_default();
        pair.0 += points;
        pair.1 += 1;
    }

    fn row(&self, fight_type: &str, suite: &str, opponent: &str) -> ScorecardRow {
        let complete = self
            .pairs
            .values()
            .filter(|(_, n)| *n == 2)
            .map(|(p, _)| *p);
        let estimate = if self.royale.is_some() {
            let mut scores = ScoreSample::default();
            complete.for_each(|p| scores.add(p / 2.0));
            scores.estimate()
        } else {
            let mut penta = Pentanomial::default();
            complete.for_each(|p| penta.add(p));
            penta.estimate()
        };
        ScorecardRow {
            fight_type: fight_type.to_owned(),
            suite: suite.to_owned(),
            opponent: opponent.to_owned(),
            fights: self.fights,
            wins: self.wins,
            draws: self.draws,
            losses: self.losses,
            estimate,
            avg_turns: if self.fights == 0 {
                0.0
            } else {
                self.turns as f64 / self.fights as f64
            },
            ops_per_turn: Summary::of(&self.ops_per_turn),
            max_run_ops: self.max_run_ops,
            opponent_ops_per_turn: if self.opp_runs == 0 {
                0.0
            } else {
                self.opp_ops as f64 / self.opp_runs as f64
            },
            errors: self.errors,
            mean_rank: self
                .royale
                .map(|(sum, n)| if n == 0 { 0.0 } else { sum as f64 / n as f64 }),
        }
    }
}

/// Points of the AI on `side` (0 or 1) of a fight (battle royales: its score from the ranks).
fn points(f: &StoredFight, side: usize) -> f64 {
    f.fight.side_points(side)
}

/// The scorecard of AI `ai` from its fights. `suites`: suite id → name; `labels`: AI id →
/// label. Fights of the AI against itself are skipped.
pub fn scorecard(
    ai: (i64, &str, &str),
    fights: &[StoredFight],
    suites: &BTreeMap<i32, String>,
    labels: &BTreeMap<i64, String>,
) -> Scorecard {
    let (id, name, hash) = ai;
    let mut groups: BTreeMap<(String, String, String), Acc> = BTreeMap::new();
    let mut totals: BTreeMap<String, Acc> = BTreeMap::new();
    let mut data = Vec::new();
    let mut engine = Vec::new();
    for f in fights {
        let r = &f.fight;
        if r.ai_side1 == r.ai_side2 {
            continue;
        }
        let Some(side) = r.side_of(id) else { continue };
        let opponent = if side == 0 { r.ai_side2 } else { r.ai_side1 };
        let p = points(f, side);
        let suite = suites
            .get(&f.suite_id)
            .cloned()
            .unwrap_or_else(|| format!("#{}", f.suite_id));
        let opp = labels
            .get(&opponent)
            .cloned()
            .unwrap_or_else(|| format!("#{opponent}"));
        groups
            .entry((r.fight_type.clone(), suite, opp))
            .or_default()
            .add(f, side, p);
        totals
            .entry(r.fight_type.clone())
            .or_default()
            .add(f, side, p);
        if !data.contains(&f.data_version) {
            data.push(f.data_version.clone());
        }
        if !engine.contains(&f.engine_version) {
            engine.push(f.engine_version.clone());
        }
    }
    Scorecard {
        ai: name.to_owned(),
        ai_hash: hash.to_owned(),
        data_versions: data,
        engine_versions: engine,
        rows: groups
            .iter()
            .map(|((t, s, o), acc)| acc.row(t, s, o))
            .collect(),
        totals: totals
            .iter()
            .map(|(t, acc)| acc.row(t, "*", "all"))
            .collect(),
    }
}

/// A round robin's results.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Matrix {
    /// The AIs, in order.
    pub ais: Vec<String>,
    /// `score[i][j]`: score of `i` against `j` (`None`: no fight).
    pub score: Vec<Vec<Option<f64>>>,
    /// Fights between `i` and `j`.
    pub fights: Vec<Vec<u64>>,
    /// Bradley–Terry ratings (Elo scale, mean 0).
    pub ratings: Vec<Rating>,
}

/// The win-rate matrix and ratings of `ais` (id, label) from fights among them.
pub fn matrix(ais: &[(i64, String)], fights: &[StoredFight]) -> Matrix {
    let n = ais.len();
    let index = |id: i64| ais.iter().position(|(a, _)| *a == id);
    let mut results = Results::new(n);
    for f in fights {
        let r = &f.fight;
        let (Some(i), Some(j)) = (index(r.ai_side1), index(r.ai_side2)) else {
            continue;
        };
        if i != j {
            results.add(i, j, points(f, 0));
        }
    }
    let score = (0..n)
        .map(|i| {
            (0..n)
                .map(|j| {
                    let g = results.games[i][j];
                    (g > 0.0).then(|| results.points[i][j] / g)
                })
                .collect()
        })
        .collect();
    let fights = results
        .games
        .iter()
        .map(|row| row.iter().map(|&g| g as u64).collect())
        .collect();
    Matrix {
        ais: ais.iter().map(|(_, l)| l.clone()).collect(),
        score,
        fights,
        ratings: bradley_terry(&results),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lab_ledger::FightRow;

    fn fight(m: i64, pair: i32, s1: i64, s2: i64, winner: i16) -> StoredFight {
        StoredFight {
            match_id: m,
            suite_id: 1,
            data_version: "d".into(),
            engine_version: "e".into(),
            fight: FightRow {
                pair_index: pair,
                swapped: false,
                seed: 1,
                fight_type: "solo".into(),
                ai_side1: s1,
                ai_side2: s2,
                winner,
                turns: 10,
                ops: [1000, 500],
                runs: [10, 10],
                max_ops: [200, 100],
                errors: [0, 0],
                duration_us: 10,
                ranks: None,
                chests: None,
            },
        }
    }

    #[test]
    fn scorecard_counts_from_the_ai_side() {
        let fights = [
            fight(1, 0, 1, 2, 1),
            fight(1, 0, 2, 1, 1),
            fight(1, 1, 1, 2, 0),
            fight(1, 1, 2, 1, 2),
        ];
        let suites = BTreeMap::from([(1, "duel".to_owned())]);
        let labels = BTreeMap::from([(1, "a".to_owned()), (2, "b".to_owned())]);
        let card = scorecard((1, "a", "h"), &fights, &suites, &labels);
        let row = &card.rows[0];
        assert_eq!((row.wins, row.draws, row.losses), (2, 1, 1));
        assert_eq!(row.estimate.pairs, 2);
        assert!((row.estimate.score - 0.625).abs() < 1e-12);
        // Side 1 runs 100 ops/turn, side 2 50: the AI played both.
        assert!((row.ops_per_turn.mean - 75.0).abs() < 1e-9);
        assert_eq!(card.totals[0].opponent, "all");
    }

    #[test]
    fn matrix_is_antisymmetric() {
        let fights = [
            fight(1, 0, 1, 2, 1),
            fight(1, 0, 2, 1, 2),
            fight(2, 0, 1, 3, 0),
            fight(2, 0, 3, 1, 1),
            fight(3, 0, 2, 3, 1),
            fight(3, 0, 3, 2, 2),
        ];
        let ais = [
            (1, "a".to_owned()),
            (2, "b".to_owned()),
            (3, "c".to_owned()),
        ];
        let m = matrix(&ais, &fights);
        assert_eq!(m.score[0][1], Some(1.0));
        assert_eq!(m.score[1][0], Some(0.0));
        assert_eq!(m.score[0][2], Some(0.25));
        assert_eq!(m.fights[0][1], 2);
        assert!(m.ratings[0].elo > m.ratings[1].elo);
    }
}
