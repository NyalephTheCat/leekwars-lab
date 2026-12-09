# Native search AIs

`lab-search` holds AIs written in Rust instead of LeekScript. They play through the fight
engine's step API (generator `docs/step.md`): list the legal actions, try them on copies of the
fight, step the copies across turns — the opponents' included — and play the best choice on the
real fight. In the arena they are ordinary contestants: `lab match native:beam verdant …`.

## The AIs

| Spec | What it does |
|---|---|
| `rush` | Scripted, no search: heal below 40 % life, attack the nearest enemy with the item of highest mean damage that reaches it (equipping a weapon if needed), walk once toward the nearest cell from which that item reaches it. The opponent model and rollout policy of the searches. |
| `greedy` | One action at a time: every cast that changes something (and every weapon change together with the shot it allows) is tried on a copy; the one with the best evaluation is played, if it gains. When nothing gains, one walk as `rush` does. |
| `beam:width=8,depth=12,nodes=20000` | Beam search over the turn's action sequences (below). |
| `mcts:iters=2000,plans=6,horizon=2` | Monte-Carlo search over whole turn plans with rollouts across turns (below). |

A specification is `name[:key=value,…]`; missing parameters take their defaults and the
canonical form lists them all, sorted (`beam:danger=60,depth=12,ms=0,nodes=20000,seed=0,…`).
Every AI takes `seed`; `greedy`, `beam` and `mcts` take the evaluation weights `danger` and
`threat` (percent).

| Parameter | AIs | Default | Meaning |
|---|---|---|---|
| `width` | beam, mcts | 8, 6 | states kept per depth |
| `depth` | beam | 12 | actions per plan at most |
| `nodes` | beam, mcts | 20 000, 12 000 | states evaluated per search at most |
| `iters` | mcts | 2000 | rollouts per turn |
| `plans` | mcts | 6 | candidate turn plans |
| `horizon` | mcts | 2 | rounds simulated after the turn |
| `explore` | mcts | 50 | UCB1 constant (percent) |
| `ms` | beam, mcts | 0 | time cap per search (0: none) |

## Evaluation

In life points, from the AI's team's side (`lab_search::eval`):

- **effective life** of every living entity, allies counted positively and enemies negatively,
  summons at 40 %: life divided by what the relative shield lets through, plus twice the
  absolute shield, plus 80 % of the life the poisons on it will still take (or heals over time
  give), three turns at most;
- **deaths**: a quarter of a dead leek's max life;
- **threat** (weight `threat`, 30 %): for each ally, the damage it can deal next turn to its best
  target — its full TP spent on its items by damage per TP (weapons, chips off cooldown, uses
  per turn), scaled by its characteristics (strength, magic for poisons, science for nova
  damage, power), reduced by the target's shields, at most the target's effective life — times
  a reach factor: 1 within MP + the best item's range, halving every two cells beyond;
- **danger** (weight `danger`, 60 %): the same for every enemy against us, subtracted. Danger
  weighs more than threat because the enemies play first after our turn;
- a won fight is worth +10⁶ (sooner is better), a lost one −10⁶.

Line of sight, the remaining duration of buffs and shields, and what summons will do are left
out: the searches see them as far as they look.

## Beam search

From the turn's state, each depth expands every kept state by its legal actions
(`Legal::PRUNED`: casts that hit nobody are dropped; a weapon change is expanded together with
each shot of that weapon, so that equipping is judged by what it allows), evaluates the
children, drops states already met (a signature of positions, life, TP/MP, weapons, effects,
cooldowns) and keeps the `width` best plus the best walks up to a quarter of the width, so that
walking before attacking survives a depth where attacking from here looks better. Ending the
turn is possible anywhere: the plan is the best state met. Up to `depth` actions, `nodes`
children evaluated.

The plan is played on the real fight action by action; when reality leaves it — an action
refused, or someone died (a kill the simulation did not have, or the other way round) — the
AI searches again from there, at most eight times per turn.

