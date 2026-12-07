# tools/qa

QA helper scripts (shellcheck-clean: `shellcheck -x tools/qa/*.sh`).

| Script | Purpose |
|---|---|
| `e2e.sh [--strict]` | Real `csl-api` + PostgreSQL 16 + moto; runs `e2e_server_pipeline` |
| `verify-all.sh` | Full CLAUDE.md verification suite, Markdown summary |
| `pg.sh` | Local PostgreSQL helper (only touches `csl_qa_*` databases) |
| `s3-emulator.sh` | moto S3 emulator start/stop/status |
| `media-check.sh`, `gen-fixtures.sh`, `selftest.sh` | Media validation and fixtures |

## Concurrent runs are isolated (F-72)

Two `e2e.sh` / `verify-all.sh` runs on one machine (for example two git worktrees) no longer
share state:

* Database: `csl_qa_<run>_<pid>_<epoch>_<random>` (for example `csl_qa_e2e_1637_1796640225_7d405f`),
  dropped at exit unless `CSL_QA_KEEP_DB=1`.
* Stale cleanup: at start, `pg.sh prune <run> 6` drops `csl_qa_<run>_*` databases older than 6 h
  whose owning pid is no longer alive (`kill -0`). A database whose pid is alive is never dropped.
* moto port: a free port in 5131..5330 (bind-tested, plus a machine-wide claim directory
  `${TMPDIR:-/tmp}/csl-qa-ports-<uid>` so simultaneous starts cannot pick the same one). The run
  always starts and stops its own moto.
* Overrides: `CSL_QA_E2E_DB` / `CSL_QA_E2E_PORT` (e2e.sh), `CSL_QA_S3_PORT` (verify-all.sh).
  With an explicit port an already-running moto there is reused and left running; an explicit
  database name is dropped at exit like a generated one.
* `s3-emulator.sh` and `pg.sh` called by hand keep their documented defaults (port 5102,
  names you pass).
