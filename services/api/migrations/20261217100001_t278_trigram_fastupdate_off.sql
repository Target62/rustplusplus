-- T2.78 (F-84): trigram GIN indexes without the fast-update pending list.
--
-- With `fastupdate = on` (the default) new entries sit in an unsorted pending list until a
-- (auto)vacuum or `gin_clean_pending_list()` merges them. Every search then scans the whole
-- pending list in addition to the index, so no-match filters (`tournament=`, `team=`,
-- `player=`) cost more or less depending on autovacuum timing (BENCHMARKS.md T2.71: 2.1-2.8 ms /
-- 206 buffers with a pending list against 0.2-0.7 ms / 24 buffers after a flush).
-- Turning it off makes search latency independent of vacuum timing.
--
-- Trade-off: inserts into `clips` (uploaded rows) and `users` that touch the indexed columns
-- (`tournament_name`, `team_names`, `display_name`) now update the GIN index directly, which is
-- slightly slower per row than appending to the pending list. Bulk loads pay it up front.
--
-- SET (fastupdate = off) does not flush by itself, so flush any existing list here.
-- Forward-only.

ALTER INDEX clips_tournament_name_trgm_idx SET (fastupdate = off);
ALTER INDEX clips_team_names_trgm_idx SET (fastupdate = off);
ALTER INDEX users_display_name_trgm_idx SET (fastupdate = off);

SELECT gin_clean_pending_list('clips_tournament_name_trgm_idx'::regclass);
SELECT gin_clean_pending_list('clips_team_names_trgm_idx'::regclass);
SELECT gin_clean_pending_list('users_display_name_trgm_idx'::regclass);
