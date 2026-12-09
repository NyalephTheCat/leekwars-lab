# Loadouts

`lab-loadout` models what a leek equips, checks it against the game rules, reads loadouts of
real leeks, generates valid builds, searches for strong ones (MAP-Elites) and picks which
loadout to wear against which opponent (counter-pick). Every fight is driven by **one fixed AI
on both sides**: the builds are what is compared.

## The model

A loadout is a **level**, the **capital spent on each characteristic** (not characteristic
values), **weapons** (item ids, in the order the AI sees them), **chips** (chip ids, equal to
their item ids) and **components** (item ids, the fight records' `template`), each with the
**alteration delta** of that instance. Hats, skins and the farmer have no effect on fights; the
AI is chosen separately. Final characteristics = base of the level + what the capital buys +
bonuses (template and delta) of the components within the 8 slots: what the engine receives
(B-011, B-027).

Files are TOML (or JSON, the same fields). Items are ids or names: the weapon, chip or
component name (`m_laser`, `plasma`, `core3`) or the item name (`weapon_m_laser`).

```toml
name = "strength"
level = 301
weapons = ["m_laser", "rifle", "katana", 47]
chips = ["plasma", "shock", "chip_helmet"]

[capital]            # capital per characteristic: life strength wisdom agility resistance
life = 250           # science magic frequency cores ram tp mp
strength = 700
tp = 525
mp = 120

[[components]]
item = "core3"
delta = { wisdom = 4 }   # optional: alteration of this instance
```

`lab loadout show <file> --format official` prints the game's own import format
(`leek-wars-loadout`, version 1: items by item name, capital per characteristic, no level);
`--format build` prints the suite `[[builds]]` entry (final characteristics), so a loadout can
join any suite.

## Rules

| Rule | Value | Source |
|---|---|---|
| Capital of a level | `50 + 5 (L − 1) + 45 ⌊L / 100⌋`, + 95 at 301 (1780) | `leekwars_data::rules::total_capital` (client `capital.ts`) |
| Base characteristics | life `100 + 3 (L − 1)`, TP 10, MP 3, frequency 100, cores 1, RAM 6 | `rules::base_stats` |
| Price tiers | life 4 / 3 / 2 points per capital (from 0, 1000, 2000 bought); main characteristics 2 per capital to 200, 1 to 400, then 2 then 3 capital per point; TP 30, 35 … 100; MP 20, 40 … 180; cores and RAM 20, 30 … 100; frequency 1 | `rules::tiers` (client `costs.ts`); tiers count only capital-bought points |
| Weapon slots | 2 below level 100, 3 below 200, 4 from 200 | client `group.vue`, server `max_weapons` |
| Forgotten weapons | at most one per leek | client `leek.vue` (`error_weapon_two_forgotten`) |
| Chip slots | one per point of **total** RAM (base, capital, components) | client `leek.vue`; the engine drops chips beyond RAM |
| Component slots | 8; `recovery_core` and `recovery_ram` take 3 each; past the 8 (in slot order) a worn component gives nothing | client `leek.vue`, generator `LoadoutClass.java`; site totals ([Planning](plan.md)) |
| Exception stats | a stat an alteration adds to a component whose template lacks it is created by that piece; each stat is created by one component of a leek at most (`duplicate_exception_stat`) | server refusals, client `leek.vue` ([Planning](plan.md)) |
| Items | each at most once; item level ≤ leek level (components: their item's level) | client `leek.vue` |
| Obtainable | buyable (habs or crystals), on the market, or the result of a crafting scheme | game data `items` and `schemes` |

The validator reports, with the numbers involved: level out of range, capital over the level's
(`capital: 1852 assigned but a level-301 leek has 1780 (72 over)`), capital assigned that buys
nothing (`tp: 50 capital assigned but only 30 buys points (the next purchase costs 35); 20
wasted`, a warning), capital left unspent (warning), unknown items, item levels, duplicates,
weapon, chip and component slots (naming the components that give nothing), two forgotten
weapons, two components creating the same stat, unobtainable items (a warning, an
error with `--obtainable`) and a final life below 1.

## Real leeks

`lab loadout import` reads a fight record (`fight/get`: every leek of `data.leeks` with its
`equipment`, or `--leek <entity id>`), a `leek/get` response (`total_<stat>` preferred to
`<stat>`; weapons, chips and components as ids or `{template}` objects), an official loadout
(with `--level`), or a whole fight corpus folder.

Records give final characteristics, not capital. The importer infers the capital of each
characteristic from final − base − components (templates plus the deltas the record lists),
priced with the tiers. When that difference is not reachable by purchases (life comes by 4,
so 498 points are not), or is negative, it keeps the closest loadout below and reports the
**residual**: characteristics the rules as modelled do not explain.

On the private corpus (2,196 distinct equipped leeks of real fights, levels 1 to 301), **2,131
(97 %) are reproduced exactly by a valid loadout**. No leek breaks a slot, level, duplicate,
forgotten-weapon or obtainability rule. The 65 others all have components listed **without**
any instance delta, and are either a few points off a purchase step (41) or over the level's
capital (64), by amounts a missing alteration explains: one public fixture leek has agility
+1 and 72 capital too many, exactly what +36 magic from an altered component would cost. So
the evidence points at records that omit some component alterations rather than at a wrong
rule; the public fixtures (the generator's anonymised replays) show the same thing on 2 of
their leeks, and the tests pin it.

## Generators

`lab loadout random --level N [--archetype A]` draws valid loadouts. An **archetype**
(`strength`, `magic`, `science`, `agility`, `wisdom`, `tank`, `balanced`) gives capital shares
(TP about a quarter, MP, the main characteristic, life…) with ±40 % noise, and item
preferences: weapons and chips are weighted by the characteristics their effects scale with
(damage → strength, poison and shackles → magic, heals → wisdom, shields → resistance, buffs
and nova → science, damage return → agility), components by what their bonuses are worth in
capital for the archetype, and newer items a little more.

Every generated loadout goes through **repair** (drop unknown, too-high, duplicated and, by
default, unobtainable items; one forgotten weapon; cut weapons, components and chips to their
slots; round each characteristic's capital down to what it buys; take back purchases from the
largest characteristic until the capital fits) and **fill** (spend what is left one purchase
at a time, by the archetype's shares; life, at 1 capital, takes the scraps) — B-012. **Mutation**
moves 3–18 % of the capital between characteristics, swaps or adds a weapon, re-draws chips, or
swaps a component (one to three changes); **crossover** takes each characteristic's capital
from one parent and draws items from both. The tests check that thousands of random builds,
mutants and children at levels 1 to 301 validate with no warning (all capital spent).

## Search (MAP-Elites)

```sh
lab loadout search --ai verdant --level 301 --pool duel-public --start mine.toml \
    [--generations 20] [--budget FIGHTS] [--initial 24] [--batch 16] [--opponents 8] \
    [--seeds 2] [--seed 1] [--archetype …] [--top 3] [--confirm-pairs 1000] [--out DIR] \
    [--jit | --plugin] [--threads N]
lab loadout search --resume RUN [--generations G] [--budget F]
lab loadout runs
lab loadout elites RUN [--top K] [--out DIR]
```

- **Archive**: one elite per behaviour cell: main characteristic family (the largest of
  strength, magic, science, agility, wisdom, resistance) × range profile (mean maximum range
  of the weapons — or damaging chips without weapons —: short < 6, mid 6–8, long > 8) × pace
  (MP / TP: static < 0.24, even ≤ 0.30, mobile). 54 cells.
- **Fitness**: mean score against the pool (the suite's builds within `level_gap` levels; the
  nearest level otherwise), paired fights with the builds swapped between sides and one AI
  on both.
- **Generations**: generation 0 is the starting build and `initial` random builds cycling
  through the archetypes; later ones `batch` offspring of elites drawn uniformly (crossover
  with probability 0.25, then mutation). Each generation draws `opponents` from the pool and
  `seeds` fight seeds from the run seed and the generation number: **every loadout scored in a
  generation plays the same fights**. A candidate takes a cell if it is empty or if it beats
  the cell's elite *on those same fights* (the elite is re-scored with the candidates); an
  elite that holds adds that score to its own, so long-lived elites carry many pairs.
- **Ledger**: the run, its parameters, and after every generation its state, the changed
  cells and every evaluation (one transaction): a search interrupted (Ctrl-C) or finished can
  be resumed with `--resume`, which refuses another data or engine version (B-005), and gives
  the same archive as an uninterrupted run (tested).
- **Confirmation**: the best elites against the starting build (or, without one, the best
  build of generation 0): a two-sided sequential match head to head (pentanomial GSPRT, Elo 0
  against 20, B-007; cut at the deciding pair, B-008), and both builds' scores against the pool
  on fresh seeds. A search's archive scores are biased upward (the best of noisy scores); the
  confirmation is what to trust (B-013).

## Counter-pick

```sh
lab loadout counter --ai verdant --mine now.toml alt1.toml alt2.toml --pool private-solo \
    [--seeds 8] [--with-capital] [--level-gap 20]
```

The first loadout is the base (worn now). By default only **items** change: each other
loadout's weapons, chips and components go on the base's capital (switching items is free in
the game; moving capital costs a restat potion), repaired if they no longer fit (e.g. chips
over RAM) with a note. `--with-capital` plays the loadouts as they are and flags those needing
a restat.

Every loadout plays every near-level opponent on common seeds. Output: the **matrix** (mean
score of each loadout against each opponent, opponents labelled with their archetype, the
best loadout per opponent) and a **recommendation per opponent archetype**: chosen on half of
the seeds, scored on the other half, next to the best single loadout and the base on that
same held-out half — so a recommendation that only fits noise shows up as no better than the
single best (B-014).

## Example

On the public suite (`duel-public`, four level-301 builds), verdant piloting every fight,
starting from the strength leek of the generator's public solo replay (imported with
`lab loadout import`): 6 generations (12 random builds, then 8 offspring each, every
opponent, 2 seeds), 1,232 fights, 23 of the 54 cells filled. The best elite (strength, mid
range) beat the start head to head, +127 ± 50 Elo after 53 pairs (SPRT: stronger), and
scored 0.83 against the pool on fresh seeds where the start scored 0.59; the runner-up was
not different from the start. A counter-pick of the start and the two elites (items only,
6 seeds per opponent) picked the first elite against strength and magic opponents and the
second against the science one: 0.71 on the held-out seeds, against 0.69 for the best single
loadout and 0.56 for the base. Small numbers, one pilot: an illustration, not a result.

## Ledger tables (migration 3)

| Table | Content |
|---|---|
| `loadouts` | loadouts by content hash (label left out), level, JSON |
| `loadout_runs` | search or counter-pick: AI, pool suite, level, data and engine versions, parameters, resumable state, status, summary |
| `loadout_elites` | the archive of a search: cell, elite, descriptor, accumulated points, pairs and full score, generation it entered |
| `loadout_scores` | every evaluation: generation (−1: confirmation), loadout, opponent (null: the whole sample), pairs, points, W/D/L |

## Limits

- One AI pilots every fight: a search can find builds that exploit that AI's blind spots. Run
  the confirmation with other AIs too (`lab match` on a suite holding the builds).
- Real opponents are suite builds (final characteristics), so their own AIs are not modelled.
- Solo fights only; descriptors are coarse and fixed.
- Ownership (inventory, habs, crafting costs) is not modelled by the search: "obtainable"
  means a player can get the item, not that the account has it. `lab plan` adds it
  ([Planning under an account's means](plan.md)).
