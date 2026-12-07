-- ADR-0018 phase 1b (T2.93, task 10): the outbox row carries the resolved match id of each
-- accepted event, parallel to `seqs` (`IngestOutcome.event_matches`). The ingest transaction
-- stores `telemetry_events.match_id` from the pre-insert lookup and a fix-up, while
-- `event_matches` holds the id resolved afterwards (a `MatchStarted` upsert can resolve to
-- another id), so the two are not provably equal; the listener therefore reads this column
-- and never `telemetry_events.match_id`. Expand-only: nullable (rows live 10 minutes; a row
-- without it means "no per-event match"). Elements may be NULL (event without a match).
ALTER TABLE realtime_outbox ADD COLUMN event_matches uuid[];
