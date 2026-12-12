//! Suites: what an evaluation is played on (`docs/suites.md`).
//!
//! A suite file (TOML) names a fight type, a team size, a pool of leek builds — listed, or
//! drawn from real fights of a corpus — a pairing policy and a base seed. `lab suite add`
//! *resolves* it (draws the builds) into a [`Suite`], stored in the ledger under the hash of
//! its canonical JSON: a suite version is immutable, and pair `k` of a suite is always the same
//! fight setup.
//!
//! Battle royales (`fight_type = "battle_royale"`, B-032) put `players` leeks in one fight,
//! each its own team; AI A controls the even slots and B the odd ones, then the reverse.
//!
//! Chests (`chests`, [`ChestRule`]): the site adds a chest to about one fight in 19; a suite
//! may do the same (`"real"`), always (`"always"`), or at any rate. Which pairs get chests,
//! and of which kinds, derives from the base seed and the pair index only, on a stream of its
//! own: the pairs' builds and seeds are those of the same suite without chests.

use std::path::{Path, PathBuf};

use leekwars_scenario::{Ai, Code, Entity, Scenario, Team};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Error;

/// Fight types a suite can hold: two sides, one AI each (in a battle royale, a "side" is the
/// set of leeks one AI controls).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FightKind {
    /// One leek per side.
    Solo,
    /// One farmer per side with `team_size` leeks.
    Farmer,
    /// Two teams of `team_size` leeks, one farmer per leek.
    Team,
    /// `players` leeks, each its own team and farmer; the two AIs control alternate slots.
    BattleRoyale,
}

impl FightKind {
    /// The scenario's (and the site's) name.
    pub fn name(self) -> &'static str {
        match self {
            FightKind::Solo => "solo",
            FightKind::Farmer => "farmer",
            FightKind::Team => "team",
            FightKind::BattleRoyale => "battle_royale",
        }
    }

    /// The site's fight type code.
    pub fn code(self) -> i64 {
        match self {
            FightKind::Solo => 0,
            FightKind::Farmer => 1,
            FightKind::Team => 2,
            FightKind::BattleRoyale => 3,
        }
    }

    /// Whether this is a battle royale.
    pub fn is_royale(self) -> bool {
        self == FightKind::BattleRoyale
    }
}

/// How the builds of the two sides are chosen for a pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Pairing {
    /// Every slot drawn independently from the pool.
    Random,
    /// Side 2 gets side 1's builds (pure AI comparison).
    Mirror,
    /// Side 2's slot `k` is drawn among builds within `level_gap` levels of side 1's slot `k`
    /// (the nearest level when none is).
    #[default]
    NearLevel,
}

/// A leek build: level, characteristics and equipment. Defaults are the scenario format's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Build {
    /// A label (not shown to the AIs).
    pub name: String,
    /// Level.
    pub level: i32,
    /// Life.
    pub life: i32,
    /// Turn points.
    pub tp: i32,
    /// Movement points.
    pub mp: i32,
    /// Strength.
    pub strength: i32,
    /// Wisdom.
    pub wisdom: i32,
    /// Agility.
    pub agility: i32,
    /// Resistance.
    pub resistance: i32,
    /// Science.
    pub science: i32,
    /// Magic.
    pub magic: i32,
    /// Frequency.
    pub frequency: i32,
    /// Cores.
    pub cores: i32,
    /// RAM.
    pub ram: i32,
    /// Weapon item ids.
    pub weapons: Vec<i32>,
    /// Chip item ids.
    pub chips: Vec<i32>,
}

impl Default for Build {
    fn default() -> Self {
        let e = Entity::default();
        Build {
            name: String::new(),
            level: e.level,
            life: e.life,
            tp: e.tp,
            mp: e.mp,
            strength: e.strength,
            wisdom: e.wisdom,
            agility: e.agility,
            resistance: e.resistance,
            science: e.science,
            magic: e.magic,
            frequency: e.frequency,
            cores: e.cores,
            ram: e.ram,
            weapons: Vec::new(),
            chips: Vec::new(),
        }
    }
}

impl Build {
    /// Same build ignoring the label.
    fn same_as(&self, other: &Build) -> bool {
        Build {
            name: String::new(),
            ..self.clone()
        } == Build {
            name: String::new(),
            ..other.clone()
        }
    }
}

/// Builds drawn from real fights of a corpus (`leekwars-fightlog` corpus format).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Draw {
    /// The corpus folder; relative paths are relative to `$LEEKWARS_PRIVATE`.
    pub corpus: String,
    /// Fight types to read leeks from (default: the suite's).
    pub fight_types: Vec<FightKind>,
    /// Lowest level kept.
    pub min_level: i32,
    /// Highest level kept.
    pub max_level: i32,
    /// Distinct builds kept (evenly spaced over the corpus order); with `sides`, distinct
    /// compositions kept.
    pub limit: usize,
    /// Keep every side of every fight read as a **composition** (the leeks that fought
    /// together), whose mean level is within `min_level`–`max_level`: farmer and team
    /// evaluations then meet real compositions rather than leeks drawn one by one.
    pub sides: bool,
}

impl Default for Draw {
    fn default() -> Self {
        Draw {
            corpus: "data/fights".into(),
            fight_types: Vec::new(),
            min_level: 1,
            max_level: 301,
            limit: 200,
            sides: false,
        }
    }
}

/// Leeks of a battle royale when the suite does not say.
pub const DEFAULT_PLAYERS: usize = 10;

/// Most leeks a battle-royale suite may hold.
pub const MAX_PLAYERS: usize = 20;
fn default_max_turns() -> i32 {
    64
}
fn default_level_gap() -> i32 {
    20
}

/// A suite file as written by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuiteFile {
    /// Name (the ledger keeps every version under it).
    pub name: String,
    /// What it is for.
    #[serde(default)]
    pub description: String,
    /// Fight type.
    pub fight_type: FightKind,
    /// Fight context (`garden`, `challenge`, `test`, `battle_royale`, …; default
    /// `battle_royale` for battle royales, `garden` otherwise).
    #[serde(default)]
    pub context: Option<String>,
    /// Leeks per side (solo and battle royale: 1).
    #[serde(default)]
    pub team_size: Option<usize>,
    /// Leeks of a battle royale (default 10).
    #[serde(default)]
    pub players: Option<usize>,
    /// Turn limit.
    #[serde(default = "default_max_turns")]
    pub max_turns: i32,
    /// Base seed of the pair derivation.
    #[serde(default)]
    pub seed: u64,
    /// Build pairing.
    #[serde(default)]
    pub pairing: Pairing,
    /// Level gap of [`Pairing::NearLevel`].
    #[serde(default = "default_level_gap")]
    pub level_gap: i32,
    /// Required game data `master_version` (optional).
    #[serde(default)]
    pub data: Option<String>,
    /// Listed builds.
    #[serde(default)]
    pub builds: Vec<Build>,
    /// Listed compositions: indices into `builds` of leeks that fight together (farmer and
    /// team suites).
    #[serde(default)]
    pub compositions: Vec<Vec<usize>>,
    /// Builds drawn from a corpus.
    #[serde(default)]
    pub draw: Option<Draw>,
    /// Chests in the fights (default none).
    #[serde(default)]
    pub chests: Option<ChestSetting>,
}

