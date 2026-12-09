-- Loadout search and counter-picking (lab-loadout). See docs/loadout.md.

-- Loadouts, addressed by the SHA-256 of their canonical JSON (label left out).
CREATE TABLE loadouts (
    id         bigserial PRIMARY KEY,
    hash       text NOT NULL UNIQUE,
    level      smallint NOT NULL,
    content    jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- A MAP-Elites search or a counter-pick: one AI driving both sides, an opponent pool (a
-- suite), the versions every fight of the run was played with. `state` is what a resumed
-- search needs (next generation, fights spent).
CREATE TABLE loadout_runs (
    id                bigserial PRIMARY KEY,
    kind              text NOT NULL CHECK (kind IN ('search', 'counter')),
    ai_id             bigint NOT NULL REFERENCES ais (id),
    suite_id          integer NOT NULL REFERENCES suites (id),
    level             smallint NOT NULL,
    data_version_id   integer NOT NULL REFERENCES data_versions (id),
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    params            jsonb NOT NULL,
    state             jsonb NOT NULL DEFAULT '{}',
    status            text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'done', 'cancelled', 'failed')),
    summary           jsonb,
    started_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now(),
    finished_at       timestamptz
);

-- The elite archive of a search: one loadout per behaviour cell, with its accumulated score
-- (every evaluation of it on common seeds): points over pairs, and in full in `score`
-- (pair outcomes, wins, draws, losses).
CREATE TABLE loadout_elites (
    run_id     bigint NOT NULL REFERENCES loadout_runs (id) ON DELETE CASCADE,
    cell       text NOT NULL,
    loadout_id bigint NOT NULL REFERENCES loadouts (id),
    descriptor jsonb NOT NULL,
    points     double precision NOT NULL,
    pairs      integer NOT NULL,
    score      jsonb NOT NULL,
    generation integer NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, cell)
);

-- Every evaluation: a loadout's score in a generation (search; -1 for the confirmation) or a
-- seed half (counter-pick), against one opponent or the whole sample (`opponent` null).
CREATE TABLE loadout_scores (
    id         bigserial PRIMARY KEY,
    run_id     bigint NOT NULL REFERENCES loadout_runs (id) ON DELETE CASCADE,
    generation integer NOT NULL,
    loadout_id bigint NOT NULL REFERENCES loadouts (id),
    opponent   text,
    pairs      integer NOT NULL,
    points     double precision NOT NULL,
    wins       integer NOT NULL,
    draws      integer NOT NULL,
    losses     integer NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX loadout_scores_run ON loadout_scores (run_id, generation);
