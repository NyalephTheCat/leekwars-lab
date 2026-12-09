# Planning under an account's means

`lab plan` turns the loadout tools into a plan an account can actually carry out: it knows
what the account owns, what the market sells, what can be crafted, and that one copy of an
item is worn by one leek at a time. Code: `lab-loadout` modules `avail` (availability) and
`plan` (profiles, local search, pool test).

## Availability

| Rule | Model | Source |
|---|---|---|
| An equipped item leaves the farmer's inventory | **stock** = free inventory + copies worn by the account's leeks; each leek wearing an item needs its own copy | client `leek.vue` (`leek/add-weapon` then `remove-weapon` from the farmer) |
| Singletons (`singleton` items: every forgotten weapon, some schemes and potions) | at most one copy per farmer: never bought twice, never worn by two leeks of an account | game data `items[].singleton`; client `error_1009` ("all candidates are already equipped on other leeks of the farmer") |
| One forgotten weapon per leek | validator (`MAX_FORGOTTEN`) | client `error_weapon_two_forgotten` |
| What can be bought | the market listing (`market/get-item-templates`, `--market FILE`): weapons, chips, potions, hats. **Components and resources are not sold**: they are crafted or looted | API listing; without it, the game data's `market` + `buyable` flags |
| Crafting | the scheme item (kind 9, `params` = scheme id) must be owned (it is not consumed); ingredients owned, crafted or bought, recursively (depth 4); extra output kept | game data `schemes`; `item/craft` takes only the scheme |
| Prices | habs or crystals; the cheaper is taken, crystals valued at `--habs-per-crystal` (50 000: a restat potion costs 500 000 habs or 10 crystals) | market listing |
| Restat | any characteristic whose capital goes down needs a restat potion: an owned admin potion (item 58, same effect, not sold) first, else item 49 owned, crafted (scheme 36) or bought | `loadout/apply` `use_restat`; game data `potions` |
| Component slots | 8, `recovery_core` / `recovery_ram` take 3; a component whose slots no longer fit, counted in slot order, **gives nothing** (`Loadout::active_components`; such a "dead" piece is still worn: its copy is not free) | `leek/get-private` of the 20 leeks of 7 accounts, two snapshots (2026-12-09 morning and evening): `total_*` = characteristics bought + the live components, 40 of 40; counting every component, 3 mismatches (a ninth `propulsor`; `fan` and `core` after a recovery piece; a `recovery_core` at slots 9–11) |
| Exception stats | a stat a component's template lacks, added by an alteration, is *created* by that piece; **a leek may have each stat created by one of its components only**: `component/alter` refuses the attempt (409 `duplicate_exception_stat`, nothing spent; the preview does not check it), `leek/add-component` refuses the piece and `loadout/apply` skips it. Stats in the template (even negative) are not exceptions | 3 refusals (+life on `thokozani` of three leeks whose `core3` carried created life) after +life on SSD, gyroscope and obsidian plate (life in their templates) of the same leeks went through; client `leek.vue` ("une stat d'exception par poireau"), `item-history.vue` (pieces returned at the 3.01 rescale, reason `exception`) |

`Budget::acquire` promises one copy: a free copy, else the cheaper of crafting and buying;
Without a proposal, a leek keeps its loadout less its dead components (unequipping them frees
their copies). `check_account` checks a whole account's proposal at once — every target loadout validated,
copies counted across leeks (copies the targets keep are set aside before any craft can eat
them), the shortfall acquired from one shared budget (habs, crystals, resources), then one
restat potion per leek taking capital back — and lists the steps (ingredients first), the cost
and every problem.

```sh
lab plan acquire --inventory inv.json [--market listing.json] potion_restat core m_laser
lab plan check account.toml [--market listing.json] [--habs-per-crystal N] [--no-craft] [--no-buy]
```

An account file names the inventory and, per leek, the loadout worn now and the one proposed
(the same when omitted):

