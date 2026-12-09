//! Native AI specifications: `name[:key=value,…]`, e.g. `beam:width=8`, `mcts:iters=2000`.

use std::collections::BTreeMap;
use std::fmt;

/// Why a specification is invalid.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("native AI `{spec}`: {reason}")]
pub struct SpecError {
    /// The specification as given.
    pub spec: String,
    /// What is wrong.
    pub reason: String,
}

/// The native AIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Scripted rusher: no search (the opponent model of the searches).
    Rush,
    /// Greedy: the best immediate damage or heal, one action at a time.
    Greedy,
    /// Beam search over the turn's action sequences.
    Beam,
    /// Monte-Carlo search over turn plans, with rollouts across turns.
    Mcts,
}

impl Kind {
    /// Every kind.
    pub const ALL: [Kind; 4] = [Kind::Rush, Kind::Greedy, Kind::Beam, Kind::Mcts];

    /// Its name in specifications.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Rush => "rush",
            Kind::Greedy => "greedy",
            Kind::Beam => "beam",
            Kind::Mcts => "mcts",
        }
    }

    /// Parameters with their defaults and meaning.
    pub fn params(self) -> &'static [(&'static str, i64, &'static str)] {
        const SEED: (&str, i64, &str) = ("seed", 0, "seed of the search's random draws");
        const DANGER: (&str, i64, &str) = (
            "danger",
            60,
            "weight (percent) of the enemies' damage potential against us",
        );
        const THREAT: (&str, i64, &str) = (
            "threat",
            30,
            "weight (percent) of our damage potential against the enemies",
        );
        match self {
            Kind::Rush => &[SEED],
            Kind::Greedy => &[SEED, DANGER, THREAT],
            Kind::Beam => &[
                SEED,
                ("width", 8, "states kept per depth"),
                ("depth", 12, "actions per turn at most"),
                ("nodes", 20_000, "states evaluated per decision at most"),
                (
                    "ms",
                    0,
                    "time cap per decision in ms (0: none; non-zero breaks determinism)",
                ),
                DANGER,
                THREAT,
            ],
            Kind::Mcts => &[
                SEED,
                ("iters", 2000, "rollouts per turn"),
                ("plans", 6, "candidate turn plans (from a beam search)"),
                ("width", 6, "beam width of the plan search"),
                (
                    "nodes",
                    12_000,
                    "states evaluated by the plan search at most",
                ),
                ("horizon", 2, "rounds simulated after our turn"),
                ("explore", 50, "UCB exploration constant (percent)"),
                (
                    "ms",
                    0,
                    "time cap per turn in ms (0: none; non-zero breaks determinism)",
                ),
                DANGER,
                THREAT,
            ],
        }
    }
}

/// A native AI and its parameters (every parameter explicit).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Spec {
    /// Which AI.
    pub kind: Kind,
    /// Parameters by name.
    pub params: BTreeMap<String, i64>,
}

impl Spec {
    /// Parses `name[:key=value,…]` (missing parameters take their defaults).
    pub fn parse(text: &str) -> Result<Spec, SpecError> {
        let err = |reason: String| SpecError {
            spec: text.to_owned(),
            reason,
        };
        let text = text.trim();
        let (name, rest) = text.split_once(':').unwrap_or((text, ""));
        let kind = Kind::ALL
            .into_iter()
            .find(|k| k.name() == name)
            .ok_or_else(|| {
                err(format!(
                    "unknown AI `{name}` (one of: {})",
                    Kind::ALL.map(Kind::name).join(", ")
                ))
            })?;
        let mut params: BTreeMap<String, i64> = kind
            .params()
            .iter()
            .map(|&(k, v, _)| (k.to_owned(), v))
            .collect();
        for part in rest.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| err(format!("`{part}` is not key=value")))?;
            let slot = params.get_mut(k.trim()).ok_or_else(|| {
                err(format!(
                    "unknown parameter `{k}` for {} (known: {})",
                    kind.name(),
                    kind.params()
                        .iter()
                        .map(|p| p.0)
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            })?;
            *slot = v
                .trim()
                .parse()
                .map_err(|_| err(format!("`{v}` is not an integer")))?;
        }
        let spec = Spec { kind, params };
        for (k, &v) in &spec.params {
            if v < 0 || (v == 0 && matches!(k.as_str(), "width" | "depth" | "iters" | "plans")) {
                return Err(err(format!("`{k}` must be positive")));
            }
        }
        Ok(spec)
    }

    /// A parameter (0 for an unknown one).
    pub fn get(&self, key: &str) -> i64 {
        self.params.get(key).copied().unwrap_or(0)
    }

    /// A parameter as a count.
    pub fn count(&self, key: &str) -> usize {
        usize::try_from(self.get(key)).unwrap_or(0)
    }
}

/// The canonical form: `name:key=value,…` with every parameter, keys sorted.
impl fmt::Display for Spec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind.name())?;
        let mut sep = ':';
        for (k, v) in &self.params {
            write!(f, "{sep}{k}={v}")?;
            sep = ',';
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_canonicalises() {
        let s = Spec::parse("beam:width=4").unwrap();
        assert_eq!(s.kind, Kind::Beam);
        assert_eq!(s.get("width"), 4);
        assert_eq!(s.get("depth"), 12);
        let canon = s.to_string();
        assert!(canon.starts_with("beam:danger=60,depth=12"), "{canon}");
        assert_eq!(Spec::parse(&canon).unwrap(), s);
        assert_eq!(
            Spec::parse("greedy").unwrap().to_string(),
            "greedy:danger=60,seed=0,threat=30"
        );
        assert!(Spec::parse("beam:wdth=3").is_err());
        assert!(Spec::parse("beam:width=0").is_err());
        assert!(Spec::parse("alphazero").is_err());
        assert!(Spec::parse("mcts:iters=x").is_err());
    }
}
