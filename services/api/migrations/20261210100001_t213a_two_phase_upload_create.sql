-- T2.13a (Agent 08): code review M-1, two-phase upload create. Forward-only.
--
-- `POST /v1/clips/{id}/upload` no longer holds the user row lock, the global capacity advisory
-- lock and a pooled connection across the provider's `CreateMultipartUpload` call. It first
-- reserves the upload as a `creating` row (counted by the quota, daily cap and in-flight
-- capacity checks, and by the one-active-upload-per-clip index) in a short transaction, then
-- calls the provider with no transaction open, then sets `provider_upload_id` and
-- `state = 'created'`. A failed provider call marks the row `aborted`; a row left in
-- `creating` by a crashed instance is aborted by the maintenance prune after 10 minutes.
-- `provider_upload_id` is '' while `creating`.

ALTER TABLE uploads DROP CONSTRAINT uploads_state_check;
ALTER TABLE uploads ADD CONSTRAINT uploads_state_check
    CHECK (state IN ('creating', 'created', 'uploading', 'completed', 'aborted'));

DROP INDEX uploads_active_clip_idx;
CREATE UNIQUE INDEX uploads_active_clip_idx ON uploads (clip_id)
    WHERE state IN ('creating', 'created', 'uploading');

DROP INDEX uploads_active_created_idx;
CREATE INDEX uploads_active_created_idx ON uploads (created_at)
    WHERE state IN ('creating', 'created', 'uploading');