```toml
inventory = "inventory.json"      # {"habs", "crystals", "items": {"<item id>": quantity}}

[[leeks]]
name = "Leek1"
current = "now/leek1.toml"
target = "new/leek1.toml"
```

## Alterations

Alteration items (vitamins, alloys, boosters: `data.alterations`) add characteristics to one
component instance. Rules read from the game data and the official client's forge (facts
only): an alteration of family *a* on a component of family *c* (`component_families`, by
component id) adds `gains[stat][tier]` points, the tier given by `efficiency[a][c]` (×1, ×0.2,
×0.04 → tiers 0, 1, 2); TP, MP, cores and RAM only when the families match. The instance's
**charge** Σ delta × `weights[stat]` (deficits a quarter) never exceeds the component's
`capacity`. Alterations stay on the instance when it moves. Alteration items are neither sold
nor crafted (recycling a component gives some back): only owned ones can be used.

`lab plan alter ACCOUNT.toml --out-dir DIR [--leek NAME…]` shares the account's alteration items
evenly between its leeks and spends each share greedily (value of the stat for the leek's
damage profile per point of charge), assuming every attempt succeeds: an **upper bound** only.
Plan real attempts with `lab plan forge`.

## The forge

`lab-loadout::forge` models one **attempt** (`component/alter`) and plans them.

**Rules** (evidence: the official client's forge for the charge and the price; 2,391
`component/alteration-preview` responses on 72 instances of 43 components, 2026-12-09):

- an attempt takes 1 to `max_items` (8) alterations on one instance (`too_many_alterations`
  beyond); an indivisible stat off its family is refused (`indivisible_wrong_family`); its
  **power** is Σ points × weight and the charge after must not exceed the capacity
  (`fits: false`); the preview's `power`, `dose` and `habs_cost` match the local computation on
  every response (the habs round half up);
- an attempt that would make the piece **create** a stat (one its template lacks) that another
  component of the leek already created is refused (`duplicate_exception_stat`, see the table
  above); the planner leaves such recipes out, reserves a created stat for the first component
  it plans it on, and never alters a dead component;
- it costs round(L² × (1 + 2 × max(0, charge after / capacity))) habs, and the items and habs
  are spent **whatever the outcome** (API documentation; the workshop history shows failed
  attempts leaving the instance unchanged and the next one at the same odds);
- it succeeds (all its points), fails (nothing changes) or **breaks**: points are removed from
  the instance, spread over several stats and possibly below its base stats (the client's
  "creusée" state, floor at minus the capacity); the component is not destroyed. How many points
  a break removes is not published: the planner assumes the attempt's power (`--break-charge`);
- **odds**: when the charge after is at most **25 % of the capacity**, the server's success and
  break probabilities depend only on r = power / capacity, the stat's share s of the
  component's base power (Σ |points| × weight; a stat the component is made of is easier), the
  charge already on the instance and the number of stats — not on the dose, the instance or the
  account (1,424 previews, none at 0). Success is capped at 0.95, which a **repair** (a stat
  negative in the base, staying at most 0) always gets; break odds are a fixed multiple of failure
  odds (logit break = −5.2945 + s − logit success). Beyond 25 %, success is **0** (and breaks rise
  to about 1 %) unless the recipe's dose (Σ `number` × count) falls in the instance's hidden
  "metabolism" window (`optimal_dose`, different on every instance: 101 of 962 previews beyond
  25 % had a chance, the others 0 with 0.9–1.5 % break); inside it the same curve
  continues (success about 0.5 at 28 %, 0.4 at 34 %; an indivisible stat at 40–80 % of the
  capacity: 2–20 % success for 1.4–24 % break).

`forge::OddsModel` fits the first regime on single-stat recipes: held-out (5-fold by instance)
mean absolute error 0.002 on success (90th percentile 0.004), 0.00003 on break, and the same on
547 later previews of the worn components it was not fitted on; recipes with
several stats are lower (the shares do not add up) and are never proposed; its terms for a
charged instance come from one instance only. The plan therefore takes every first attempt's
odds from a **preview** of that attempt on that instance (`--previews`), and marks later
attempts on the same instance (priced by the model) "preview first".

