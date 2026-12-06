# Testing

Owner: Agent 12 (QA). Results are consolidated by the lead after independent verification.

## Environments
* Linux dev container: unit + integration tests, Postgres 16 (`pg_ctlcluster 16 main start`),
  S3 emulator (moto server via `tools/qa`), ffmpeg/ffprobe for media validation.
  Test DB: `postgres://postgres:postgres@localhost:5432/csl_test` (created by `tools/qa`).
* Windows CI (GitHub Actions `windows-latest`): build, Windows-only unit tests, WGC/MF smoke
  tests where a GPU/session is available (hosted runners have no hardware encoders — software
  MFT path only).
* Hardware matrix (manual, P4): NVIDIA RTX, AMD RX, Intel Arc/iGPU.

## Results log
| Date | Scope | Command | Result | Verified by |
|---|---|---|---|---|
| 2026-12-06 | csl-contracts | `cargo test -p csl-contracts` | 6 passed | Lead |
| 2026-12-06 | Workspace (all crates, Postgres-backed API tests) | `cargo test --workspace` after T2.0 | 403 passed, 0 failed, 11 ignored | Lead |
| 2026-12-06 | Desktop UI | `pnpm test` (apps/desktop) | 112 passed | Lead |
| 2026-12-06 | Admin UI | `pnpm test` (apps/admin) | 85 passed | Lead |
| 2026-12-06 | Storage/uploader vs S3 emulator | `run-emulator-tests.sh`, uploader e2e_moto | 6 + 1 passed | Lead |
| 2026-12-06 | Audio 4 h drift sim | `cargo test --release -p csl-audio -- --include-ignored` | 45 passed | Lead |
