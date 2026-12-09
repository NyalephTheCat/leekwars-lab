-- AIs read from git repositories, and the accepted lineage of a regression gate (B-029, B-030).
-- Additive: new tables and a label function; existing tables are unchanged.

-- Repositories registered under a name: `<name>@<rev>` reads the AI at that revision.
CREATE TABLE ai_repos (
    name       text PRIMARY KEY,
    path       text NOT NULL,              -- top of the working tree
    root       text NOT NULL DEFAULT '',   -- AI root relative to it ('' = the top)
    entry      text NOT NULL,              -- relative to the root
    include    text[] NOT NULL,            -- file patterns relative to the root
    ls_version smallint,                   -- null: the entry's pragma, else 4
    strict     boolean,                    -- null: the entry's pragma
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);

-- Where bundles read from git come from: one row per (bundle, repository, commit). Commits with
-- the same AI files share their bundle, so a bundle may have many sources.
CREATE TABLE ai_sources (
    ai_id        bigint NOT NULL REFERENCES ais (id) ON DELETE CASCADE,
    repo         text,                     -- registered name, null for a git: path
    repo_path    text NOT NULL,
    root         text NOT NULL DEFAULT '',
    commit_hash  text NOT NULL,            -- for the working tree: HEAD
    dirty        boolean NOT NULL DEFAULT false, -- working-tree files differing from it
    committed_at timestamptz,
    subject      text,
    recorded_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (ai_id, repo_path, commit_hash, dirty)
);
CREATE INDEX ai_sources_commit ON ai_sources (repo_path, commit_hash);

-- Regression gates: a candidate against the last accepted version, one match per suite.
CREATE TABLE gates (
    id               bigserial PRIMARY KEY,
    name             text NOT NULL,        -- the lineage (a registered repository name)
    candidate        bigint NOT NULL REFERENCES ais (id),
    candidate_rev    text,
    candidate_commit text,
    baseline         bigint REFERENCES ais (id),
    suite_ids        integer[] NOT NULL DEFAULT '{}',
    params           jsonb NOT NULL,
    status           text NOT NULL CHECK (status IN
        ('running', 'accepted', 'rejected', 'inconclusive', 'unchanged', 'cancelled', 'failed')),
    match_ids        bigint[] NOT NULL DEFAULT '{}',
    summary          jsonb,
    started_at       timestamptz NOT NULL DEFAULT now(),
    finished_at      timestamptz
);
CREATE INDEX gates_name ON gates (name, id);
CREATE INDEX gates_candidate ON gates (candidate);

-- The accepted versions of a lineage, in order: by a gate (its id and matches) or by hand.
CREATE TABLE ai_accepted (
    id          bigserial PRIMARY KEY,
    name        text NOT NULL,
    ai_id       bigint NOT NULL REFERENCES ais (id),
    commit_hash text,
    gate_id     bigint REFERENCES gates (id),
    match_ids   bigint[] NOT NULL DEFAULT '{}',
    note        text,
    accepted_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ai_accepted_name ON ai_accepted (name, id);

-- Display label of an AI: its first name, else `<repo>@<short commit>` of its oldest commit
-- (`+dirty` for working-tree files), else its hash's first 12 digits.
CREATE FUNCTION lab_ai_label(ai bigint) RETURNS text LANGUAGE sql STABLE AS $$
    SELECT COALESCE(
        (SELECT min(n.name) FROM ai_names n WHERE n.ai_id = ai),
        (SELECT COALESCE(s.repo, regexp_replace(s.repo_path, '^.*/', ''))
                || '@' || left(s.commit_hash, 7) || CASE WHEN s.dirty THEN '+dirty' ELSE '' END
           FROM ai_sources s WHERE s.ai_id = ai
           ORDER BY s.dirty, s.committed_at NULLS LAST, s.recorded_at LIMIT 1),
        (SELECT left(a.hash, 12) FROM ais a WHERE a.id = ai))
$$;