`lab plan forge ACCOUNT.toml [--previews FILE] [--candidates-out FILE] [--out FILE]` builds the
single-stat recipes the account's alteration items allow on each worn component, values one
try as P(success) × Elo of the gain − P(break) × Elo of the points a break removes − items and
habs (`--habs-per-elo`, `--item-elo`), and repeats it up to `--max-tries` (stopping at a success
or a break). It proposes only tries with a break probability at most `--max-break` (2 %) and a
positive expected value, greedily by expected Elo per item under one stock, each component
moving to its state after a success (up to `--chain` attempts). Elo per point comes from
`--values` or the damage-profile heuristic times `--elo-per-unit` (calibrate it with a pool test
of the plan's gains). `--candidates-out` lists the first attempts worth previewing (model
estimates and recipes beyond the model) for a script to preview.

## Damage profiles

A profile names the characteristic damage scales with: **strength** (`EFFECT_DAMAGE`),
**magic** (poison), **science** (nova damage), **hybrid** (strength and magic, the damage
capital split evenly). `lab plan profile` builds one for a leek: the damage capital
(strength, magic, science — with `--restat`; otherwise only the unspent capital, which can go
to `--unspent-to <stat>` first) goes to the profile, the rest of the capital stays; damage
weapons and chips are re-picked among the leek's own items and what the account has free or
can get, newest first, preferring the profile's (one forgotten weapon at most); other chips and
the components stay. The account's cost of the result is printed.

```sh
lab plan profile account.toml --leek Leek1 --profile magic [--restat] [--keep-items]
                 [--unspent-to life] [--out leek1-magic.toml] [--market listing.json]
```

## Local search

`lab plan improve` searches around the worn loadout within what the account allows: spend
unspent capital, swap weapons, chips and components for available items, move capital with
`--restat`. Each round, neighbours and the incumbent play the same opponents and seeds; the
best neighbour replaces the incumbent only if it also wins a re-match on fresh opponents. Its
scores are biased upward and noisy: the result is a candidate for the pool test, never a
verdict.

## Pool test

```sh
lab plan test --ai verdant --opponent-ai main --pool SUITE --base now.toml --candidate new.toml
              [--elo0 0 --elo1 20 --alpha 0.05 --beta 0.05] [--one-sided] [--max-pairs 2000]
              [--level-gap 10] [--label TEXT] [--plugin]
```

Each step draws an opponent of the pool (within `--level-gap` levels) and a seed; the candidate
and the base each play that opponent on that seed, on both sides. Per side, candidate's points
− base's points + 1 is a pentanomial outcome (0 … 2), fed to the lab's sequential test (two
observations per drawn opponent: they share the opponent and seed, so the error rates are
slightly optimistic). The bounds are given in **pool Elo**: the gain of a change is the Elo of a
score of ½ + (p_c − p_b), p the mean score against the pool, and H0/H1 are converted to the
paired scale (pool Elo +20 is about +10 there). With bounds this close the log-likelihood ratio
grows by at most ~0.03 per observation, so even a large gain needs about 110 observations to
be decided. Runs are stored as `validate` loadout runs (migration 5): parameters (both loadouts,
the opponent AI), the verdict, the gain with its interval, and both builds' scores against the
pool.

### Farmer and team fights

```sh
lab plan test … --fight-type farmer|team --pool SUITE [--ally FILE]… [--ally-builds FILE]
              [--slot N] [--synthetic-sides 200]
```

A build that wins solo fights can weaken a farmer or a team: the same test is played with
**sides**. Our side is the leek under test in slot `--slot` among its allies (`--ally`: loadout
files; `--ally-builds`: suite `[[builds]]` of final characteristics, e.g. teammates of other
farmers as a fight record gives them); the candidate side and the base side differ by that one
leek. The opponents are **real compositions** of the pool suite (`compositions`, see
[Suites](suites.md)) whose mean level is within `--level-gap` of our side's (the nearest ones
otherwise); a suite without compositions gives `--synthetic-sides` sides of one near-level build
per leek of ours. Each step draws one opponent side and a seed; both of our sides play it on
both sides of the map (farmer: one farmer per side; team: one farmer per leek), our AI driving
every leek of ours. The gain is in pool Elo **of the side** in fights of that type. Stored like
a solo test, with the fight type, the allies and the slot.