/// Chests in a suite file: a mode, or a rule.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChestSetting {
    /// `"off"`, `"real"` or `"always"`.
    Mode(ChestMode),
    /// Explicit rates.
    Rule(ChestRule),
}

/// Chest modes of a suite file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChestMode {
    /// No chest.
    Off,
    /// As on the site: chests in [`REAL_CHEST_RATE`] of the fights, kinds and second chests at
    /// the observed rates.
    Real,
    /// A chest in every fight (kinds and second chests at the observed rates).
    Always,
}

/// Share of the site's solo, farmer and team fights with at least one chest (222 of 4,159
/// garden, tournament and challenge fights read; leekwars-sprout `docs/chests.md`).
pub const REAL_CHEST_RATE: f64 = 0.053;

/// Weights of the wood, iron and diamond chests among the site's chests (96 / 101 / 39 of 236).
pub const REAL_CHEST_KINDS: [u32; 3] = [41, 43, 16];

/// Share of the site's fights with chests that have two (9 of 227).
pub const REAL_SECOND_CHEST: f64 = 0.04;

/// How a suite adds chests to its fights: each pair (both of its fights) gets a chest with
/// probability `probability`, of a kind drawn with weights `kinds` (wood, iron, diamond),
/// and then a second one (drawn alike) with probability `second`. Each chest is its own team,
/// after the leeks' teams; the engine places it as far from both sides and it plays the
/// generator's chest AI (`leekwars-scenario`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChestRule {
    /// Chance that a pair's fights have chests, in [0, 1].
    pub probability: f64,
    /// Weights of wood, iron and diamond chests.
    #[serde(default = "real_chest_kinds")]
    pub kinds: [u32; 3],
    /// Chance of a second chest in a fight with one, in [0, 1].
    #[serde(default)]
    pub second: f64,
}

fn real_chest_kinds() -> [u32; 3] {
    REAL_CHEST_KINDS
}

impl ChestSetting {
    /// The rule this setting means; `None` for no chest at all.
    pub fn rule(&self) -> Result<Option<ChestRule>, Error> {
        let rule = match self {
            ChestSetting::Mode(ChestMode::Off) => return Ok(None),
            ChestSetting::Mode(ChestMode::Real) => ChestRule {
                probability: REAL_CHEST_RATE,
                kinds: REAL_CHEST_KINDS,
                second: REAL_SECOND_CHEST,
            },
            ChestSetting::Mode(ChestMode::Always) => ChestRule {
                probability: 1.0,
                kinds: REAL_CHEST_KINDS,
                second: REAL_SECOND_CHEST,
            },
            ChestSetting::Rule(rule) => *rule,
        };
        let unit = |x: f64| (0.0..=1.0).contains(&x);
        if !unit(rule.probability) || !unit(rule.second) {
            return Err(Error::Suite(format!(
                "chest probabilities {} and {} must be in [0, 1]",
                rule.probability, rule.second
            )));
        }
        if rule.kinds.iter().all(|&w| w == 0) {
            return Err(Error::Suite("chest kind weights are all 0".into()));
        }
        Ok((rule.probability > 0.0).then_some(rule))
    }
}

/// The current resolved-suite format.
pub const FORMAT: u32 = 1;

/// A resolved suite: every build explicit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suite {
    /// Resolved-suite format.
    pub format: u32,
    /// Name.
    pub name: String,
    /// Description.
    pub description: String,
    /// Fight type.
    pub fight_type: FightKind,
    /// Fight context.
    pub context: String,
    /// Leeks per side.
    pub team_size: usize,
    /// Leeks of a battle royale (absent otherwise).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub players: Option<usize>,
    /// Turn limit.
    pub max_turns: i32,
    /// Base seed.
    pub seed: u64,
    /// Build pairing.
    pub pairing: Pairing,
    /// Level gap of near-level pairing.
    pub level_gap: i32,
    /// Required data version.
    pub data: Option<String>,
    /// The build pool.
    pub builds: Vec<Build>,
    /// Where drawn builds came from (corpus, filters, counts).
    pub provenance: Option<Value>,
    /// Real compositions (build indices of the leeks of one side of a real fight), when the
    /// draw kept them (`sides`): farmer and team pairs draw whole compositions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compositions: Vec<Vec<usize>>,
    /// Chests in the fights (absent: none; suites without chests keep their hash).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chests: Option<ChestRule>,
}

impl Suite {
    /// Mean level of some builds of the pool.
    pub fn mean_level(&self, builds: &[usize]) -> f64 {
        if builds.is_empty() {
            return 0.0;
        }
        builds
            .iter()
            .map(|&b| f64::from(self.builds[b].level))
            .sum::<f64>()
            / builds.len() as f64
    }
}

/// Cores of every leek an AI of a match controls instead of its build's (`None`: the build's),
/// for A and for B whichever side each plays. Summons follow their summoner as in the engine.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cores {
    /// A's leeks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub a: Option<i32>,
    /// B's leeks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub b: Option<i32>,
}

impl Cores {
    /// No override: every leek has its build's cores.
    pub fn is_none(&self) -> bool {
        self.a.is_none() && self.b.is_none()
    }

    /// The overrides by side: `[A, B]`, or `[B, A]` when `swapped` (B on side 1).
    pub fn sides(&self, swapped: bool) -> [Option<i32>; 2] {
        if swapped {
            [self.b, self.a]
        } else {
            [self.a, self.b]
        }
    }

    /// `cores A/B` with `build` for a side without override (`cores 4/build`).
    pub fn describe(&self) -> String {
        let one = |c: Option<i32>| c.map_or("build".to_owned(), |c| c.to_string());
        format!("cores {}/{}", one(self.a), one(self.b))
    }
}

