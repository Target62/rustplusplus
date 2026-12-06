# Agent 13 - DevOps and Distribution

## 2026-12-06 - T2.5 CI/CD (round 1)

### Tasks completed
* CI workflow (`ci.yml`): rust-linux, rust-windows, web (desktop/admin, guarded), desktop-check
  (guarded), plugin compile, security, lint-meta, aggregate `ci-ok`.
* Release workflow (`release.yml`) and channel manifest workflow (`update-channels.yml`).
* Backend container: `services/api/Dockerfile` + `Dockerfile.dockerignore`.
* `infra/deploy/`: README with decision matrix / migrations / backups, compose + Caddy, Fly example,
  env reference + drift check, backup script.
* `docs/release/`: `ci-cd.md`, `versioning.md`, `release-checklist.md`, `updates-and-rollback.md`,
  `crash-reporting.md`, `code-signing.md`, `tauri-bundle-config.md`.

### Files
`.github/workflows/{ci,release,update-channels}.yml`, `.github/dependabot.yml`, `.github/deny.toml`,
`.github/scripts/{fetch-plugin-refs,compile-plugin,sync-version,release-attach}.sh`,
`services/api/Dockerfile`, `services/api/Dockerfile.dockerignore`,
`infra/deploy/*`, `docs/release/*`, this file.

### Validation performed (Linux container)
| Check | Result |
|---|---|
| `actionlint` 1.7.12 on all three workflows (includes shellcheck on `run:` blocks) | clean |
| `shellcheck` on `.github/scripts/*.sh`, `infra/deploy/*.sh` | clean |
| `hadolint` on `services/api/Dockerfile` | clean (two documented `DL3008` ignores) |
| `docker compose config` on `docker-compose.prod.yml` with `env.example` | valid |
| TOML parse of `fly.toml.example`, `deny.toml` | valid |
| `infra/deploy/check-env-reference.sh` | in sync (25 variables) |
| `sync-version.sh --check --expect v0.1.0` / `v0.2.0` | passes / fails as intended |

### NOT validated (needs a real GitHub run / Docker daemon / Windows)
* Every workflow job has never executed. In particular: the `plugin` job (SteamCMD + Oxide.Rust
  asset names are guesses, hence advisory until `CSL_PLUGIN_JOB_BLOCKING=true`), `rust-windows`
  (first link of Windows-only code; tests needing devices may need `skip` handling), `release.yml`
  (tauri-action inputs, `--config` override merge, signing steps), `cargo deny` config schema.
* `docker build` (no daemon here): cargo-chef flow, the `apps/admin/dis[t]` optional-COPY idiom, base
  image tag `rust:1.97-slim-bookworm`.
* NSIS hook snippet and updater channel logic (documents only).

### Outstanding issues
1. Backend release binary cannot start until `R2Store` is wired in `build_store()` (Agent 08/06).
2. The backend does not serve the admin SPA; image sets `CSL_ADMIN_DIR=/srv/admin` as the proposed contract.
3. Hosting provider undecided; code-signing credential and updater key pair do not exist.
4. Action versions are major tags, not SHAs (see `ci-cd.md`).

### Dependencies on other agents / proposed changes
* **Lead (root files):** add `/apps/desktop/src-tauri/binaries/` to `.gitignore`; apply
  `docs/release/tauri-bundle-config.md` to `tauri.conf.json` once the desktop agent merges; add
  `externalBin` placeholder handling if `desktop-check` complains; create branch protection requiring
  `ci-ok`; set secrets/variables from `ci-cd.md`; decide hosting (ADR).
* **Desktop (07):** scripts `typecheck`/`test`/`build`(/`lint`); `packageManager` field in
  package.json; sidecar spawning + updater channel setting; no update while recording; crash-folder UI.
* **Admin (09):** same pnpm scripts; `dist/` is the artifact consumed by the Docker build.
* **Backend (08):** serve `CSL_ADMIN_DIR` under `/admin`; `migrate` subcommand; wire R2; optional
  `GET /version` and `POST /v1/crash-reports` (design in `crash-reporting.md`).
* **Recording (02):** crash handler / minidump writer, version resource for `csl-recorder.exe`,
  device-less test skips on hosted Windows runners.
* **QA (12):** Windows tests must skip, not fail, without GPU/audio endpoints.

### Recommended next steps
1. Push the branch, watch the first CI run, fix the unavoidable first-run issues listed above.
2. Make `ci-ok` the required check; flip `security` and `plugin` to blocking after a clean baseline.
3. Choose hosting and signing path; dry-run `release.yml` with a `v0.1.0-beta.1` tag on an unsigned build.
