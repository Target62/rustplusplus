-- T2.80 (T77-03): per-upload reaper bookkeeping.
--
-- `reap_next_at` (epoch ms): the reaper skips the row until then. It is set to a short lease
-- when the reaper claims the row (so the provider call runs outside any row lock and two
-- runs do not take the same row) and to an exponential backoff after a provider failure, so
-- permanently failing uploads move behind newer ones instead of starving them.
-- `reap_attempts`: consecutive provider failures (drives the backoff).
ALTER TABLE uploads
    ADD COLUMN reap_attempts integer NOT NULL DEFAULT 0,
    ADD COLUMN reap_next_at  bigint  NOT NULL DEFAULT 0;
