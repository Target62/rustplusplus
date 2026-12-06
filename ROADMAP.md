# Roadmap

| Phase | Goal | Exit criteria |
|---|---|---|
| P0 Foundation | Architecture, contracts, workspace, docs | `cargo test` green; ADRs 0001–0010 |
| P1 Parallel build | Recording core, audio core, highlights engine, telemetry+plugin, storage+uploader, backend+DB, desktop UI, QA harness | Each component compiles (Linux + Windows check), unit/integration tests pass, agent reports filed |
| P2 Integration | Desktop ↔ recorder IPC, desktop ↔ backend (auth, WS, uploads), backend ↔ storage, highlights in backend, admin dashboard, CI pipelines | End-to-end test: synthetic telemetry → highlight → desktop save (simulated recorder on Linux) → upload to S3 emulator → visible in admin |
| P3 Hardening | Security audit, performance benchmarks, code review, crash recovery, installer/updater | No open high/critical findings; benchmarks recorded; installer builds in CI |
| P4 Hardware & live validation (external) | Windows hardware matrix (NVIDIA/AMD/Intel), live R2, CSL servers running plugin, EAC compatibility confirmation with CSL/Facepunch | Measured <3–5 % FPS loss; live clip pipeline verified on a CSL server |
| P5 Release | Signed installer, auto-update channel, docs | v1.0.0 tagged |