/// Pair `k` of a suite: the engine seed and the build of every slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairSpec {
    /// Index of the pair.
    pub index: u32,
    /// Engine seed (both fights of the pair).
    pub seed: i32,
    /// Build indices of side 1 then side 2, `team_size` each. Battle royales: the builds of
    /// the even slots (0, 2, …) then of the odd slots.
    pub builds: [Vec<usize>; 2],
    /// Kinds of the chests of its fights (1 wood, 2 iron, 3 diamond), each its own team after
    /// the leeks'.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chests: Vec<u8>,
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }

    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// An index drawn with the given weights (not all 0).
    fn weighted(&mut self, weights: &[u32]) -> usize {
        let total: u64 = weights.iter().map(|&w| u64::from(w)).sum();
        let mut x = self.next() % total.max(1);
        for (i, &w) in weights.iter().enumerate() {
            if x < u64::from(w) {
                return i;
            }
            x -= u64::from(w);
        }
        weights.len() - 1
    }
}

impl SuiteFile {
    /// Parses a suite file.
    pub fn from_toml(text: &str) -> Result<Self, Error> {
        toml::from_str(text).map_err(|e| Error::Suite(e.to_string()))
    }

    /// Reads a suite file.
    pub fn read(path: &Path) -> Result<Self, Error> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| Error::Suite(format!("{}: {e}", path.display())))?;
        Self::from_toml(&text).map_err(|e| Error::Suite(format!("{}: {e}", path.display())))
    }

    /// Resolves the suite: draws its builds from the corpus (`private_root`: where relative
    /// corpus paths start, usually `$LEEKWARS_PRIVATE`).
    pub fn resolve(&self, private_root: Option<&Path>) -> Result<Suite, Error> {
        let team_size = match (self.fight_type, self.team_size) {
            (FightKind::Solo | FightKind::BattleRoyale, None | Some(1)) => 1,
            (FightKind::Solo | FightKind::BattleRoyale, Some(n)) => {
                return Err(Error::Suite(format!(
                    "{} fights have one leek per team, not {n}",
                    self.fight_type.name()
                )));
            }
            (_, Some(n)) if (1..=8).contains(&n) => n,
            (_, None) => 4,
            (_, Some(n)) => return Err(Error::Suite(format!("team_size {n} (1 to 8)"))),
        };
        let players = match (self.fight_type, self.players) {
            (FightKind::BattleRoyale, None) => Some(DEFAULT_PLAYERS),
            (FightKind::BattleRoyale, Some(n)) if (2..=MAX_PLAYERS).contains(&n) => Some(n),
            (FightKind::BattleRoyale, Some(n)) => {
                return Err(Error::Suite(format!("players {n} (2 to {MAX_PLAYERS})")));
            }
            (_, None) => None,
            (kind, Some(_)) => {
                return Err(Error::Suite(format!(
                    "`players` is for battle royales, not {} fights",
                    kind.name()
                )));
            }
        };
        let context = self.context.clone().unwrap_or_else(|| {
            if self.fight_type.is_royale() {
                "battle_royale".into()
            } else {
                "garden".into()
            }
        });
        let mut builds = self.builds.clone();
        let mut provenance = None;
        if let Some(bad) = self
            .compositions
            .iter()
            .flatten()
            .find(|&&i| i >= builds.len())
        {
            return Err(Error::Suite(format!(
                "composition index {bad} but the suite lists {} builds",
                builds.len()
            )));
        }
        let mut compositions: Vec<Vec<usize>> = self
            .compositions
            .iter()
            .filter(|c| !c.is_empty())
            .cloned()
            .collect();
        if let Some(draw) = &self.draw {
            let (drawn, comps, info) = draw_builds(draw, self.fight_type, private_root)?;
            let mut index = Vec::with_capacity(drawn.len());
            for b in drawn {
                match builds.iter().position(|x| x.same_as(&b)) {
                    Some(i) => index.push(i),
                    None => {
                        index.push(builds.len());
                        builds.push(b);
                    }
                }
            }
            compositions.extend(
                comps
                    .into_iter()
                    .map(|c| c.into_iter().map(|i| index[i]).collect::<Vec<_>>()),
            );
            provenance = Some(info);
        }
        if matches!(self.fight_type, FightKind::Solo | FightKind::BattleRoyale) {
            compositions.clear();
        }
        let team_size = compositions
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .max(team_size);
        if builds.is_empty() {
            return Err(Error::Suite(format!(
                "suite `{}` has no build (list [[builds]] or add a [draw])",
                self.name
            )));
        }
        Ok(Suite {
            format: FORMAT,
            name: self.name.clone(),
            description: self.description.clone(),
            fight_type: self.fight_type,
            context,
            team_size,
            players,
            max_turns: self.max_turns,
            seed: self.seed,
            pairing: self.pairing,
            level_gap: self.level_gap,
            data: self.data.clone(),
            builds,
            provenance,
            compositions,
            chests: self
                .chests
                .as_ref()
                .map(ChestSetting::rule)
                .transpose()?
                .flatten(),
        })
    }
}

/// Drawn builds, compositions (indices into them) and provenance.
type Drawn = (Vec<Build>, Vec<Vec<usize>>, Value);

