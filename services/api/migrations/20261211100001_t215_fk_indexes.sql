-- T2.15 (code review m-7): indexes for foreign keys and lookups hit when a user or a clip is
-- deleted (ON DELETE CASCADE / SET NULL) and when an account is anonymised
-- (`account::anonymise_audit`). Without them each deletion seq-scans these tables.
-- Forward-only. Plain CREATE INDEX (sqlx runs a migration in a transaction, which
-- CONCURRENTLY cannot use); the tables are small at the pilot. For a large production table,
-- create the same index CONCURRENTLY by hand first: IF NOT EXISTS then makes this a no-op.

CREATE INDEX IF NOT EXISTS access_tokens_user_idx ON access_tokens (user_id);
CREATE INDEX IF NOT EXISTS device_auth_requests_user_idx ON device_auth_requests (user_id)
    WHERE user_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS game_servers_created_by_idx ON game_servers (created_by)
    WHERE created_by IS NOT NULL;
CREATE INDEX IF NOT EXISTS clips_reviewed_by_idx ON clips (reviewed_by)
    WHERE reviewed_by IS NOT NULL;
-- `uploads_active_clip_idx` is partial (active uploads only); deleting a clip cascades to all.
CREATE INDEX IF NOT EXISTS uploads_clip_idx ON uploads (clip_id);
CREATE INDEX IF NOT EXISTS highlights_user_idx ON highlights (user_id) WHERE user_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS collections_created_by_idx ON collections (created_by)
    WHERE created_by IS NOT NULL;
-- The primary key is (collection_id, clip_id): it cannot serve lookups by clip.
CREATE INDEX IF NOT EXISTS collection_items_clip_idx ON collection_items (clip_id);
CREATE INDEX IF NOT EXISTS collection_items_added_by_idx ON collection_items (added_by)
    WHERE added_by IS NOT NULL;
-- Account anonymisation: `target_type = 'user' AND target_id = $1`, `details->>'owner' = $1`,
-- `details->>'editor' = $1`.
CREATE INDEX IF NOT EXISTS audit_log_target_idx ON audit_log (target_type, target_id)
    WHERE target_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS audit_log_details_owner_idx ON audit_log ((details ->> 'owner'))
    WHERE (details ->> 'owner') IS NOT NULL;
CREATE INDEX IF NOT EXISTS audit_log_details_editor_idx ON audit_log ((details ->> 'editor'))
    WHERE (details ->> 'editor') IS NOT NULL;
