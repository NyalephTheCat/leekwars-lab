//! Native AIs against each other on the engine: they play legal, deterministic fights.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use lab_search::{Spec, build};
use leekwars_data::{EntityType, FightContext, FightType, GameData};
use leekwars_engine::catalog::Catalog;
use leekwars_engine::fight::Fight;
use leekwars_engine::map::EntityId;
use leekwars_engine::setup::{EntitySpec, FightSpec};
use leekwars_engine::stat::{FightStat, StatVec};
use leekwars_engine::turn::Controller;

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/game-data.json"
        ))
        .expect("game data fixture");
        Catalog::new(&GameData::from_json(&bytes).expect("game data"))
    })
}

/// Level-301 builds of public fights (`suites/duel-public.toml`).
fn build_spec(name: &str, team: usize) -> EntitySpec {
    let (stats, weapons, chips): ([i32; 12], Vec<i32>, Vec<i32>) = match name {
        "strength-tank" => (
            [2620, 24, 6, 635, 330, 120, 340, 130, 50, 170, 18, 22],
            vec![117, 47, 180, 107],
            vec![
                8, 9, 16, 22, 25, 26, 28, 29, 33, 34, 35, 59, 67, 68, 80, 84, 110, 114, 143, 144,
                154, 168,
            ],
        ),
        "magic-wisdom" => (
            [2295, 25, 6, 50, 400, 90, 410, 150, 520, 190, 16, 19],
            vec![107, 46, 48, 115],
            vec![
                20, 22, 34, 35, 59, 67, 80, 93, 95, 97, 98, 99, 110, 144, 154, 155, 156, 168, 171,
            ],
        ),
        _ => (
            [2420, 25, 8, 585, 280, 70, 286, 110, 0, 190, 19, 22],
            vec![506, 47, 107, 153],
            vec![
                8, 16, 17, 22, 25, 29, 32, 34, 35, 36, 59, 67, 68, 80, 84, 105, 110, 144, 154, 168,
                173, 276,
            ],
        ),
    };
    let mut base = StatVec::ZERO;
    for (stat, v) in [
        FightStat::Life,
        FightStat::Tp,
        FightStat::Mp,
        FightStat::Strength,
        FightStat::Wisdom,
        FightStat::Agility,
        FightStat::Resistance,
        FightStat::Science,
        FightStat::Magic,
        FightStat::Frequency,
        FightStat::Cores,
        FightStat::Ram,
    ]
    .into_iter()
    .zip(stats)
    {
        base[stat] = v;
    }
    EntitySpec {
        real_id: team as i64 + 1,
        kind: EntityType::Leek,
        team,
        level: 301,
        name: name.to_owned(),
        farmer: team as i64 + 1,
        base,
        weapons,
        chips,
        dead: false,
        loot: None,
        cell: None,
    }
}

/// Two controllers, one per team, timing each.
struct Teams {
    sides: [Box<dyn Controller>; 2],
    time: [Duration; 2],
    turns: [u32; 2],
}

impl Controller for Teams {
    fn play_turn(&mut self, fight: &mut Fight<'_>, entity: EntityId) {
        let t = fight.entity(entity).team;
        let start = Instant::now();
        self.sides[t].play_turn(fight, entity);
        self.time[t] += start.elapsed();
        self.turns[t] += 1;
    }
}

fn play(
    catalog: &'static Catalog,
    build: &str,
    specs: [&str; 2],
    seed: i32,
) -> (Fight<'static>, Teams) {
    let spec = FightSpec {
        catalog,
        seed,
        fight_type: FightType::Solo,
        context: FightContext::Test,
        entities: vec![build_spec(build, 0), build_spec(build, 1)],
        redraw_start_order: false,
        fixed_map: None,
    };
    let mut fight = Fight::setup(&spec);
    fight.start();
    let mut teams = Teams {
        sides: specs.map(|s| self::build(&Spec::parse(s).unwrap())),
        time: [Duration::ZERO; 2],
        turns: [0; 2],
    };
    fight.run(&mut teams);
    (fight, teams)
}

#[test]
fn every_ai_plays_deterministic_fights() {
    let catalog = catalog();
    for spec in [
        "rush",
        "greedy",
        "beam:width=4,nodes=3000",
        "mcts:iters=60,plans=4,nodes=2000",
    ] {
        for seed in [3, 4] {
            let (a, _) = play(catalog, "strength-mobile", [spec, "rush"], seed);
            let (b, _) = play(catalog, "strength-mobile", [spec, "rush"], seed);
            assert_eq!(a.log, b.log, "{spec} seed {seed}");
            assert!(a.finished);
            // It did something: used an item.
            assert!(
                a.log.iter().any(|x| matches!(
                    x,
                    leekwars_fightlog::Action::UseWeapon { .. }
                        | leekwars_fightlog::Action::UseChip { .. }
                )),
                "{spec}"
            );
        }
    }
}

/// Strength survey (not run by default): `cargo test -p lab-search --release -- --ignored
/// --nocapture survey`.
#[test]
#[ignore]
fn survey() {
    let catalog = catalog();
    let builds = ["strength-tank", "magic-wisdom", "strength-mobile"];
    let specs: Vec<String> = std::env::var("SURVEY")
        .unwrap_or_else(|_| "greedy;beam;mcts:iters=300".into())
        .split(';')
        .map(str::to_owned)
        .collect();
    let opponent = std::env::var("SURVEY_VS").unwrap_or_else(|_| "rush".into());
    let n: i32 = std::env::var("SURVEY_N")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    for spec in &specs {
        let (mut w, mut d, mut l) = (0, 0, 0);
        let mut time = Duration::ZERO;
        let mut turns = 0;
        for b in builds {
            for seed in 1..=n {
                for side in [0usize, 1] {
                    let pair = if side == 0 {
                        [spec.as_str(), opponent.as_str()]
                    } else {
                        [opponent.as_str(), spec.as_str()]
                    };
                    let (f, t) = play(catalog, b, pair, seed);
                    time += t.time[side];
                    turns += t.turns[side];
                    match f.compute_winner(false) {
                        x if x == side as i32 => w += 1,
                        -1 => d += 1,
                        _ => l += 1,
                    }
                }
            }
        }
        println!(
            "{spec} vs {opponent}: {w}W {d}D {l}L, {:.2} ms/turn",
            time.as_secs_f64() * 1e3 / f64::from(turns.max(1))
        );
    }
}