## Monte-Carlo search

The root's moves are whole turn plans: the `plans` best distinct plans of a beam search
(`width`, `nodes`). Each iteration picks a plan by UCB1 (values in (0, 1), constant
`explore`), plays it on a copy of the fight, ends the turn, and lets `rush` play every entity —
the opponents and our own later turns — for `horizon` rounds through the step API's
`advance`; the state reached is evaluated and squashed (`1 / (1 + e^(−v / s))`, `s` half the
leeks' total max life). After `iters` iterations the plan with the best mean is played; if
reality leaves it, the rest of the turn is played by beam search. This is a depth-one tree
over turn plans with rollouts across turns (opponents modelled by the cheap policy), not a
full tree over single actions: plans are what the turn's evaluation is good at proposing,
rollouts what judges them over the next turns.

## Determinism and fairness

- Searches run on snapshots of the fight whose random generator is replaced by one seeded from
  the AI's `seed`, the turn, the entity and the search step (B-024): the real generator's next
  draws are the coming critical hits and damage rolls, which a LeekScript AI cannot know. Each
  rollout of the Monte-Carlo search draws differently.
- Given its `seed`, an AI plays the same fight the same way: a fight still depends only on its
  scenario, so matches give the same results on any number of threads (B-008). A time cap
  (`ms`) breaks this and is off by default.
- Native AIs see what the fight functions show LeekScript AIs (every entity's characteristics,
  items, cooldowns, effects), no more. They have no operation budget: their cost is reported
  as time.

## In the arena

`native:<spec>` is accepted by `lab match` and by `Arena::load_ai`; `scorecard` and `matrix`
take the name it is recorded under (`native-<spec>`). The
ledger keeps a native AI as a pseudo-bundle (B-023): a single `native.toml` file holding the
canonical specification, the hash of `lab-search`'s sources and the engine version key, with
language version 0. Its hash changes with the search code and the engine, so results are
versioned like those of LeekScript AIs; it is named `native-<spec>` (`native-beam-width-8`), a
movable tag like every name, and loading it by name or hash is refused when it was recorded
by another build (`native:<spec>` records it for this one).

Fights with a native side run through `leekwars_ls::run_fight_with_natives`: the native AI
plays its side's entities and their summons, the other side's LeekScript AI runs as usual. For
a native AI, the "operations" of a run in the ledger and in reports are the microseconds it
took (B-025): `ops/turn` in `lab match` is its time per turn. Native AIs play on the
coordinator only (not with `--distributed`) and need no plugin.

## Results

Against verdant (`verdant-next`), 150 fixed pairs (300 fights) per match, verdant from native
plugins, 12 threads on a loaded machine (times per turn are inflated accordingly), 2026-12-09.
Elo of the native AI with its 95 % interval; time per native turn.

| AI | `duel-public` W/D/L | Elo | ms/turn | private solo suite: Elo | ms/turn |
|---|---|---|---|---|---|
| `greedy` | 56/27/217 | −208 [−248, −173] | 2.2 | −95 [−126, −66] | 1.5 |
| `beam` (width 8) | 14/189/97 | −99 [−117, −81] | 28 | −58 [−82, −36] | 19 |
| `mcts` (2000 iterations) | 9/202/89 | −95 [−113, −77] | 70 | −73 [−98, −49] | 147 |

The searches lose to verdant but much less than the greedy baseline; most of their fights are
draws at the turn limit: the evaluation's danger term makes them keep out of reach once ahead
or level, and verdant does the same. Against each other (engine-only survey, three public
builds, 72 fights each): `greedy` beats `rush` 71–0 (1 draw), `beam` beats `greedy` 32–6 (34
draws), `mcts:iters=300` beats `greedy` 30–2 (40 draws). Next: a stronger evaluation (line of
sight, buff durations, tuned weights through the tuner), a tree below the root plans, and a
rollout policy better than `rush`.
