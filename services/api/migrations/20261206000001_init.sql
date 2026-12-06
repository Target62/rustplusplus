-- CSL Capture backend schema (forward-only). All timestamps are Unix epoch milliseconds (bigint, UTC).
-- SteamID64 values fit in bigint (< 2^63).

-- ------------------------------------------------------------------ identity

CREATE TABLE users (
    id            uuid PRIMARY KEY,
    steam_id      bigint NOT NULL UNIQUE,
    display_name  text   NOT NULL,
    avatar_url    text,
    created_at    bigint NOT NULL,
    last_login_at bigint NOT NULL
);

CREATE TABLE user_roles (
    user_id    uuid   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role       text   NOT NULL CHECK (role IN ('player', 'editor', 'admin')),
    granted_by uuid,
    granted_at bigint NOT NULL,
    PRIMARY KEY (user_id, role)
);

-- A token family is one login (device). Refresh tokens rotate inside a family; presenting an
-- already-used refresh token revokes the whole family (reuse detection).
CREATE TABLE token_families (
    id               uuid PRIMARY KEY,
    user_id          uuid   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at       bigint NOT NULL,
    last_refreshed_at bigint NOT NULL,
    expires_at       bigint NOT NULL,
    revoked_at       bigint,
    revoked_reason   text
);
CREATE INDEX token_families_user_idx ON token_families (user_id);

CREATE TABLE refresh_tokens (
    id         uuid PRIMARY KEY,
    family_id  uuid   NOT NULL REFERENCES token_families (id) ON DELETE CASCADE,
    token_hash bytea  NOT NULL UNIQUE,
    created_at bigint NOT NULL,
    expires_at bigint NOT NULL,
    used_at    bigint
);
CREATE INDEX refresh_tokens_family_idx ON refresh_tokens (family_id);

CREATE TABLE access_tokens (
    token_hash bytea  PRIMARY KEY,
    family_id  uuid   NOT NULL REFERENCES token_families (id) ON DELETE CASCADE,
    user_id    uuid   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at bigint NOT NULL
);
CREATE INDEX access_tokens_expires_idx ON access_tokens (expires_at);
CREATE INDEX access_tokens_family_idx ON access_tokens (family_id);

CREATE TABLE device_auth_requests (
    id               uuid PRIMARY KEY,
    device_code_hash bytea  NOT NULL UNIQUE,
    user_code        text   NOT NULL,
    status           text   NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'consumed')),
    -- hash of the random `state` carried in openid.return_to; binds callback to this request
    login_state_hash bytea,
    user_id          uuid REFERENCES users (id) ON DELETE CASCADE,
    created_at       bigint NOT NULL,
    expires_at       bigint NOT NULL,
    last_polled_at   bigint,
    poll_interval_s  integer NOT NULL,
    approved_at      bigint
);
CREATE UNIQUE INDEX device_auth_user_code_pending_idx ON device_auth_requests (user_code)
    WHERE status = 'pending';
CREATE INDEX device_auth_expires_idx ON device_auth_requests (expires_at);

-- OpenID `openid.response_nonce` values already accepted (replay protection).
CREATE TABLE steam_nonces (
    nonce   text PRIMARY KEY,
    seen_at bigint NOT NULL
);
CREATE INDEX steam_nonces_seen_idx ON steam_nonces (seen_at);

-- ------------------------------------------------------------------ game servers & telemetry

CREATE TABLE game_servers (
    id             uuid PRIMARY KEY,
    name           text   NOT NULL,
    region         text   NOT NULL CHECK (region IN ('na', 'eu', 'other')),
    -- nonce || XChaCha20-Poly1305(key = CSL_SECRET_KEY, aad = server id); first byte = key version
    secret_enc     bytea  NOT NULL,
    -- bumped on rotation; part of the telemetry dedupe key because seq restarts per secret
    secret_epoch   integer NOT NULL DEFAULT 1,
    active         boolean NOT NULL DEFAULT true,
    created_by     uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at     bigint NOT NULL,
    rotated_at     bigint,
    last_seen_at   bigint
);

CREATE TABLE tournaments (
    id         uuid PRIMARY KEY,
    name       text   NOT NULL,
    created_at bigint NOT NULL
);
CREATE UNIQUE INDEX tournaments_name_idx ON tournaments (lower(name));

