-- T2.9 (F-27, QA-E2E-01): asynchronous verification of the client-declared clip sha256.
-- Forward-only, additive except for the duplicate-detection index, which is replaced by an
-- equivalent one that ignores quarantined (mismatched) hashes.

ALTER TABLE clips
    -- pending: not checked yet (or being retried); verified: the stored object hashes to
    -- `sha256`; mismatch: it does not (clip quarantined); error: gave up after retries.
    ADD COLUMN sha256_verified       text    NOT NULL DEFAULT 'pending'
        CHECK (sha256_verified IN ('pending', 'verified', 'mismatch', 'error')),
    -- Claims by the verifier (incremented when a run takes the clip).
    ADD COLUMN sha256_attempts       integer NOT NULL DEFAULT 0,
    -- Not before this time (Unix ms): retry backoff, and the lease of a run in progress.
    ADD COLUMN sha256_next_attempt_at bigint NOT NULL DEFAULT 0,
    ADD COLUMN sha256_checked_at     bigint,
    -- Last storage error (operator diagnostics; never shown to clients).
    ADD COLUMN sha256_last_error     text,
    -- Set when the clip is quarantined (object deleted, hidden from staff views).
    ADD COLUMN quarantined_at        bigint;

-- The verifier's work queue: uploaded clips whose hash is still unverified.
CREATE INDEX clips_sha256_queue_idx ON clips (sha256_next_attempt_at, uploaded_at, id)
    WHERE upload_status = 'uploaded' AND sha256_verified = 'pending';

-- Duplicate detection (409 duplicate_clip) no longer trusts a hash proven wrong.
DROP INDEX clips_owner_sha_idx;
CREATE UNIQUE INDEX clips_owner_sha_idx ON clips (owner_id, sha256)
    WHERE sha256 IS NOT NULL AND sha256_verified <> 'mismatch';
