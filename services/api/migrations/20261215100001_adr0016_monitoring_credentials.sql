-- ADR-0016 (F-64): read-only monitoring credentials for alert pollers. Forward-only.
-- Only SHA-256(secret) is stored. The token is `csl_mon_<id hex>.<secret>`; the id is not secret.
CREATE TABLE monitoring_credentials (
    id           uuid   PRIMARY KEY,                         -- UUIDv7
    name         text   NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    secret_hash  bytea  NOT NULL CHECK (octet_length(secret_hash) = 32),  -- SHA-256(secret)
    created_by   uuid   REFERENCES users (id) ON DELETE SET NULL,
    created_at   bigint NOT NULL,
    expires_at   bigint NOT NULL CHECK (expires_at > created_at),
    last_used_at bigint,
    last_used_ip text,
    revoked_at   bigint,
    revoked_by   uuid   REFERENCES users (id) ON DELETE SET NULL
);
CREATE INDEX monitoring_credentials_active_idx ON monitoring_credentials (expires_at) WHERE revoked_at IS NULL;
CREATE INDEX monitoring_credentials_created_by_idx ON monitoring_credentials (created_by);
CREATE INDEX monitoring_credentials_revoked_by_idx ON monitoring_credentials (revoked_by);
