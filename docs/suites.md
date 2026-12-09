# Suites

A suite says what an evaluation is played on. It is a TOML file, versioned with the repo it
lives in: public examples in this repo (`suites/`), suites built from private data in
`leekwars-private/suites/`.

```toml
name = "duel-public"            # the ledger keeps every version under this name
description = "…"
fight_type = "solo"             # solo | farmer | team
team_size = 1                   # leeks per side (solo: 1; farmer and team: default 4)
context = "garden"              # fight context
max_turns = 64
seed = 1                        # base seed of the pair derivation
pairing = "near-level"          # random | mirror | near-level
level_gap = 20                  # near-level: side 2 within this many levels of side 1
data = "22e5a5835edc33d0"       # optional: required game data master_version

[[builds]]                      # listed builds (any number)
name = "strength-tank"
level = 301
life = 2620
tp = 24
mp = 6
strength = 635
# wisdom, agility, resistance, science, magic, frequency, cores, ram …
weapons = [117, 47, 180, 107]   # item ids
chips = [8, 9, 16, 22]

[draw]                          # builds drawn from real fights (optional)
corpus = "data/fights"          # relative to $LEEKWARS_PRIVATE, or absolute
fight_types = ["solo"]          # which fights to read leeks from (default: the suite's)
min_level = 1
max_level = 301
limit = 200                     # distinct builds kept, evenly spaced over the corpus
```

Build fields default to the scenario format's (level 1, 100 life, 10 TP, 3 MP, frequency 100,
1 core, 6 RAM). Drawn builds take each real leek's characteristics and equipment as its fight
record gives them; duplicates are dropped.

## Resolution and versions

`lab suite add <file>` **resolves** the suite — draws its builds — and stores the result (every
build explicit) under the SHA-256 of its canonical JSON. A suite version never changes; adding an
edited file creates a new version, and old matches keep pointing at the one they used. Names
resolve to the latest version; `#id` and hash prefixes pick a specific one.

## Pairs

Pair `k` is derived from the base seed and `k` only (SplitMix64): the engine seed (the map,
start cells and every random draw of the fight follow from it) and the build of every slot:

- `random`: every slot drawn from the pool;
- `mirror`: side 2 gets side 1's builds (the purest AI comparison);
- `near-level`: side 2's slot `k` drawn among builds within `level_gap` levels of side 1's slot
  `k` (the nearest level when there is none), like garden matchmaking.

Both fights of the pair use the same seed and builds; only the AIs swap sides. Leek names (`L1`,
`L2`…) and ids depend on the slot, never on the AI, so AIs see nothing that would tell them
apart. Maps are the engine's random maps for the seed (fixed maps are not supported by
scenarios yet).

In a solo or farmer fight each side is one farmer (all its leeks share the AI); in a team fight
every leek is its own farmer, teams have ids 1 and 2.
