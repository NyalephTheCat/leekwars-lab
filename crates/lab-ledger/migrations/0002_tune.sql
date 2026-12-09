-- The lab ledger, version 2: tuning runs (lab-tune). See docs/tuning.md.

-- A tuning run: an AI bundle (the original, never modified), the `@tune` parameters tuned,
-- the method and its hyper-parameters, the suite and opponents its fights are played on, and
-- the versions they are played with (a run never mixes versions: resuming with another data
-- or engine version is refused).
CREATE TABLE tune_runs (
    id                bigserial PRIMARY KEY,
    ai_id             bigint NOT NULL REFERENCES ais (id),
    suite_id          integer NOT NULL REFERENCES suites (id),
    method            text NOT NULL CHECK (method IN ('spsa', 'cem')),
    -- Parameter specifications (name, file, kind, range, step, scale, initial value).
    params            jsonb NOT NULL,
    -- Hyper-parameters, budget, seed, pairs per evaluation, confirmation settings.
    config            jsonb NOT NULL,
    -- Opponents of the evaluations; empty: self-play (SPSA plays θ+ against θ−).
    opponents         bigint[] NOT NULL,
    data_version_id   integer NOT NULL REFERENCES data_versions (id),
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    ai_mode           text NOT NULL,
    status            text NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'tuned', 'confirmed', 'cancelled', 'failed')),
    -- The tuned bundle and its parameter values, once the loop is done.
    tuned_ai_id       bigint REFERENCES ais (id),
    tuned             jsonb,
    -- The confirmation match (tuned against the original on held-out pairs) and its verdict.
    confirm_match_id  bigint REFERENCES matches (id),
    verdict           text,
    error             text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    updated_at        timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX tune_runs_ai ON tune_runs (ai_id);

-- A completed iteration: the optimiser's state after it (enough to resume), the fights it
-- played and a summary (gradient estimate, elite scores…). Iterations are written whole, in
-- one transaction with their candidates: an interrupted iteration leaves no row and is
-- replayed identically on resume.
CREATE TABLE tune_iterations (
    run_id     bigint NOT NULL REFERENCES tune_runs (id) ON DELETE CASCADE,
    iteration  integer NOT NULL,
    first_pair integer NOT NULL,
    state      jsonb NOT NULL,
    fights     integer NOT NULL,
    summary    jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, iteration)
);

-- A candidate evaluated in an iteration: its point (normalised to [0, 1] per parameter), the
-- parameter values written into its bundle, the bundle, the matches it played and its score.
CREATE TABLE tune_candidates (
    run_id    bigint NOT NULL,
    iteration integer NOT NULL,
    idx       integer NOT NULL,
    label     text NOT NULL,
    ai_id     bigint NOT NULL REFERENCES ais (id),
    point     jsonb NOT NULL,
    "values"  jsonb NOT NULL,
    match_ids bigint[] NOT NULL,
    pairs     integer NOT NULL,
    score     double precision NOT NULL,
    PRIMARY KEY (run_id, iteration, idx),
    FOREIGN KEY (run_id, iteration) REFERENCES tune_iterations (run_id, iteration)
        ON DELETE CASCADE
);
