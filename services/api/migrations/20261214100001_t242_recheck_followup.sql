-- T2.42 (review R-04, R-05, R-12): follow-up to 20261213100001_t239_file_audio_recheck.sql.
-- Forward-only, additive (a nullable column without default: no table rewrite).
--
-- file_audio_rechecked_at (Unix ms): a recheck recorded a check for this clip. The recheck
-- eligibility is "never checked, or the stored outcome is not 'checked' and no recheck has looked
-- at it yet" (R-05 lets a clip with an unreadable outcome be re-read once, after a scanner
-- improvement); a recheck that stays unreadable is final, so the operator loop terminates (R-04).
ALTER TABLE clips ADD COLUMN file_audio_rechecked_at bigint;

-- R-12: the partial index created by the T2.39 migration (clips_file_audio_recheck_idx) used a
-- plain CREATE INDEX inside that migration's transaction. That takes a SHARE lock on `clips`
-- for one scan of the table, which blocks registrations and verifier updates meanwhile. It is
-- left as it is: the migration is already applied (editing it would change its checksum and
-- make sqlx refuse the database), the index is partial (`WHERE file_audio_recheck_requested`,
-- no row matches on a fresh column default), and the scan is short at the current table size.
-- sqlx can run a migration outside a transaction (`-- no-transaction` on the first line), which
-- is what `CREATE INDEX CONCURRENTLY` needs; any future index on `clips` for a large deployment
-- should be created that way, in its own migration file (one statement per no-transaction file).
