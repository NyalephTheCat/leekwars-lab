//! A small MAP-Elites run on the public suite, resumed from the ledger, its confirmation and
//! a counter-pick, on a throwaway PostgreSQL cluster (skipped without PostgreSQL).

use std::path::Path;

use lab_arena::{GameData, Mode, SuiteFile};
use lab_ledger::cluster::TempCluster;
use lab_ledger::{AiBundle, Ledger};
use lab_loadout::counter::{CounterParams, counter_pick};
use lab_loadout::eval::{Evaluator, load_ai};
use lab_loadout::generate::random;
use lab_loadout::search::{self, ConfirmParams, Search, SearchParams, State};
use lab_loadout::store::{self, NewRun, RunKind};
use lab_loadout::{Archetype, ItemPolicy, Items, Rng, Score};
use leekwars_batch::Cancel;

const AI: &str = r#"
var e = getNearestEnemy();
var ws = getWeapons();
if (count(ws) > 0) { setWeapon(ws[0]); }
moveToward(e);
while (useWeapon(e) == USE_SUCCESS) {}
"#;

const DATA: &str = "tests/fixtures/game-data.json";

struct Setup {
    ledger: Ledger,
    data: GameData,
    items: Items,
    suite: lab_arena::Suite,
    suite_id: i32,
}

fn setup(conn: &str) -> Setup {
    let mut ledger = Ledger::connect(conn).unwrap();
    let bundle = AiBundle {
        files: [("main.ls".to_owned(), AI.to_owned())].into(),
        entry: "main.ls".into(),
        version: 4,
        strict: false,
    };
    ledger.put_ai(&bundle, Some("pilot"), None).unwrap();
    let suite = SuiteFile::read(Path::new("../../suites/duel-public.toml"))
        .unwrap()
        .resolve(None)
        .unwrap();
    let (rec, _) = ledger
        .put_suite(&suite.name, &suite.hash(), "solo", &suite.to_json(), None)
        .unwrap();
    Setup {
        ledger,
        data: GameData::load(Path::new(DATA)).unwrap(),
        items: Items::load(Path::new(DATA)).unwrap(),
        suite,
        suite_id: rec.id,
    }
}

fn params(generations: u32) -> SearchParams {
    SearchParams {
        level: 301,
        seed: 3,
        initial: 5,
        batch: 4,
        opponents: 2,
        seeds: 1,
        generations,
        ..SearchParams::default()
    }
}

fn new_run(
    ledger: &mut Ledger,
    data: &GameData,
    suite_id: i32,
    p: &SearchParams,
    ai_id: i64,
) -> i64 {
    let data_version_id = ledger.data_version_id(&data.version).unwrap();
    let engine_version_id = ledger
        .engine_version_id(&lab_arena::engine_version())
        .unwrap();
    store::create_run(
        ledger,
        &NewRun {
            kind: RunKind::Search,
            ai_id,
            suite_id,
            level: p.level,
            data_version_id,
            engine_version_id,
            params: serde_json::to_value(p).unwrap(),
        },
    )
    .unwrap()
}

type Archive = Vec<(String, String, Score)>;

fn archive(search: &Search<'_, '_>) -> Archive {
    search
        .archive
        .iter()
        .map(|(c, e)| (c.clone(), e.loadout.hash(), e.score))
        .collect()
}

#[test]
fn map_elites_resumes_confirms_and_counter_picks() {
    let Some(pg) = TempCluster::or_skip("map_elites_resumes_confirms_and_counter_picks") else {
        return;
    };
    let Setup {
        mut ledger,
        data,
        items,
        suite,
        suite_id,
    } = setup(&pg.conn_string());
    let ai = load_ai(&mut ledger, "pilot").unwrap();
    let ai_id = ai.record.id;
    let start = {
        let mut l = random(
            301,
            Some(Archetype::Strength),
            &items,
            &ItemPolicy::default(),
            &mut Rng::new(99),
        );
        l.name = "start".into();
        l
    };

    // Straight through: 3 generations.
    let p = params(3);
    let run_a = new_run(&mut ledger, &data, suite_id, &p, ai_id);
    let mut eval = Evaluator::new(
        &data.catalog,
        ai.clone(),
        &Mode::Jit,
        2,
        &suite,
        Cancel::new(),
    )
    .unwrap();
    let (full, fights) = {
        let mut search = Search::new(
            p.clone(),
            &mut eval,
            &items,
            &suite.builds,
            Some(start.clone()),
        )
        .unwrap();
        let mut reports = Vec::new();
        let status = search::run(&mut ledger, run_a, &mut search, &mut |r| {
            reports.push(r.clone())
        })
        .unwrap();
        assert_eq!(status, "done");
        assert_eq!(reports.len(), 3);
        assert!(reports[0].new_cells >= 1);
        assert_eq!(reports[0].candidates, 6, "start + 5 random builds");
        assert!(search.archive.len() >= 2);
        (archive(&search), search.state.fights)
    };
    assert!(fights > 0);
    let stored = store::elites(&mut ledger, run_a).unwrap();
    assert_eq!(stored.len(), full.len());

    // Two generations, then resumed from the ledger for the third: the same archive.
    let run_b = new_run(&mut ledger, &data, suite_id, &params(2), ai_id);
    {
        let mut search = Search::new(
            params(2),
            &mut eval,
            &items,
            &suite.builds,
            Some(start.clone()),
        )
        .unwrap();
        search::run(&mut ledger, run_b, &mut search, &mut |_| {}).unwrap();
    }
    let record = store::run(&mut ledger, run_b).unwrap();
    let state: State = serde_json::from_value(record.state).unwrap();
    assert_eq!(state.generation, 2);
    let rows = store::elites(&mut ledger, run_b).unwrap();
    let mut search = Search::new(p, &mut eval, &items, &suite.builds, Some(start.clone())).unwrap();
    search.restore(&rows, state).unwrap();
    search::run(&mut ledger, run_b, &mut search, &mut |_| {}).unwrap();
    assert_eq!(archive(&search), full);
    assert_eq!(search.state.fights, fights);

    // Confirmation of the best elite against the start.
    let (cell, best) = search
        .best()
        .map(|(c, e)| (c.to_owned(), e.loadout.clone()))
        .unwrap();
    let pool = search.pool().to_vec();
    drop(search);
    let confirm = ConfirmParams {
        max_pairs: 12,
        round: 6,
        pool_seeds: 1,
        ..ConfirmParams::default()
    };
    let c = search::confirm(&mut eval, &items, &cell, &best, &start, &pool, &confirm)
        .unwrap()
        .unwrap();
    assert!(c.head_to_head.pairs() >= 1 && c.head_to_head.pairs() <= 12);
    assert_eq!(c.pool.pairs(), pool.len() as u64);

    // Counter-pick: the start (base) and two elites, items only.
    let mine = vec![start.clone(), best.clone(), full_loadout(&rows)];
    let report = counter_pick(
        &mut eval,
        &items,
        &mine,
        &suite.builds,
        &CounterParams {
            seeds: 2,
            ..CounterParams::default()
        },
    )
    .unwrap()
    .unwrap();
    assert_eq!(report.matrix.len(), 3);
    assert_eq!(report.matrix[0].len(), report.opponents.len());
    assert!(
        report.candidates[1..]
            .iter()
            .all(|c| c.loadout.capital == start.capital)
    );
    assert!((0.0..=1.0).contains(&report.holdout_policy));
    assert!(!report.per_archetype.is_empty());
}

fn full_loadout(rows: &[store::EliteRow]) -> lab_loadout::Loadout {
    rows.last().unwrap().loadout.clone()
}
