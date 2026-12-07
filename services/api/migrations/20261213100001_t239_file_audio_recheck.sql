-- T2.39 (F-67): give clips that were verified before the SEC-305 file audio check existed
-- (file_audio_checked_at IS NULL) a check, without changing their verification state.
-- Forward-only, additive. An operator marks verified clips in bounded batches
-- (`csl-api recheck-file-audio`); the verifier loop re-streams each marked object, verifies the
-- bytes still hash to the recorded sha256, records the check and clears the flag. The clip stays
-- sha256_verified = 'verified' and uploaded the whole time, so nothing changes for players or the
-- editor queue.

ALTER TABLE clips
    ADD COLUMN file_audio_recheck_requested boolean NOT NULL DEFAULT false,
    -- Claims in the current request (reset when marked); the lease is file_audio_recheck_next_at.
    ADD COLUMN file_audio_recheck_attempts integer NOT NULL DEFAULT 0,
    ADD COLUMN file_audio_recheck_next_at bigint NOT NULL DEFAULT 0,
    -- Unix ms: the last recheck gave up (object missing/changed, storage kept failing); such
    -- clips are marked last by the next request.
    ADD COLUMN file_audio_recheck_failed_at bigint;

CREATE INDEX clips_file_audio_recheck_idx ON clips (file_audio_recheck_next_at, id)
    WHERE file_audio_recheck_requested;
