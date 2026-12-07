-- ADR-0018 phase 0 (T2.86, F-82): schema for running more than one API instance.
--
-- Forward-only and expand-only: nothing here is read or written by `CSL_CLUSTER_MODE=single`
-- (the default). The only things single mode sees are one more index on `highlights` and the
-- prune of stale `realtime_outbox` / `api_instances` rows (both modes; a rollback from
-- `postgres` to `single` leaves rows behind). Phases 1 and 2 start writing the tables.
--
-- All timestamps below are database time (`clock_timestamp()`), never an instance clock
-- (RE-14): the catch-up window compares `realtime_outbox.created_at` with `t_lost`, which is
-- also database time.

-- Decision 2: ingest fan-out. One row per accepted batch, written in the ingest transaction
-- (the last statement, after the seq-guard row lock, so one server's ids are in commit order).
-- A listener reloads the events by the primary key (server_id, secret_epoch, seq = ANY(seqs)).
-- No foreign keys: rows live 10 minutes and prune deletes them in bulk.
--   touched   match ids whose live state changed in the batch (IngestOutcome.touched)
--   ended     matches that ended in the batch (IngestOutcome.ended), a JSON array of
--             [match id, winner team key or null]
-- The per-event match id is read from telemetry_events.match_id. Whether that column always
-- equals IngestOutcome.event_matches is confirmed in phase 1, which adds an
-- `event_matches uuid[]` column in a later migration if it does not (expand-only).
CREATE TABLE realtime_outbox (
    id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    created_at   timestamptz NOT NULL DEFAULT clock_timestamp(),
    server_id    uuid     NOT NULL,
    secret_epoch integer  NOT NULL,
    seqs         bigint[] NOT NULL,
    touched      uuid[]   NOT NULL DEFAULT '{}',
    ended        jsonb    NOT NULL DEFAULT '[]'
);
-- Catch-up step 2 selects the ids of the window (RE-23); prune deletes by age.
CREATE INDEX realtime_outbox_created_idx ON realtime_outbox (created_at);
-- The engine leader's gap-free feed: `server_id = $1 AND id > watermark AND id <= $x` (RE-22).
CREATE INDEX realtime_outbox_server_id_idx ON realtime_outbox (server_id, id);

-- Decision 7: one row per live instance, upserted every 15 s. UNLOGGED: no WAL, emptied by
-- crash recovery, which is right for liveness data. Rows unseen for 10 minutes are pruned.
--   roles              roles this instance holds ('engine', 'maintenance')
--   job_panics         the instance's maintenance job panic counter
--   leader_pid         pg_backend_pid() of its leader session (lock-squatter check, RE-16)
--   maintenance_since  when it acquired the maintenance role (age of a job with no row)
--   echo_at            database time of its last echoed bus heartbeat (readiness, RE-10)
--   config_fp          SHA-256 over the non-secret security-relevant settings (RE-17)
--   key_check          HMAC-SHA256(CSL_SECRET_KEY, "csl-kcv|v1") truncated to 8 bytes
CREATE UNLOGGED TABLE api_instances (
    id                uuid PRIMARY KEY,
    started_at        timestamptz NOT NULL,
    last_seen_at      timestamptz NOT NULL,
    version           text   NOT NULL,
    roles             text[] NOT NULL DEFAULT '{}',
    job_panics        bigint NOT NULL DEFAULT 0,
    leader_pid        integer,
    maintenance_since timestamptz,
    echo_at           timestamptz,
    config_fp         bytea,
    key_check         bytea
);
CREATE INDEX api_instances_last_seen_idx ON api_instances (last_seen_at);

-- Decision 7: the engine leader's delayed stats (at least 60 s old, SEC-307), served by every
-- instance in `postgres` mode. A singleton row, written fenced by the engine leader.
CREATE TABLE engine_stats_snapshots (
    id         smallint PRIMARY KEY CHECK (id = 1),
    stats      jsonb       NOT NULL,
    written_at timestamptz NOT NULL
);

-- Decision 5: cluster-wide `last_success_at` per maintenance job (job-liveness alert).
-- `instance_id` is not a foreign key: `api_instances` is UNLOGGED and pruned.
CREATE TABLE maintenance_runs (
    job             text PRIMARY KEY,
    last_success_at timestamptz NOT NULL,
    instance_id     uuid
);

-- RE-23: catch-up step 3 reads recent highlights that may still need a push. The partial
-- index keeps that query at index-scan cost (review B.4: 40 ms -> 0.5 ms on 1.2 M rows). The
-- only change `single` mode sees: one more index on a table written a few times a minute.
CREATE INDEX highlights_push_created_idx ON highlights (created_at)
    WHERE status IN ('detected', 'delivered');