A plan keeps a change for a leek only if it is not weaker in any fight type the leek plays (its
history), and reports each type's gain and interval.

`--opponent-ai` drives the opponents with another AI. With one AI on both sides, mirror fights
of some AIs are mostly draws (verdant against itself: 60–90 % draws at levels 36 to 177,
against 3–5 % in real garden fights), which hides every difference between builds.

## Re-optimising a leek

After a level-up the manager stops the leek's fights and asks the lab what to change, for the
fight types the leek plays. `lab-loadout::reoptimize` is the entry point (additive: nothing
else changes):

```rust
use lab_loadout::reoptimize::{reoptimize_leek, candidates, LeekState, AccountState,
                              FightSetting, ReoptimizeOptions, Reoptimization, Tier};

let leek = LeekState { name, loadout };              // worn now, at the new level
let account = AccountState { inventory, others, prices }; // free items, habs, crystals,
                                                     // potions; other leeks as worn; market
let settings = [FightSetting { kind: FightKind::Team, opponents, allies, slot, weight: 0.7 }, …];
let r: Reoptimization = reoptimize_leek(&mut eval, &items, &leek, &account, &settings,
                                        &ReoptimizeOptions::default())?.unwrap();
// r.proposals[i]: Candidate { tier, label, loadout, restat, steps, habs, crystals, forge },
//                 screening / validation: Vec<TypeResult { kind, gain (Elo ± CI), verdict }>,
//                 score, validated;   r.recommended: Option<usize>;  r.notes;  r.fights
```

- **Tiers.** `Spend` (default): the unspent capital to each of `destinations`, with the worn
  items or with weapons and chips re-picked among the items the account owns free — no
  purchase, no craft, no restat. `Purchases` (`purchases`, `habs_cap`), `Restat` (`restat`: one
  build per damage profile; an owned admin potion first) and `Forge` (`forge`: a plan of
  attempts priced by the odds model, each to preview before applying) are options, returned as
  separate proposals. Every candidate passes the account check (copies, singletons, one budget).
- **Fights.** Each candidate plays the worn loadout in every `FightSetting` (solo pools,
  farmer and team compositions with the leek's allies and slot) for `screening_pairs`
  observations; with `validation_pairs` > 0 the best of each tier plays again on fresh seeds
  (sequential test, `test`). A proposal is **validated** when that run is stronger in some type
  and not weaker in any; `recommended` is the first validated proposal in tier order (screening
  only: the best one with a positive weighted gain and no type below 0). Deterministic given the
  options' seed.
- **With or without a ledger.** It needs only an `Evaluator`: `eval::ai_from_source` builds the
  pilots from source files (no PostgreSQL) and `eval::default_settings()` gives garden fights of
  64 turns, for a quick answer (`Mode::Plugin` for speed). With the ledger, `eval::load_ai`
  loads the pilots by name and the caller may store each validation as `lab plan test` does
  (`store::create_run`, kind `validate`).
- `candidates` alone lists the changes without a fight (what a level-up makes possible).

## Limits

- Farmer and team tests replace one leek of a side; changes to several leeks of one side are
  tested one at a time (allies keep their worn builds). Opponent compositions are those of the
  suite (real sides of real fights, or synthetic when none).
- Opponents are suite builds (final characteristics) driven by one AI, not their own AIs.
- Item alterations stay with their component instance; a component moved to another leek
  keeps none.
- `lab plan alter` assumes every attempt succeeds (an upper bound); `lab plan forge` uses the
  server's previews, but the amount a break removes is an assumption.
- The market listing is a snapshot: prices and the restat potion count must be refreshed before
  applying a plan.