CREATE TABLE matches (
    id            uuid PRIMARY KEY,
    server_id     uuid   NOT NULL REFERENCES game_servers (id),
    match_key     text   NOT NULL,
    external_ref  text,
    tournament_id uuid REFERENCES tournaments (id) ON DELETE SET NULL,
    tournament_name text,
    format        text   NOT NULL,
    region        text   NOT NULL,
    status        text   NOT NULL CHECK (status IN ('live', 'ended')),
    started_at    bigint NOT NULL,
    ended_at      bigint,
    winner_team_key text,
    end_reason    text,
    current_round integer,
    UNIQUE (server_id, match_key)
);
CREATE INDEX matches_status_idx ON matches (status, started_at DESC);
CREATE INDEX matches_tournament_idx ON matches (tournament_id, started_at DESC);
CREATE INDEX matches_started_idx ON matches (started_at DESC, id DESC);

CREATE TABLE match_teams (
    match_id uuid    NOT NULL REFERENCES matches (id) ON DELETE CASCADE,
    team_key text    NOT NULL,
    name     text    NOT NULL,
    score    integer NOT NULL DEFAULT 0,
    eliminated boolean NOT NULL DEFAULT false,
    PRIMARY KEY (match_id, team_key)
);

CREATE TABLE match_players (
    match_id uuid   NOT NULL REFERENCES matches (id) ON DELETE CASCADE,
    steam_id bigint NOT NULL,
    team_key text   NOT NULL,
    alive    boolean NOT NULL DEFAULT true,
    PRIMARY KEY (match_id, steam_id)
);
CREATE INDEX match_players_steam_idx ON match_players (steam_id);

CREATE TABLE rounds (
    match_id        uuid    NOT NULL REFERENCES matches (id) ON DELETE CASCADE,
    round           integer NOT NULL,
    started_at      bigint,
    ended_at        bigint,
    winner_team_key text,
    PRIMARY KEY (match_id, round)
);

-- Raw telemetry. Hash-partitioned by server so that a server's events are co-located and the
-- table can later be split (or detached per partition) without a rewrite. Dedupe keys:
-- (server_id, secret_epoch, seq) and (server_id, event_id).
CREATE TABLE telemetry_events (
    server_id    uuid    NOT NULL,
    secret_epoch integer NOT NULL,
    seq          bigint  NOT NULL,
    event_id     uuid    NOT NULL,
    occurred_at  bigint  NOT NULL,
    received_at  bigint  NOT NULL,
    match_id     uuid,
    match_key    text,
    round        integer,
    kind         text    NOT NULL,
    -- SteamID64s taking part in the event (attacker, victim, player, reviver)
    involved     bigint[] NOT NULL DEFAULT '{}',
    payload      jsonb   NOT NULL,
    PRIMARY KEY (server_id, secret_epoch, seq),
    UNIQUE (server_id, event_id)
) PARTITION BY HASH (server_id);

CREATE TABLE telemetry_events_p0 PARTITION OF telemetry_events FOR VALUES WITH (MODULUS 4, REMAINDER 0);
CREATE TABLE telemetry_events_p1 PARTITION OF telemetry_events FOR VALUES WITH (MODULUS 4, REMAINDER 1);
CREATE TABLE telemetry_events_p2 PARTITION OF telemetry_events FOR VALUES WITH (MODULUS 4, REMAINDER 2);
CREATE TABLE telemetry_events_p3 PARTITION OF telemetry_events FOR VALUES WITH (MODULUS 4, REMAINDER 3);

CREATE INDEX telemetry_events_event_idx ON telemetry_events (event_id);
CREATE INDEX telemetry_events_match_idx ON telemetry_events (match_id, occurred_at);
CREATE INDEX telemetry_events_involved_idx ON telemetry_events USING gin (involved);

-- ------------------------------------------------------------------ clips & uploads

