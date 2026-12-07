-- ADR-0017 (F-54): idempotent refresh retry window. Forward-only.
--
-- A rotated refresh token remembers its successor (`successor_id`, always) and, when the window
-- was armed (CSL_REFRESH_GRACE_S > 0 and a vouched client address), the derivation nonce, the
-- key epoch of the in-memory key ring and an HMAC of the first caller's IP bucket. The nonce,
-- epoch and MAC are erased as soon as they cannot matter any more (successor rotated, family
-- revoked, `prune`); the key ring itself is never persisted. Old rows keep NULL / false, which
-- the code reads as "not armed" (a replay of them is reuse, as before).
ALTER TABLE refresh_tokens
    ADD COLUMN successor_id        uuid    REFERENCES refresh_tokens (id) ON DELETE SET NULL,
    ADD COLUMN successor_armed     boolean NOT NULL DEFAULT false,
    ADD COLUMN successor_nonce     bytea   CHECK (successor_nonce IS NULL OR octet_length(successor_nonce) = 32),
    ADD COLUMN successor_key_epoch bigint  CHECK (successor_key_epoch IS NULL OR successor_key_epoch >= 0),
    ADD COLUMN used_ip_mac         bytea   CHECK (used_ip_mac IS NULL OR octet_length(used_ip_mac) = 32),
    ADD COLUMN replayed_at         bigint,
    ADD CONSTRAINT refresh_tokens_window_all_or_none CHECK (
        (successor_nonce IS NULL AND successor_key_epoch IS NULL AND used_ip_mac IS NULL)
     OR (successor_nonce IS NOT NULL AND successor_key_epoch IS NOT NULL AND used_ip_mac IS NOT NULL
         AND successor_armed));

CREATE INDEX refresh_tokens_successor_idx ON refresh_tokens (successor_id);
CREATE INDEX refresh_tokens_nonce_idx ON refresh_tokens (used_at) WHERE successor_nonce IS NOT NULL;

-- (g): set once, before the first request authenticated with the token is served.
ALTER TABLE access_tokens ADD COLUMN first_used_at bigint;