/// Reads leeks of real fights: their characteristics and equipment, as the fight record
/// gives them; with `sides`, the compositions too.
fn draw_builds(draw: &Draw, kind: FightKind, private_root: Option<&Path>) -> Result<Drawn, Error> {
    let dir = PathBuf::from(&draw.corpus);
    let dir = if dir.is_absolute() {
        dir
    } else {
        private_root
            .ok_or_else(|| {
                Error::Suite(format!(
                    "corpus `{}` is relative: set LEEKWARS_PRIVATE",
                    draw.corpus
                ))
            })?
            .join(dir)
    };
    let corpus = leekwars_fightlog::corpus::Corpus::new(&dir);
    let types: Vec<i64> = if draw.fight_types.is_empty() {
        vec![kind.code()]
    } else {
        draw.fight_types.iter().map(|k| k.code()).collect()
    };
    let records = corpus
        .raw_records()
        .map_err(|e| Error::Suite(format!("corpus {}: {e}", dir.display())))?;
    let mut pool: Vec<Build> = Vec::new();
    let mut comps: Vec<Vec<usize>> = Vec::new();
    let mut fights = 0usize;
    for record in records {
        let record = record.map_err(|e| Error::Suite(format!("corpus {}: {e}", dir.display())))?;
        if !types.contains(&record.get("type").and_then(Value::as_i64).unwrap_or(-1)) {
            continue;
        }
        fights += 1;
        let fight_id = record.get("id").and_then(Value::as_i64).unwrap_or(0);
        let leeks = record.pointer("/data/leeks").and_then(Value::as_array);
        let mut sides: std::collections::BTreeMap<i64, Vec<Build>> = Default::default();
        for l in leeks.into_iter().flatten() {
            let int = |k: &str| {
                l.get(k)
                    .and_then(Value::as_i64)
                    .and_then(|v| i32::try_from(v).ok())
                    .unwrap_or(0)
            };
            let ids = |k: &str| -> Vec<i32> {
                l.pointer(&format!("/equipment/{k}"))
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_i64)
                    .filter_map(|v| i32::try_from(v).ok())
                    .collect()
            };
            let summon = l.get("summon").and_then(Value::as_bool).unwrap_or(false);
            let leek = l.get("type").and_then(Value::as_i64).unwrap_or(0) == 0;
            if summon || !leek || l.get("equipment").is_none() || int("life") <= 0 {
                continue;
            }
            let level = int("level");
            if !draw.sides && (level < draw.min_level || level > draw.max_level) {
                continue;
            }
            let build = Build {
                name: format!("fight-{fight_id}-{}", int("id")),
                level,
                life: int("life"),
                tp: int("tp"),
                mp: int("mp"),
                strength: int("strength"),
                wisdom: int("wisdom"),
                agility: int("agility"),
                resistance: int("resistance"),
                science: int("science"),
                magic: int("magic"),
                frequency: int("frequency"),
                cores: int("cores"),
                ram: int("ram"),
                weapons: ids("weapons"),
                chips: ids("chips"),
            };
            if draw.sides {
                let team = l.get("team").and_then(Value::as_i64).unwrap_or(0);
                sides.entry(team).or_default().push(build);
            } else if !pool.iter().any(|b| b.same_as(&build)) {
                pool.push(build);
            }
        }
        for side in sides.into_values() {
            let mean =
                side.iter().map(|b| f64::from(b.level)).sum::<f64>() / side.len().max(1) as f64;
            if mean < f64::from(draw.min_level) || mean > f64::from(draw.max_level) {
                continue;
            }
            let mut c: Vec<usize> = side
                .into_iter()
                .map(|b| match pool.iter().position(|x| x.same_as(&b)) {
                    Some(i) => i,
                    None => {
                        pool.push(b);
                        pool.len() - 1
                    }
                })
                .collect();
            let mut key = c.clone();
            key.sort_unstable();
            if !comps.iter().any(|x| {
                let mut y = x.clone();
                y.sort_unstable();
                y == key
            }) {
                comps.push(std::mem::take(&mut c));
            }
        }
    }
    let limit = draw.limit.max(1);
    if draw.sides {
        let found = comps.len();
        let kept: Vec<Vec<usize>> = if found <= limit {
            comps
        } else {
            (0..limit)
                .map(|i| comps[i * found / limit].clone())
                .collect()
        };
        // Keep only the builds the kept compositions use, renumbered.
        let mut used: Vec<usize> = kept.iter().flatten().copied().collect();
        used.sort_unstable();
        used.dedup();
        let builds: Vec<Build> = used.iter().map(|&i| pool[i].clone()).collect();
        let kept: Vec<Vec<usize>> = kept
            .into_iter()
            .map(|c| {
                c.into_iter()
                    .map(|i| used.binary_search(&i).unwrap_or(0))
                    .collect()
            })
            .collect();
        let info = serde_json::json!({
            "corpus": draw.corpus,
            "fight_types": types,
            "levels": [draw.min_level, draw.max_level],
            "fights_read": fights,
            "distinct_compositions": found,
            "kept_compositions": kept.len(),
            "builds": builds.len(),
        });
        return Ok((builds, kept, info));
    }
    let found = pool.len();
    let kept: Vec<Build> = if pool.len() <= limit {
        pool
    } else {
        (0..limit)
            .map(|i| pool[i * found / limit].clone())
            .collect()
    };
    let info = serde_json::json!({
        "corpus": draw.corpus,
        "fight_types": types,
        "levels": [draw.min_level, draw.max_level],
        "fights_read": fights,
        "distinct_builds": found,
        "kept": kept.len(),
    });
    Ok((kept, Vec::new(), info))
}

impl Suite {
    /// The canonical JSON of the suite.
    pub fn to_json(&self) -> Value {
        // Plain data: serialisation cannot fail.
        serde_json::to_value(self).unwrap_or(Value::Null)
    }

    /// Parses a stored suite.
    pub fn from_json(value: &Value) -> Result<Self, Error> {
        serde_json::from_value(value.clone()).map_err(|e| Error::Suite(e.to_string()))
    }

    /// The suite's hash: SHA-256 (hex) of its canonical JSON text.
    pub fn hash(&self) -> String {
        lab_ledger::sha256_hex(self.to_json().to_string().as_bytes())
    }

    /// Pair `index`: seed, builds and chests, derived from the base seed and the index only.
    pub fn pair(&self, index: u32) -> PairSpec {
        let mut spec = self.pair_builds(index);
        spec.chests = self.pair_chests(index);
        spec
    }

