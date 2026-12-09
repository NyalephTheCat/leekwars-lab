-- The lab ledger, version 1. See docs/ledger.md.

-- File contents, addressed by their SHA-256 (hex).
CREATE TABLE blobs (
    hash    text PRIMARY KEY,
    size    integer NOT NULL,
    content bytea NOT NULL
);

-- AI bundles: every file of an AI, its entry file, language version and strict flag. `hash`
-- is the SHA-256 of the canonical bundle (B-003): the same AI always gets the same row.
CREATE TABLE ais (
    id         bigserial PRIMARY KEY,
    hash       text NOT NULL UNIQUE,
    entry      text NOT NULL,
    ls_version smallint NOT NULL,
    strict     boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE ai_files (
    ai_id     bigint NOT NULL REFERENCES ais (id) ON DELETE CASCADE,
    path      text NOT NULL,
    blob_hash text NOT NULL REFERENCES blobs (hash),
    PRIMARY KEY (ai_id, path)
);

-- Names are movable tags: `verdant` points at the bundle added last under that name; older
-- bundles stay addressable by hash. Every move is kept in ai_name_history.
CREATE TABLE ai_names (
    name        text PRIMARY KEY,
    ai_id       bigint NOT NULL REFERENCES ais (id),
    source_path text,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE ai_name_history (
    name  text NOT NULL,
    ai_id bigint NOT NULL REFERENCES ais (id),
    at    timestamptz NOT NULL DEFAULT now()
);

-- Game data snapshots results were produced with.
CREATE TABLE data_versions (
    id             serial PRIMARY KEY,
    key            text NOT NULL UNIQUE,
    master_version text NOT NULL,
    data_sha256    text NOT NULL,
    fetched_at     text
);

-- Engine builds results were produced with (generator, toolchain, compiler; B-004).
CREATE TABLE engine_versions (
    id          serial PRIMARY KEY,
    key         text NOT NULL UNIQUE,
    description text NOT NULL,
    components  jsonb NOT NULL
);

-- Suites, resolved (every build explicit) and addressed by the hash of that content.
CREATE TABLE suites (
    id         serial PRIMARY KEY,
    name       text NOT NULL,
    hash       text NOT NULL UNIQUE,
    fight_type text NOT NULL,
    content    jsonb NOT NULL,
    source     text,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX suites_name ON suites (name, id);

-- A match: paired fights of AI A against AI B on a suite, sequential (SPRT) or fixed.
CREATE TABLE matches (
    id                bigserial PRIMARY KEY,
    kind              text NOT NULL CHECK (kind IN ('sprt', 'fixed')),
    ai_a              bigint NOT NULL REFERENCES ais (id),
    ai_b              bigint NOT NULL REFERENCES ais (id),
    suite_id          integer NOT NULL REFERENCES suites (id),
    data_version_id   integer NOT NULL REFERENCES data_versions (id),
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    ai_mode           text NOT NULL,
    threads           integer NOT NULL,
    params            jsonb NOT NULL,
    status            text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'decided', 'undecided', 'cancelled', 'failed')),
    verdict           text,
    summary           jsonb,
    started_at        timestamptz NOT NULL DEFAULT now(),
    finished_at       timestamptz
);
CREATE INDEX matches_ais ON matches (ai_a, ai_b);

-- One fight. Side 1 is the scenario's first team; `swapped` = AI B played side 1. Winner:
-- 1 or 2, 0 for a draw. Operations, AI runs and errors are per side (all its leeks).
CREATE TABLE fights (
    id                bigserial PRIMARY KEY,
    match_id          bigint NOT NULL REFERENCES matches (id) ON DELETE CASCADE,
    pair_index        integer NOT NULL,
    swapped           boolean NOT NULL,
    seed              integer NOT NULL,
    fight_type        text NOT NULL,
    ai_side1          bigint NOT NULL REFERENCES ais (id),
    ai_side2          bigint NOT NULL REFERENCES ais (id),
    winner            smallint NOT NULL CHECK (winner IN (0, 1, 2)),
    turns             integer NOT NULL,
    ops_side1         bigint NOT NULL,
    ops_side2         bigint NOT NULL,
    runs_side1        integer NOT NULL,
    runs_side2        integer NOT NULL,
    max_ops_side1     bigint NOT NULL,
    max_ops_side2     bigint NOT NULL,
    errors_side1      integer NOT NULL,
    errors_side2      integer NOT NULL,
    duration_us       bigint NOT NULL,
    data_version_id   integer NOT NULL REFERENCES data_versions (id),
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    created_at        timestamptz NOT NULL DEFAULT now(),
    UNIQUE (match_id, pair_index, swapped)
);
CREATE INDEX fights_ais ON fights (ai_side1, ai_side2);

-- A scorecard as computed (per fight type and opponent), with the matches it read. Versions
-- are null only for a scorecard explicitly allowed to mix versions (`mixed_versions`).
CREATE TABLE scorecards (
    id                bigserial PRIMARY KEY,
    ai_id             bigint NOT NULL REFERENCES ais (id),
    data_version_id   integer REFERENCES data_versions (id),
    engine_version_id integer REFERENCES engine_versions (id),
    mixed_versions    boolean NOT NULL DEFAULT false,
    match_ids         bigint[] NOT NULL,
    content           jsonb NOT NULL,
    created_at        timestamptz NOT NULL DEFAULT now()
);
