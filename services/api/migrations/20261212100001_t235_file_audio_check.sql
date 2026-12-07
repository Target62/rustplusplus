-- T2.35 (SEC-305, ADR-0013 amendment 3): the server's own check of an uploaded clip's audio
-- track names, recorded by the SHA-256 verifier from the same stream. Forward-only, additive.
-- Staff-only data (admin queue); never part of a user-facing response. The check never rejects
-- or quarantines a clip: it is recorded, and a warning is logged when the declaration
-- understates what the file carries.

ALTER TABLE clips
    -- NULL = never checked (not uploaded, verification pending, object gone, clip verified
    -- before this migration). Otherwise the FileAudioCheckOutcome name: checked,
    -- beyond_scan_limit, no_moov, truncated or malformed (readers treat any other string as
    -- 'unknown').
    ADD COLUMN file_audio_outcome text,
    -- Found in the file: some audio track is private or unrecognised (fail closed). NULL unless
    -- the outcome is 'checked'.
    ADD COLUMN file_private_audio boolean,
    -- Found private while the client declared the tracks clean.
    ADD COLUMN file_audio_declared_understates boolean NOT NULL DEFAULT false,
    -- Audio tracks whose handler name is not in the recorder's vocabulary.
    ADD COLUMN file_audio_unrecognised integer NOT NULL DEFAULT 0,
    -- Unix ms of the check.
    ADD COLUMN file_audio_checked_at bigint;
