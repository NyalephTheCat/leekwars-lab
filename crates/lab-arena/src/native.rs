//! Native AIs (`lab-search`) in the arena (`docs/search.md`, B-023).
//!
//! An AI reference `native:<spec>` (`native:beam:width=8`) names a native AI. The ledger keeps
//! it as a *pseudo-bundle*: one file, `native.toml`, holding the canonical specification, the
//! hash of `lab-search`'s sources and the engine version key, with language version 0 (no
//! LeekScript AI has it). Its hash therefore changes with the search code and the engine, so
//! results are versioned like the LeekScript AIs'; it is named `native-<spec>` (a movable tag,
//! like every name). Fights with a native side run through
//! [`leekwars_ls::run_fight_with_natives`]: its entities (and their summons) are played by the
//! native AI, each run's cost recorded as its operations is the time it took in microseconds.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Instant;

use lab_ledger::{AiBundle, AiRecord, EngineVersion, Ledger};
use lab_search::Spec;
use leekwars_batch::{AiMode, Batch, Control, FightSummary, Outcome};
use leekwars_engine::catalog::Catalog;
use leekwars_engine::fight::Fight;
use leekwars_engine::map::EntityId;
use leekwars_engine::turn::Controller;
use leekwars_ls::NativeAis;
use leekwars_scenario::Scenario;

use crate::Error;
use crate::runner::LoadedAi;

/// Prefix of native AI references.
pub const PREFIX: &str = "native:";
/// The pseudo-bundle's only file (and entry).
pub const ENTRY: &str = "native.toml";
/// The pseudo-bundle's language version.
pub const VERSION: u8 = 0;

/// The pseudo-bundle of a native AI for this build.
pub fn bundle(spec: &Spec, engine: &EngineVersion) -> AiBundle {
    let text = format!(
        "# A native AI of lab-search (not LeekScript): its specification and the builds it \
         was recorded with.\nspec = \"{spec}\"\nlab_search = \"{}\"\nengine = \"{}\"\n",
        lab_search::SOURCE,
        engine.key()
    );
    AiBundle {
        files: [(ENTRY.to_owned(), text)].into(),
        entry: ENTRY.to_owned(),
        version: VERSION,
        strict: false,
    }
}

/// Whether a ledger AI is a native pseudo-bundle.
pub fn is_native(record: &AiRecord) -> bool {
    record.entry == ENTRY && record.version == VERSION
}

/// The ledger name of a native AI given as `spec` (as typed): `native-` and the spec with
/// `:`, `,` and `=` turned into `-` (64 characters at most).
pub fn name(spec: &str) -> String {
    let body: String = spec
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let mut n = format!("native-{body}");
    n.truncate(64);
    n.trim_end_matches('-').to_owned()
}

fn field<'t>(text: &'t str, key: &str) -> Option<&'t str> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"'))
    })
}

/// The specification of a loaded native AI (`None` for a LeekScript AI).
pub fn spec_of(ai: &LoadedAi) -> Option<Spec> {
    if !is_native(&ai.record) {
        return None;
    }
    Spec::parse(field(ai.ai.files.get(ENTRY)?, "spec")?).ok()
}

fn loaded(record: AiRecord, bundle: AiBundle) -> Result<LoadedAi, Error> {
    let ai = leekwars_scenario::Ai {
        entry: Some(bundle.entry),
        files: bundle.files,
        code: None,
        version: bundle.version,
        strict: bundle.strict,
    };
    let source = ai.source().map_err(|e| Error::Ai(e.to_string()))?;
    Ok(LoadedAi { record, ai, source })
}

/// Stores (or finds) the pseudo-bundle of `native:<spec>` and loads it.
pub fn load_reference(
    ledger: &mut Ledger,
    engine: &EngineVersion,
    spec_text: &str,
) -> Result<LoadedAi, Error> {
    let spec = Spec::parse(spec_text).map_err(|e| Error::Ai(e.to_string()))?;
    let bundle = bundle(&spec, engine);
    let (record, _) = ledger.put_ai(&bundle, Some(&name(spec_text)), None)?;
    loaded(record, bundle)
}

/// Loads a native pseudo-bundle found in the ledger; refused when it was recorded with another
/// build of the search code or the engine (its results would not be this build's).
pub fn load_record(
    record: AiRecord,
    bundle: AiBundle,
    engine: &EngineVersion,
) -> Result<LoadedAi, Error> {
    let text = bundle.files.get(ENTRY).cloned().unwrap_or_default();
    let spec = field(&text, "spec").unwrap_or_default().to_owned();
    if field(&text, "lab_search") != Some(lab_search::SOURCE)
        || field(&text, "engine") != Some(engine.key().as_str())
    {
        return Err(Error::Ai(format!(
            "native AI `{}` was recorded with another build of lab-search or the engine; \
             use `{PREFIX}{spec}` to record it for this build",
            record.label()
        )));
    }
    Spec::parse(&spec).map_err(|e| Error::Ai(e.to_string()))?;
    loaded(record, bundle)
}