    /// The chests of pair `index` ([`ChestRule`]), on a random stream of their own.
    fn pair_chests(&self, index: u32) -> Vec<u8> {
        let Some(rule) = &self.chests else {
            return Vec::new();
        };
        let mut rng = Rng((self.seed ^ 0xC4E5_7000_0000_C4E5)
            .wrapping_mul(0x2545_F491_4F6C_DD1D)
            .wrapping_add(u64::from(index).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        rng.next();
        if rng.unit() >= rule.probability {
            return Vec::new();
        }
        let mut chests = vec![rng.weighted(&rule.kinds) as u8 + 1];
        if rng.unit() < rule.second {
            chests.push(rng.weighted(&rule.kinds) as u8 + 1);
        }
        chests
    }

    /// The seed and builds of pair `index`.
    fn pair_builds(&self, index: u32) -> PairSpec {
        let mut rng = Rng(self
            .seed
            .wrapping_mul(0x2545_F491_4F6C_DD1D)
            .wrapping_add(u64::from(index).wrapping_mul(0x9E37_79B9_7F4A_7C15)));
        rng.next();
        let n = self.builds.len();
        if let Some(players) = self.players.filter(|_| self.fight_type.is_royale()) {
            return self.royale_pair(index, players, &mut rng);
        }
        if !self.compositions.is_empty() && self.fight_type != FightKind::Solo {
            return self.composition_pair(index, &mut rng);
        }
        let side1: Vec<usize> = (0..self.team_size).map(|_| rng.below(n)).collect();
        let side2: Vec<usize> = match self.pairing {
            Pairing::Mirror => side1.clone(),
            Pairing::Random => (0..self.team_size).map(|_| rng.below(n)).collect(),
            Pairing::NearLevel => side1
                .iter()
                .map(|&b| {
                    let level = self.builds[b].level;
                    let near: Vec<usize> = (0..n)
                        .filter(|&i| (self.builds[i].level - level).abs() <= self.level_gap)
                        .collect();
                    if near.is_empty() {
                        (0..n)
                            .min_by_key(|&i| (self.builds[i].level - level).abs())
                            .unwrap_or(b)
                    } else {
                        near[rng.below(near.len())]
                    }
                })
                .collect(),
        };
        let seed = 1 + (rng.next() % (i32::MAX as u64 - 1)) as i32;
        PairSpec {
            index,
            seed,
            builds: [side1, side2],
            chests: Vec::new(),
        }
    }

    /// A pair of real compositions: side 1 drawn among all, side 2 by the pairing (near
    /// level: mean levels within `level_gap`, the nearest when none is).
    fn composition_pair(&self, index: u32, rng: &mut Rng) -> PairSpec {
        let comps = &self.compositions;
        let side1 = comps[rng.below(comps.len())].clone();
        let side2 = match self.pairing {
            Pairing::Mirror => side1.clone(),
            Pairing::Random => comps[rng.below(comps.len())].clone(),
            Pairing::NearLevel => {
                let level = self.mean_level(&side1);
                let gap = |c: &Vec<usize>| (self.mean_level(c) - level).abs();
                let near: Vec<&Vec<usize>> = comps
                    .iter()
                    .filter(|c| gap(c) <= f64::from(self.level_gap))
                    .collect();
                if near.is_empty() {
                    comps
                        .iter()
                        .min_by(|a, b| gap(a).total_cmp(&gap(b)))
                        .cloned()
                        .unwrap_or_else(|| side1.clone())
                } else {
                    near[rng.below(near.len())].clone()
                }
            }
        };
        let seed = 1 + (rng.next() % (i32::MAX as u64 - 1)) as i32;
        PairSpec {
            index,
            seed,
            builds: [side1, side2],
            chests: Vec::new(),
        }
    }

    /// A battle royale's builds: `players` slots, split into the even slots (side 1) and the
    /// odd ones (side 2). Near level: the first slot drawn among all builds, the others among
    /// the builds within `level_gap` levels of it, without repetition while there are enough
    /// (the nearest levels when there are not); random: every slot from the pool; mirror:
    /// the odd slots repeat the even slots' builds.
    fn royale_pair(&self, index: u32, players: usize, rng: &mut Rng) -> PairSpec {
        let n = self.builds.len();
        let slots: Vec<usize> = match self.pairing {
            Pairing::Random => (0..players).map(|_| rng.below(n)).collect(),
            Pairing::Mirror => {
                let half: Vec<usize> = (0..players.div_ceil(2)).map(|_| rng.below(n)).collect();
                (0..players).map(|s| half[s / 2]).collect()
            }
            Pairing::NearLevel => {
                let first = rng.below(n);
                let level = self.builds[first].level;
                // Candidates by distance of level (index order among equals), the first
                // excluded; those within the gap are drawn in random order, then the nearest.
                let mut others: Vec<usize> = (0..n).filter(|&i| i != first).collect();
                others.sort_by_key(|&i| (self.builds[i].level - level).abs());
                let within = others
                    .iter()
                    .take_while(|&&i| (self.builds[i].level - level).abs() <= self.level_gap)
                    .count();
                let mut slots = vec![first];
                let mut near: Vec<usize> = others[..within].to_vec();
                while slots.len() < players && !near.is_empty() {
                    slots.push(near.swap_remove(rng.below(near.len())));
                }
                let mut rest = others[within..].iter().copied();
                while slots.len() < players {
                    // Not enough builds within the gap: the nearest levels, then repeats.
                    let b = rest.next().unwrap_or_else(|| slots[rng.below(slots.len())]);
                    slots.push(b);
                }
                slots
            }
        };
        let seed = 1 + (rng.next() % (i32::MAX as u64 - 1)) as i32;
        PairSpec {
            index,
            seed,
            builds: [
                slots.iter().step_by(2).copied().collect(),
                slots.iter().skip(1).step_by(2).copied().collect(),
            ],
            chests: Vec::new(),
        }
    }

    /// A leek of the suite in a scenario: slot `slot` (id `slot + 1`) with build `b`, and
    /// `cores` instead of the build's when given.
    fn entity(&self, slot: usize, farmer: i64, b: usize, ai: &Ai, cores: Option<i32>) -> Entity {
        let build = &self.builds[b];
        let id = slot as i64 + 1;
        Entity {
            kind: None,
            chest: None,
            loot: None,
            id: Some(id),
            name: Some(format!("L{id}")),
            farmer: Some(farmer),
            level: build.level,
            life: build.life,
            tp: build.tp,
            mp: build.mp,
            strength: build.strength,
            wisdom: build.wisdom,
            agility: build.agility,
            resistance: build.resistance,
            science: build.science,
            magic: build.magic,
            frequency: build.frequency,
            cores: cores.unwrap_or(build.cores),
            ram: build.ram,
            weapons: build.weapons.clone(),
            chips: build.chips.clone(),
            cell: None,
            ai: Some(ai.clone()),
            registers: None,
        }
    }

    /// The chests of a pair, each its own team (no id); their leek ids follow the slots'.
    fn chest_teams(&self, pair: &PairSpec) -> impl Iterator<Item = Team> + use<> {
        let first = pair.builds[0].len() + pair.builds[1].len();
        pair.chests
            .clone()
            .into_iter()
            .enumerate()
            .map(move |(k, kind)| Team {
                id: 0,
                name: None,
                entities: vec![Entity {
                    id: Some((first + k) as i64 + 1),
                    kind: Some(Code::Name("chest".into())),
                    chest: Some(Code::Number(i64::from(kind))),
                    ..Entity::default()
                }],
            })
    }

    /// The fight of a pair with `ais[0]` on side 1 and `ais[1]` on side 2. Leek names and ids
    /// depend on the slot only, never on which AI plays it. A battle royale has one team per
    /// leek, slot `s` (id `s + 1`, its own farmer) holding the side `s mod 2` build `s / 2`.
    pub fn scenario(&self, pair: &PairSpec, ais: [&Ai; 2]) -> Scenario {
        self.scenario_with_cores(pair, ais, [None, None])
    }

    /// The two fights of a pair of a match: A (`a`) on side 1, then swapped (B on side 1),
    /// each AI's leeks with its `cores` override in both.
    pub fn pair_scenarios(&self, pair: &PairSpec, a: &Ai, b: &Ai, cores: Cores) -> [Scenario; 2] {
        [
            self.scenario_with_cores(pair, [a, b], cores.sides(false)),
            self.scenario_with_cores(pair, [b, a], cores.sides(true)),
        ]
    }

    /// [`Suite::scenario`] with the cores of every leek of side `s` set to `cores[s]` when
    /// given (see [`Cores::sides`]).
    pub fn scenario_with_cores(
        &self,
        pair: &PairSpec,
        ais: [&Ai; 2],
        cores: [Option<i32>; 2],
    ) -> Scenario {
        if self.fight_type.is_royale() {
            let players = pair.builds[0].len() + pair.builds[1].len();
            let teams = (0..players)
                .map(|slot| {
                    let side = slot % 2;
                    let b = pair.builds[side][slot / 2];
                    Team {
                        id: 0,
                        name: None,
                        entities: vec![self.entity(
                            slot,
                            slot as i64 + 1,
                            b,
                            ais[side],
                            cores[side],
                        )],
                    }
                })
                .chain(self.chest_teams(pair))
                .collect();
            return Scenario {
                id: Value::from(format!("{}/{}", self.name, pair.index)),
                fight_type: Code::Name(self.fight_type.name().to_owned()),
                context: Code::Name(self.context.clone()),
                seed: pair.seed,
                max_turns: self.max_turns,
                teams,
                ..Scenario::default()
            };
        }
        let teams = (0..2)
            .map(|side| {
                let entities = pair.builds[side]
                    .iter()
                    .enumerate()
                    .map(|(k, &b)| {
                        let slot = side * self.team_size + k;
                        let farmer = match self.fight_type {
                            FightKind::Solo | FightKind::Farmer => side as i64 + 1,
                            FightKind::Team | FightKind::BattleRoyale => slot as i64 + 1,
                        };
                        self.entity(slot, farmer, b, ais[side], cores[side])
                    })
                    .collect();
                let id = if self.fight_type == FightKind::Team {
                    side as i64 + 1
                } else {
                    0
                };
                Team {
                    id,
                    name: (id > 0).then(|| format!("Team {id}")),
                    entities,
                }
            })
            .chain(self.chest_teams(pair))
            .collect();
        Scenario {
            id: Value::from(format!("{}/{}", self.name, pair.index)),
            fight_type: Code::Name(self.fight_type.name().to_owned()),
            context: Code::Name(self.context.clone()),
            seed: pair.seed,
            max_turns: self.max_turns,
            teams,
            ..Scenario::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
        name = "duel"
        fight_type = "solo"
        seed = 7
        pairing = "near-level"
        level_gap = 10

        [[builds]]
        name = "a"
        level = 100
        life = 900
        weapons = [37]

        [[builds]]
        name = "b"
        level = 105
        life = 950

        [[builds]]
        name = "c"
        level = 200
        life = 2000
    "#;

    #[test]
    fn resolves_and_hashes() {
        let suite = SuiteFile::from_toml(FILE).unwrap().resolve(None).unwrap();
        assert_eq!((suite.team_size, suite.builds.len()), (1, 3));
        assert_eq!(suite.builds[0].tp, 10);
        let h = suite.hash();
        assert_eq!(h.len(), 64);
        let back = Suite::from_json(&suite.to_json()).unwrap();
        assert_eq!(back.hash(), h);
        let mut other = suite.clone();
        other.builds[0].life += 1;
        assert_ne!(other.hash(), h);
    }

    #[test]
    fn pairs_are_deterministic_and_near_level() {
        let suite = SuiteFile::from_toml(FILE).unwrap().resolve(None).unwrap();
        for i in 0..200 {
            let p = suite.pair(i);
            assert_eq!(p, suite.pair(i));
            assert!(p.seed > 0);
            let (a, b) = (p.builds[0][0], p.builds[1][0]);
            assert!((suite.builds[a].level - suite.builds[b].level).abs() <= 10);
        }
        assert_ne!(suite.pair(0).seed, suite.pair(1).seed);
    }

    #[test]
    fn scenarios_swap_ais_not_builds() {
        let mut file = SuiteFile::from_toml(FILE).unwrap();
        file.fight_type = FightKind::Team;
        file.team_size = Some(2);
        let suite = file.resolve(None).unwrap();
        let p = suite.pair(3);
        let a = Ai {
            code: Some("a".into()),
            ..Ai::default()
        };
        let b = Ai {
            code: Some("b".into()),
            ..Ai::default()
        };
        let s1 = suite.scenario(&p, [&a, &b]);
        let s2 = suite.scenario(&p, [&b, &a]);
        assert_eq!(s1.seed, s2.seed);
        assert_eq!(s1.teams[0].entities.len(), 2);
        assert_eq!(s1.teams[0].id, 1);
        for side in 0..2 {
            for (x, y) in s1.teams[side].entities.iter().zip(&s2.teams[side].entities) {
                assert_eq!((x.life, x.id, &x.name), (y.life, y.id, &y.name));
                assert_ne!(x.ai, y.ai);
            }
        }
    }

    /// The cores of every leek of a scenario, by side: teams in order, or the slot parity of
    /// a battle royale's one-leek teams.
    fn cores_by_side(s: &Scenario, royale: bool) -> [Vec<i32>; 2] {
        let mut out = [Vec::new(), Vec::new()];
        for (t, team) in s.teams.iter().enumerate() {
            let side = if royale { t % 2 } else { t };
            out[side].extend(team.entities.iter().map(|e| e.cores));
        }
        out
    }

    #[test]
    fn cores_overrides_follow_the_ais_across_the_swap() {
        let mut file = SuiteFile::from_toml(FILE).unwrap();
        file.fight_type = FightKind::Team;
        file.team_size = Some(2);
        let team = file.resolve(None).unwrap();
        let royale = royale_file().resolve(None).unwrap();
        // The same AI on both sides: only the side tells A's leeks from B's.
        let ai = Ai {
            code: Some("x".into()),
            ..Ai::default()
        };
        for suite in [&team, &royale] {
            let is_royale = suite.fight_type.is_royale();
            let p = suite.pair(2);
            let build = |side: usize| -> Vec<i32> {
                p.builds[side]
                    .iter()
                    .map(|&b| suite.builds[b].cores)
                    .collect()
            };
            // No override: the builds' cores, as the plain scenarios.
            let [s1, s2] = suite.pair_scenarios(&p, &ai, &ai, Cores::default());
            assert_eq!(s1, suite.scenario(&p, [&ai, &ai]));
            assert_eq!(cores_by_side(&s1, is_royale), [build(0), build(1)]);
            assert_eq!(cores_by_side(&s2, is_royale), [build(0), build(1)]);
            // A only: A's leeks on side 1, then on side 2 once swapped.
            let a = Cores {
                a: Some(17),
                b: None,
            };
            let [s1, s2] = suite.pair_scenarios(&p, &ai, &ai, a);
            let n = |side: usize, c: i32| vec![c; p.builds[side].len()];
            assert_eq!(cores_by_side(&s1, is_royale), [n(0, 17), build(1)]);
            assert_eq!(cores_by_side(&s2, is_royale), [build(0), n(1, 17)]);
            // Both: each AI keeps its own count whichever side it plays.
            let both = Cores {
                a: Some(3),
                b: Some(9),
            };
            let [s1, s2] = suite.pair_scenarios(&p, &ai, &ai, both);
            assert_eq!(cores_by_side(&s1, is_royale), [n(0, 3), n(1, 9)]);
            assert_eq!(cores_by_side(&s2, is_royale), [n(0, 9), n(1, 3)]);
            // Nothing else changes.
            for (x, y) in s1.teams.iter().zip(&suite.scenario(&p, [&ai, &ai]).teams) {
                for (e, f) in x.entities.iter().zip(&y.entities) {
                    assert_eq!((e.id, e.life, e.ram), (f.id, f.life, f.ram));
                }
            }
        }
        assert_eq!(Cores::default().describe(), "cores build/build");
        assert_eq!(
            Cores {
                a: Some(4),
                b: None
            }
            .describe(),
            "cores 4/build"
        );
    }

    fn fight(id: i64, kind: i64, sides: &[&[(i64, i32, i32)]]) -> Value {
        let leeks: Vec<Value> = sides
            .iter()
            .enumerate()
            .flat_map(|(t, side)| {
                side.iter().map(move |&(leek, level, life)| {
                    serde_json::json!({
                        "id": leek, "team": t + 1, "type": 0, "summon": false, "level": level,
                        "life": life, "tp": 10, "mp": 3,
                        "equipment": {"weapons": [37], "chips": [], "components": []},
                    })
                })
            })
            .collect();
        serde_json::json!({
            "id": id, "type": kind, "date": 1_796_000_000 + id, "data": {"leeks": leeks},
        })
    }

    #[test]
    fn draws_keep_real_compositions() {
        let dir = tempfile::tempdir().unwrap();
        let corpus = leekwars_fightlog::corpus::Corpus::new(dir.path());
        corpus
            .add([
                fight(
                    1,
                    1,
                    &[
                        &[(1, 100, 900), (2, 102, 950)],
                        &[(3, 101, 800), (4, 99, 700)],
                    ],
                ),
                fight(
                    2,
                    1,
                    &[
                        &[(5, 200, 2000), (6, 200, 2100)],
                        &[(1, 100, 900), (2, 102, 950)],
                    ],
                ),
                fight(3, 0, &[&[(7, 100, 1)], &[(8, 100, 2)]]),
            ])
            .unwrap();
        let text = format!(
            "name = 'f'\nfight_type = 'farmer'\nteam_size = 2\nlevel_gap = 10\n\
             [draw]\ncorpus = '{}'\nsides = true\nmax_level = 150\n",
            dir.path().display()
        );
        let suite = SuiteFile::from_toml(&text).unwrap().resolve(None).unwrap();
        // Three distinct sides near levels 100 (the first fight's two, the second's loser
        // seen twice), the level-200 side left out by its mean level; solo fights not read.
        assert_eq!(suite.compositions.len(), 2);
        assert_eq!(suite.builds.len(), 4);
        for c in &suite.compositions {
            assert_eq!(c.len(), 2);
            assert!(suite.mean_level(c) < 150.0);
        }
        for i in 0..50 {
            let p = suite.pair(i);
            assert!(suite.compositions.contains(&p.builds[0]));
            assert!(suite.compositions.contains(&p.builds[1]));
        }
        // Without compositions the stored JSON (and the hash) of older suites is unchanged.
        let mut plain = suite.clone();
        plain.compositions.clear();
        assert!(plain.to_json().get("compositions").is_none());
    }

    #[test]
    fn listed_compositions_are_checked_and_drawn_whole() {
        let mut file = SuiteFile::from_toml(FILE).unwrap();
        file.fight_type = FightKind::Team;
        file.team_size = Some(1);
        file.compositions = vec![vec![0, 1], vec![2]];
        let suite = file.resolve(None).unwrap();
        assert_eq!(suite.team_size, 2);
        let p = suite.pair(0);
        assert!(suite.compositions.contains(&p.builds[0]));
        file.compositions = vec![vec![0, 3]];
        assert!(file.resolve(None).is_err());
    }

    fn royale_file() -> SuiteFile {
        let mut text =
            String::from("name = 'br'\nfight_type = 'battle_royale'\nseed = 3\nlevel_gap = 10\n");
        for (k, level) in [
            100, 102, 104, 106, 108, 99, 98, 101, 103, 105, 107, 200, 205,
        ]
        .into_iter()
        .enumerate()
        {
            text.push_str(&format!(
                "[[builds]]\nname = 'b{k}'\nlevel = {level}\nlife = {}\n",
                500 + k
            ));
        }
        SuiteFile::from_toml(&text).unwrap()
    }

    #[test]
    fn royales_resolve_and_group_near_levels() {
        let suite = royale_file().resolve(None).unwrap();
        assert_eq!(suite.players, Some(DEFAULT_PLAYERS));
        assert_eq!(
            (suite.team_size, suite.context.as_str()),
            (1, "battle_royale")
        );
        assert!(suite.to_json().get("players").is_some());
        for i in 0..100 {
            let p = suite.pair(i);
            assert_eq!(p, suite.pair(i));
            assert_eq!((p.builds[0].len(), p.builds[1].len()), (5, 5));
            let slots: Vec<usize> = (0..10).map(|s| p.builds[s % 2][s / 2]).collect();
            let first = suite.builds[slots[0]].level;
            if first < 150 {
                // Ten builds of the eleven near level 100: distinct, within the gap of the
                // first.
                let mut distinct = slots.clone();
                distinct.sort_unstable();
                distinct.dedup();
                assert_eq!(distinct.len(), 10, "{slots:?}");
                for &b in &slots {
                    assert!((suite.builds[b].level - first).abs() <= 10, "{slots:?}");
                }
            }
        }
        // Odd counts: side 1 (even slots) gets the extra leek.
        let mut file = royale_file();
        file.players = Some(7);
        let p = file.resolve(None).unwrap().pair(0);
        assert_eq!((p.builds[0].len(), p.builds[1].len()), (4, 3));
        file.players = Some(1);
        assert!(file.resolve(None).is_err());
        file.players = Some(4);
        file.fight_type = FightKind::Solo;
        assert!(file.resolve(None).is_err());
        // Two-sided suites store no `players` (their hashes are unchanged).
        let plain = SuiteFile::from_toml(FILE).unwrap().resolve(None).unwrap();
        assert!(plain.to_json().get("players").is_none());
        assert_eq!(plain.context, "garden");
    }

    #[test]
    fn royale_scenarios_rotate_ais_over_fixed_slots() {
        let suite = royale_file().resolve(None).unwrap();
        let p = suite.pair(5);
        let a = Ai {
            code: Some("a".into()),
            ..Ai::default()
        };
        let b = Ai {
            code: Some("b".into()),
            ..Ai::default()
        };
        let s1 = suite.scenario(&p, [&a, &b]);
        let s2 = suite.scenario(&p, [&b, &a]);
        assert_eq!(s1.teams.len(), 10);
        assert_eq!(s1.fight_type, Code::Name("battle_royale".into()));
        for (slot, (t1, t2)) in s1.teams.iter().zip(&s2.teams).enumerate() {
            let (x, y) = (&t1.entities[0], &t2.entities[0]);
            assert_eq!(t1.entities.len(), 1);
            assert_eq!(x.id, Some(slot as i64 + 1));
            assert_eq!(x.farmer, x.id);
            assert_eq!((x.life, &x.name), (y.life, &y.name));
            let expected = if slot % 2 == 0 { &a } else { &b };
            assert_eq!(x.ai.as_ref(), Some(expected));
            assert_ne!(x.ai, y.ai);
        }
        let mirror = SuiteFile {
            pairing: Pairing::Mirror,
            ..royale_file()
        }
        .resolve(None)
        .unwrap()
        .pair(0);
        assert_eq!(mirror.builds[0], mirror.builds[1]);
    }

    #[test]
    fn chests_follow_their_rule_without_moving_the_pairs() {
        let plain = SuiteFile::from_toml(FILE).unwrap().resolve(None).unwrap();
        // No chest: the canonical JSON (so the hash) is that of a suite before chests.
        assert!(plain.to_json().get("chests").is_none());
        let with = |setting: &str| {
            SuiteFile::from_toml(&format!("chests = {setting}\n{FILE}"))
                .unwrap()
                .resolve(None)
        };
        assert_eq!(with("'off'").unwrap().hash(), plain.hash());
        assert_eq!(with("{ probability = 0.0 }").unwrap().hash(), plain.hash());
        let always = with("'always'").unwrap();
        assert_ne!(always.hash(), plain.hash());
        let mut kinds = [0; 4];
        let mut two = 0;
        for i in 0..2000 {
            let (p, c) = (plain.pair(i), always.pair(i));
            assert_eq!((p.seed, &p.builds), (c.seed, &c.builds));
            assert!(p.chests.is_empty());
            assert!((1..=2).contains(&c.chests.len()));
            two += usize::from(c.chests.len() == 2);
            for &k in &c.chests {
                kinds[usize::from(k)] += 1;
            }
            assert_eq!(c, always.pair(i));
        }
        // Observed mix: 41 / 43 / 16 %, a second chest in 4 % of the fights.
        let total: usize = kinds.iter().sum();
        let share = |k: usize| kinds[k] as f64 / total as f64;
        assert!(
            (share(1) - 0.41).abs() < 0.04 && (share(3) - 0.16).abs() < 0.03,
            "{kinds:?}"
        );
        assert!((40..=120).contains(&two), "{two}");
        let real = with("'real'").unwrap();
        let some = (0..4000)
            .filter(|&i| !real.pair(i).chests.is_empty())
            .count();
        assert!((150..=280).contains(&some), "{some}");
        let iron = with("{ probability = 1.0, kinds = [0, 1, 0] }").unwrap();
        assert!((0..50).all(|i| iron.pair(i).chests == [2]));
        assert!(with("{ probability = 1.5 }").is_err());
        assert!(with("{ probability = 1.0, kinds = [0, 0, 0] }").is_err());
        assert!(SuiteFile::from_toml(&format!("chests = 'sometimes'\n{FILE}")).is_err());

        // The chests follow the leeks, each its own team, in both fights of a pair.
        let ai = Ai::default();
        let pair = always.pair(0);
        for scenario in always.pair_scenarios(&pair, &ai, &ai, Cores::default()) {
            assert_eq!(scenario.teams.len(), 2 + pair.chests.len());
            for (team, &kind) in scenario.teams[2..].iter().zip(&pair.chests) {
                let e = &team.entities[0];
                assert_eq!(e.kind, Some(Code::Name("chest".into())));
                assert_eq!(e.chest, Some(Code::Number(i64::from(kind))));
                assert_eq!(e.id, Some(3));
            }
        }
    }

    #[test]
    fn royale_chests_come_after_the_slots() {
        let mut file = royale_file();
        file.chests = Some(ChestSetting::Mode(ChestMode::Always));
        let suite = file.resolve(None).unwrap();
        let pair = suite.pair(3);
        let s = suite.scenario(&pair, [&Ai::default(), &Ai::default()]);
        let players = pair.builds[0].len() + pair.builds[1].len();
        assert_eq!(s.teams.len(), players + pair.chests.len());
        assert!(
            s.teams[..players]
                .iter()
                .all(|t| t.entities[0].kind.is_none())
        );
        assert!(
            s.teams[players..]
                .iter()
                .all(|t| t.entities[0].chest.is_some())
        );
    }

    #[test]
    fn rejects_bad_files() {
        assert!(SuiteFile::from_toml("name = 'x'\nfight_type = 'boss'").is_err());
        assert!(SuiteFile::from_toml("name = 'x'\nfight_type = 'solo'\nfoo = 1").is_err());
        let empty = SuiteFile::from_toml("name = 'x'\nfight_type = 'solo'").unwrap();
        assert!(empty.resolve(None).is_err());
    }
}
