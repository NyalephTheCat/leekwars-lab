# Suites

A suite says what an evaluation is played on. It is a TOML file, versioned with the repo it
lives in: public examples in this repo (`suites/`), suites built from private data in
`leekwars-private/suites/`.

```toml
name = "duel-public"            # the ledger keeps every version under this name
description = "…"
fight_type = "solo"             # solo | farmer | team | battle_royale
team_size = 1                   # leeks per side (solo: 1; farmer and team: default 4)
players = 10                    # battle royales only: leeks per fight (2 to 20, default 10)
context = "garden"              # fight context (default garden; battle_royale for royales)
max_turns = 64
seed = 1                        # base seed of the pair derivation
pairing = "near-level"          # random | mirror | near-level
level_gap = 20                  # near-level: side 2 within this many levels of side 1
data = "22e5a5835edc33d0"       # optional: required game data master_version
chests = "real"                 # optional: off (default) | real | always | { probability = … }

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
sides = false                   # keep real compositions (farmer and team suites)
```

Build fields default to the scenario format's (level 1, 100 life, 10 TP, 3 MP, frequency 100,
1 core, 6 RAM). Drawn builds take each real leek's characteristics and equipment as its fight
record gives them; duplicates are dropped.

## Compositions

Farmer and team fights are fought by **compositions**, not by leeks drawn one by one. A farmer
or team suite can hold them: `compositions = [[0, 1, 2], [3, 4]]` lists sides by index into the
listed `[[builds]]`, and a draw with `sides = true` keeps every side of every fight it reads (the
leeks that fought together, as the record gives them), filtered by the side's **mean** level,
`limit` counting compositions. The team size becomes the largest composition's. Pairs of such a
suite draw whole compositions: side 1 among all, side 2 by the pairing (near level: mean levels
within `level_gap`). Suites without compositions store and hash exactly as before.
`lab plan test --fight-type farmer|team` plays our side against them ([Planning](plan.md)).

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

## Battle royales

`fight_type = "battle_royale"` puts `players` leeks (default 10) in one fight, each its own team
and farmer (B-032). The two AIs control **alternate slots**: in the pair's first fight A plays
the even slots (leeks `L1`, `L3`, …) and B the odd ones, in the second the reverse, on the same
seed, builds and start cells. With an odd count the even slots have one leek more, in both
fights. A pair's builds:

- `near-level`: the first slot drawn among all builds, the other slots among the builds within
  `level_gap` levels of it, without repeats while there are enough (then the nearest levels);
- `random`: every slot drawn from the pool;
- `mirror`: slots 2k and 2k + 1 get the same build.

Builds are listed or drawn as for other suites; a royale suite usually draws them from solo
fights (`fight_types = ["solo"]` in the `[draw]`), since the build pool does not depend on the
fight type. Compositions do not apply. Each fight records the finishing rank of every leek
(survivors share rank 1, then reverse death order, deaths during the same entity's turn tying);
the scoring and the test are in [Statistics](statistics.md#battle-royales).

```toml
name = "royale-random"
fight_type = "battle_royale"
players = 10
pairing = "near-level"
level_gap = 20
[draw]
corpus = "data/fights"
fight_types = ["solo"]
limit = 400
```

`lab match`, `lab gate`, `lab tune`, `lab scorecard` and `--distributed` take royale suites as
any other (native AIs do not play them; `lab plan` and loadout evaluations play two-sided fights
only). `suites/royale-public.toml` is a public example.

## Chests

On the site about one fight in 19 has a chest (wood, iron or diamond): an entity of its own team,
hostile to everyone, placed as far from the nearest leek of each side; whoever lands the killing
blow gets +10 / +50 / +100 permanent power (facts and evidence: leekwars-sprout
`docs/chests.md`). The generator (v0.2.8+) plays them: a scenario entity `"type": "chest"` with its
kind, the characteristics of real chests and a built-in chest AI (passive at full life; hurt, it
heals and shields itself and throws rocks at the nearest entity in reach).

A suite adds chests with `chests`:

- `"off"` (or no `chests`): none. The suite stores and hashes exactly as before chests existed,
  so the pairs and results of existing suites do not change.
- `"real"`: as on the site: a chest in 5.3 % of the pairs, kinds weighted 41 / 43 / 16
  (wood / iron / diamond), a second chest in 4 % of the fights with one.
- `"always"`: a chest in every pair (same kind mix and second chests).
- `{ probability = 0.2, kinds = [0, 1, 0], second = 0.0 }`: any rate and mix.

Which pairs get chests and their kinds derive from the base seed and the pair index on a stream
of their own: pair `k` has the same seed and builds as in the suite without chests, and both
fights of a pair have the same chests. Each chest is its own team after the leeks' (in a battle
royale, after every slot: chests are not ranked). Chests do not count for the win (a side wins
when every enemy leek is dead), and their AI's operations are nobody's.

`lab match` reports the chests of the fights it played, who killed them and the leeks they
killed (`chests: 21 in 20 fights · killed by A 9, by B 7, 5 not killed · leeks they killed: A 1,
B 0`; in the match summary too; fights played by `--distributed` workers are not counted). The `sprout-chests-solo`,
`sprout-chests-team` and `sprout-chests-br` suites (`suites/`) have chests in every fight, on
the random builds of sprout's `sprout-random-*` suites.
