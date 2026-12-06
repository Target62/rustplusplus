-- T2.8 (Agent 08): F-19 map name and F-25 global upload capacity. Forward-only, additive.

-- F-19: map / level name as reported by the game server's telemetry plugin (`MatchStarted.map`).
-- NULL when unknown; never inferred. Same rule as `csl_contracts::telemetry::is_valid_map_name`
-- (1..=64 characters, checked in the API; the constraint is a backstop).
ALTER TABLE matches
    ADD COLUMN map text CHECK (map IS NULL OR char_length(map) BETWEEN 1 AND 64);

-- F-25: the global in-flight byte cap sums the declared sizes of active multipart uploads.
CREATE INDEX uploads_active_created_idx ON uploads (created_at)
    WHERE state IN ('created', 'uploading');
