-- T2.2 (Agent 08a): Postgres replay guard, highlight-engine snapshots, secret rotation grace.

-- ADR-0011 replay guard (csl_telemetry::replay::SeqGuard semantics): per (server, secret epoch)
-- a high-water mark plus the set of accepted seq values inside REPLAY_WINDOW (1024) below it.
-- The epoch is part of the key because `seq` restarts after a secret rotation.
CREATE TABLE telemetry_seq_state (
    server_id    uuid    NOT NULL,
    secret_epoch integer NOT NULL,
    high         bigint  NOT NULL,
    PRIMARY KEY (server_id, secret_epoch)
);

CREATE TABLE telemetry_seq_seen (
    server_id    uuid    NOT NULL,
    secret_epoch integer NOT NULL,
    seq          bigint  NOT NULL,
    PRIMARY KEY (server_id, secret_epoch, seq)
);

-- One highlight-engine snapshot per game server (the engine keeps per-match state inside).
-- On restart the snapshot is restored and telemetry received after `taken_at` (minus a safety
-- margin; the engine de-duplicates by event id) is replayed from `telemetry_events`.
CREATE TABLE highlight_engine_snapshots (
    server_id uuid   PRIMARY KEY,
    snapshot  jsonb  NOT NULL,
    taken_at  bigint NOT NULL
);

-- Rotation grace: the previous HMAC secret stays acceptable until `prev_secret_expires_at`
-- (unix ms). Both NULL = no grace (current behaviour of the rotate endpoint).
ALTER TABLE game_servers
    ADD COLUMN prev_secret_enc        bytea,
    ADD COLUMN prev_secret_expires_at bigint;

-- Server-authored highlights are looked up by match for the admin queue and by server for
-- audit; the owning server is recorded for support.
ALTER TABLE highlights ADD COLUMN server_id uuid;

-- Replay of telemetry received since a highlight snapshot (restart recovery).
CREATE INDEX telemetry_events_received_idx ON telemetry_events (server_id, received_at);
