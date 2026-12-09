-- Distributed execution (lab-jobs): workers, jobs and their leases. See docs/jobs.md.

-- The `data/get-all` bytes of a data version, for workers on other machines (blob hash =
-- `data_sha256`).
ALTER TABLE data_versions ADD COLUMN blob_hash text REFERENCES blobs (hash);

-- A `lab worker` process: its machine, engine build and threads; `last_seen` is refreshed by
-- its heartbeat.
CREATE TABLE job_workers (
    id                bigserial PRIMARY KEY,
    name              text NOT NULL,
    pid               integer NOT NULL,
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    threads           integer NOT NULL,
    started_at        timestamptz NOT NULL DEFAULT now(),
    last_seen         timestamptz NOT NULL DEFAULT now(),
    stopped_at        timestamptz,
    jobs_done         bigint NOT NULL DEFAULT 0,
    fights_done       bigint NOT NULL DEFAULT 0
);

-- A job: pairs `first_pair .. first_pair + pairs` of AI A against AI B on a suite (both
-- fights of each pair), to be played with an engine build and a data version. A worker
-- claims it (`running`, lease until `lease_expires`, extended by heartbeats); an expired
-- lease makes it claimable again (`attempts` counts the claims, a lease is identified by
-- (worker_id, attempts)). `result` holds the fight rows of a `done` job until the
-- coordinator stores them as fights of the match.
CREATE TABLE jobs (
    id                bigserial PRIMARY KEY,
    kind              text NOT NULL DEFAULT 'pairs' CHECK (kind IN ('pairs')),
    match_id          bigint REFERENCES matches (id) ON DELETE CASCADE,
    ai_a              bigint NOT NULL REFERENCES ais (id),
    ai_b              bigint NOT NULL REFERENCES ais (id),
    suite_id          integer NOT NULL REFERENCES suites (id),
    first_pair        integer NOT NULL CHECK (first_pair >= 0),
    pairs             integer NOT NULL CHECK (pairs > 0),
    ai_mode           text NOT NULL CHECK (ai_mode IN ('interpreter', 'jit', 'plugin')),
    data_version_id   integer NOT NULL REFERENCES data_versions (id),
    engine_version_id integer NOT NULL REFERENCES engine_versions (id),
    priority          integer NOT NULL DEFAULT 0,
    state             text NOT NULL DEFAULT 'pending'
        CHECK (state IN ('pending', 'running', 'done', 'failed', 'cancelled')),
    attempts          integer NOT NULL DEFAULT 0,
    max_attempts      integer NOT NULL DEFAULT 3 CHECK (max_attempts > 0),
    worker_id         bigint REFERENCES job_workers (id) ON DELETE SET NULL,
    lease_expires     timestamptz,
    result            jsonb,
    error             text,
    created_at        timestamptz NOT NULL DEFAULT now(),
    started_at        timestamptz,
    finished_at       timestamptz,
    UNIQUE (match_id, first_pair)
);
CREATE INDEX jobs_queue ON jobs (engine_version_id, priority DESC, id)
    WHERE state IN ('pending', 'running');
CREATE INDEX jobs_worker ON jobs (worker_id) WHERE state = 'running';
