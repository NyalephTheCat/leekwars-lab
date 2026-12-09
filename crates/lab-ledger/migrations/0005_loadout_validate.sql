-- Pool tests of planned loadout changes (`lab plan test`, lab-loadout `plan`): a loadout run
-- of kind 'validate' holds the candidate and the base, the verdict and the pool Elo gain in
-- its summary, and both builds' scores against the pool in `loadout_scores` (generation -1).
ALTER TABLE loadout_runs DROP CONSTRAINT loadout_runs_kind_check;
ALTER TABLE loadout_runs ADD CONSTRAINT loadout_runs_kind_check
    CHECK (kind IN ('search', 'counter', 'validate'));