CREATE TABLE clips (
    id               uuid PRIMARY KEY,
    owner_id         uuid   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at       bigint NOT NULL,
    registered_at    bigint NOT NULL,
    title            text   NOT NULL,
    duration_ms      bigint NOT NULL,
    size_bytes       bigint NOT NULL,
    sha256           text,
    -- full ClipMetadata as registered (local_path stripped); owner/upload/verified are
    -- recomputed from columns on read
    metadata         jsonb  NOT NULL,
    object_key       text   NOT NULL,
    upload_status    text   NOT NULL DEFAULT 'not_uploaded'
                     CHECK (upload_status IN ('not_uploaded', 'uploading', 'uploaded')),
    uploaded_at      bigint,
    -- highlight (denormalised for admin queries)
    highlight_id     uuid,
    highlight_score  real   NOT NULL DEFAULT 0,
    highlight_kinds  text[] NOT NULL DEFAULT '{}',
    player_steam_id  bigint,
    verified         boolean NOT NULL DEFAULT false,
    match_id         uuid,
    tournament_id    uuid,
    tournament_name  text,
    team_names       text[] NOT NULL DEFAULT '{}',
    -- editorial workflow
    review_status    text   NOT NULL DEFAULT 'pending'
                     CHECK (review_status IN ('pending', 'approved', 'rejected', 'needs_edit')),
    review_note      text,
    reviewed_by      uuid REFERENCES users (id) ON DELETE SET NULL,
    reviewed_at      bigint,
    assigned_editor  uuid REFERENCES users (id) ON DELETE SET NULL,
    assigned_at      bigint
);
CREATE UNIQUE INDEX clips_owner_sha_idx ON clips (owner_id, sha256) WHERE sha256 IS NOT NULL;
CREATE INDEX clips_owner_created_idx ON clips (owner_id, created_at DESC, id DESC);
CREATE INDEX clips_queue_created_idx ON clips (created_at DESC, id DESC) WHERE upload_status = 'uploaded';
CREATE INDEX clips_queue_score_idx ON clips (highlight_score DESC, id DESC) WHERE upload_status = 'uploaded';
CREATE INDEX clips_review_idx ON clips (review_status) WHERE upload_status = 'uploaded';
CREATE INDEX clips_match_idx ON clips (match_id) WHERE match_id IS NOT NULL;
CREATE INDEX clips_tournament_idx ON clips (tournament_id) WHERE tournament_id IS NOT NULL;
CREATE INDEX clips_player_idx ON clips (player_steam_id) WHERE player_steam_id IS NOT NULL;
CREATE INDEX clips_kinds_idx ON clips USING gin (highlight_kinds);
CREATE INDEX clips_assigned_idx ON clips (assigned_editor) WHERE assigned_editor IS NOT NULL;

CREATE TABLE uploads (
    id                 uuid PRIMARY KEY,
    clip_id            uuid   NOT NULL REFERENCES clips (id) ON DELETE CASCADE,
    owner_id           uuid   NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    object_key         text   NOT NULL,
    provider_upload_id text   NOT NULL,
    state              text   NOT NULL CHECK (state IN ('created', 'uploading', 'completed', 'aborted')),
    size_bytes         bigint NOT NULL,
    sha256             text   NOT NULL,
    content_type       text   NOT NULL,
    part_size          bigint NOT NULL,
    part_count         integer NOT NULL,
    created_at         bigint NOT NULL,
    updated_at         bigint NOT NULL,
    completed_at       bigint
);
CREATE UNIQUE INDEX uploads_active_clip_idx ON uploads (clip_id) WHERE state IN ('created', 'uploading');
CREATE INDEX uploads_owner_idx ON uploads (owner_id, state);

-- ------------------------------------------------------------------ highlights

CREATE TABLE highlights (
    id              uuid PRIMARY KEY,
    user_id         uuid REFERENCES users (id) ON DELETE SET NULL,
    player_steam_id bigint NOT NULL,
    match_id        uuid REFERENCES matches (id) ON DELETE SET NULL,
    round           integer,
    score           real   NOT NULL,
    kinds           text[] NOT NULL DEFAULT '{}',
    title           text   NOT NULL,
    window_start    bigint NOT NULL,
    window_end      bigint NOT NULL,
    peak_ms         bigint NOT NULL,
    event_ids       uuid[] NOT NULL DEFAULT '{}',
    body            jsonb  NOT NULL,
    status          text   NOT NULL DEFAULT 'detected'
                    CHECK (status IN ('detected', 'delivered', 'saved', 'skipped')),
    created_at      bigint NOT NULL,
    acked_at        bigint
);
CREATE INDEX highlights_player_idx ON highlights (player_steam_id, created_at DESC);
CREATE INDEX highlights_match_idx ON highlights (match_id, score DESC);

-- ------------------------------------------------------------------ collections

CREATE TABLE collections (
    id          uuid PRIMARY KEY,
    name        text   NOT NULL,
    description text,
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at  bigint NOT NULL
);

CREATE TABLE collection_items (
    collection_id uuid    NOT NULL REFERENCES collections (id) ON DELETE CASCADE,
    clip_id       uuid    NOT NULL REFERENCES clips (id) ON DELETE CASCADE,
    position      integer NOT NULL,
    added_by      uuid REFERENCES users (id) ON DELETE SET NULL,
    added_at      bigint  NOT NULL,
    PRIMARY KEY (collection_id, clip_id)
);

-- ------------------------------------------------------------------ audit

CREATE TABLE audit_log (
    id            bigserial PRIMARY KEY,
    at            bigint NOT NULL,
    actor_user_id uuid,
    action        text   NOT NULL,
    target_type   text,
    target_id     text,
    ip            text,
    details       jsonb  NOT NULL DEFAULT '{}'
);
CREATE INDEX audit_log_at_idx ON audit_log (at DESC);
CREATE INDEX audit_log_actor_idx ON audit_log (actor_user_id, at DESC);
CREATE INDEX audit_log_action_idx ON audit_log (action, at DESC);
