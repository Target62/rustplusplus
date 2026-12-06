-- T2.2b (Agent 08b): security round 1 fixes and admin gaps. Forward-only, additive.

-- SEC-001: Steam login bound to the browser that confirmed it. The confirmation POST sets the
-- `__Host-csl_login` cookie; its SHA-256 lives here and the callback must present the cookie.
-- SEC-005: requester info shown on the confirmation page (anti device-code phishing).
ALTER TABLE device_auth_requests
    ADD COLUMN browser_binding_hash bytea,
    ADD COLUMN requester_ip         text,
    ADD COLUMN requester_user_agent text;

-- Thumbnails (`thumbs/{user_id}/{clip_id}.jpg`), uploaded by the owner via a presigned PUT.
ALTER TABLE clips
    ADD COLUMN has_thumbnail        boolean NOT NULL DEFAULT false,
    ADD COLUMN thumbnail_updated_at bigint;

-- SEC-007: rolling 24 h per-user upload volume.
CREATE INDEX uploads_owner_created_idx ON uploads (owner_id, created_at);

-- SEC-009: objects whose deletion failed (account deletion, retention) are retried from here.
-- Holds only object keys (`clips/{uuid}/{uuid}.mp4`, `thumbs/...`), no personal data.
CREATE TABLE pending_object_deletions (
    object_key  text PRIMARY KEY,
    reason      text   NOT NULL,
    created_at  bigint NOT NULL,
    attempts    integer NOT NULL DEFAULT 0,
    last_error  text
);