/// The native AIs of one fight: a controller per engine team that has one.
struct Sides {
    controllers: [Option<Box<dyn Controller>>; 2],
    /// Engine team of each starting entity.
    teams: Vec<usize>,
}

impl Sides {
    fn timed(&mut self, team: usize, f: impl FnOnce(&mut dyn Controller)) -> i64 {
        let Some(c) = self.controllers.get_mut(team).and_then(Option::as_mut) else {
            return 0;
        };
        let start = Instant::now();
        f(c.as_mut());
        i64::try_from(start.elapsed().as_micros()).unwrap_or(i64::MAX)
    }
}

impl NativeAis for Sides {
    fn plays(&self, entity: EntityId) -> bool {
        self.teams
            .get(usize::from(entity.0))
            .and_then(|&t| self.controllers.get(t))
            .is_some_and(Option::is_some)
    }

    fn play_turn(&mut self, fight: &mut Fight<'_>, entity: EntityId) -> i64 {
        let team = fight.entity(entity).team;
        self.timed(team, |c| c.play_turn(fight, entity))
    }

    fn awaken(&mut self, fight: &mut Fight<'_>, plant: EntityId, trigger: EntityId) -> i64 {
        let team = fight.entity(plant).team;
        self.timed(team, |c| c.awaken(fight, plant, trigger))
    }
}

/// Plays one scenario whose sides `natives` names are played by native AIs (side `k` is the
/// scenario's team `k`).
pub fn play_one(
    scenario: &Scenario,
    natives: &[Option<Spec>; 2],
    catalog: &Catalog,
    mode: &AiMode,
) -> Outcome {
    let start = Instant::now();
    let prepared = match scenario.prepare(catalog, matches!(mode, AiMode::Jit)) {
        Ok(p) => p,
        Err(e) => return Outcome::Failed(e.to_string()),
    };
    let mut setup = prepared.setup;
    for (fid, &team) in prepared.teams.iter().enumerate() {
        if natives.get(team).is_some_and(Option::is_some)
            && let Some(e) = setup.entities.get_mut(fid)
        {
            e.ai = None;
        }
    }
    let mut sides = Sides {
        controllers: [0, 1].map(|t| natives[t].as_ref().map(lab_search::build)),
        teams: prepared.teams,
    };
    let plugins = match mode {
        AiMode::Plugins(p) => Some(p),
        _ => None,
    };
    let played = catch_unwind(AssertUnwindSafe(|| {
        leekwars_ls::run_fight_with_natives(&setup, plugins, &mut sides)
    }));
    match played {
        Ok(out) => {
            let mut summary = FightSummary::from_output(scenario, &out);
            summary.elapsed = start.elapsed();
            Outcome::Done(summary)
        }
        Err(_) => Outcome::Failed("fight with a native AI panicked".into()),
    }
}

/// [`play_one`] for every scenario over a batch's workers; outcomes in input order.
pub fn play(
    batch: &Batch,
    scenarios: &[Scenario],
    natives: &[[Option<Spec>; 2]],
    catalog: &Catalog,
    mode: &AiMode,
    control: &Control<'_>,
) -> Vec<Outcome> {
    let jobs: Vec<(&Scenario, &[Option<Spec>; 2])> = scenarios.iter().zip(natives).collect();
    batch
        .map(&jobs, control, |(s, n)| play_one(s, n, catalog, mode))
        .into_iter()
        .map(|o| o.unwrap_or(Outcome::Cancelled))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_bundles() {
        assert_eq!(name("beam:width=8"), "native-beam-width-8");
        assert_eq!(
            name("mcts:iters=2000,plans=4"),
            "native-mcts-iters-2000-plans-4"
        );
        let engine = EngineVersion {
            components: serde_json::json!({"x": 1}),
        };
        let spec = Spec::parse("beam:width=8").unwrap();
        let a = bundle(&spec, &engine);
        assert_eq!(
            a.hash(),
            bundle(&Spec::parse("beam:width=8,depth=12").unwrap(), &engine).hash()
        );
        assert_ne!(
            a.hash(),
            bundle(&Spec::parse("beam:width=4").unwrap(), &engine).hash()
        );
        let other = EngineVersion {
            components: serde_json::json!({"x": 2}),
        };
        assert_ne!(a.hash(), bundle(&spec, &other).hash());
        assert_eq!(
            field(&a.files[ENTRY], "spec"),
            Some(spec.to_string().as_str())
        );
    }
}
