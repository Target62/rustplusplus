-- T2.15 (perf H2): the admin queue's substring filters (`tournament=`, `team=`, `player=`, all
-- `ILIKE '%…%'`) seq-scanned `clips` (78-565 ms at 100k clips, BENCHMARKS.md 2026-12-07).
-- pg_trgm GIN indexes let them use bitmap index scans. pg_trgm ships with PostgreSQL contrib
-- and is a trusted extension (PG 13+), so the database owner can create it; it is available on
-- the common managed offerings. Forward-only.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- `team_names` is an array; ILIKE runs per element (`EXISTS (… unnest …)`). The index covers
-- the elements joined with U+001F (unit separator): a pattern that matches an element also
-- matches the joined text, so the indexed condition is a superset that the query rechecks per
-- element (correct whatever the names contain). array_to_string is only STABLE for arbitrary
-- element types; for text[] it is immutable, hence this wrapper.
CREATE OR REPLACE FUNCTION csl_team_names_text(names text[]) RETURNS text
    LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
    AS $$ SELECT array_to_string(names, E'\x1f') $$;

-- Same predicate as the queue (`WHERE c.upload_status = 'uploaded'`), so the indexes stay small.
CREATE INDEX IF NOT EXISTS clips_tournament_name_trgm_idx
    ON clips USING gin (tournament_name gin_trgm_ops)
    WHERE upload_status = 'uploaded';
CREATE INDEX IF NOT EXISTS clips_team_names_trgm_idx
    ON clips USING gin (csl_team_names_text(team_names) gin_trgm_ops)
    WHERE upload_status = 'uploaded';
-- The planner ignores statistics of partial-index expressions, so without these it estimates
-- a few dozen matches for any team pattern and picks the trigram bitmap scan + sort even for a
-- term most clips match (`team=Team`: 289 ms instead of 0.3 ms via the created_at index).
CREATE STATISTICS IF NOT EXISTS clips_team_names_text_stats
    ON (csl_team_names_text(team_names)) FROM clips;
ANALYZE clips;

-- Player-name filter of the queue and `GET /v1/admin/users?query=`.
CREATE INDEX IF NOT EXISTS users_display_name_trgm_idx
    ON users USING gin (display_name gin_trgm_ops);
