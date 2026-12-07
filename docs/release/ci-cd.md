# CI/CD overview

Owner: Agent 13. Workflows: `.github/workflows/ci.yml`, `release.yml`, `update-channels.yml`.
Helper scripts: `.github/scripts/`. Validated locally with `actionlint` 1.7.12 (incl. shellcheck of
every `run:` block) and `shellcheck`; **nothing has run on GitHub yet**.

## Job map (ci.yml)

Triggers: push to `main`, every pull request, nightly (03:17 UTC), manual (`long_tests`).
Concurrency: one run per ref, older runs cancelled (nightly never cancelled). Default token is
read-only (`permissions: contents: read`); only `release.yml` jobs that create/upload release
assets get `contents: write`.

| Job | Runner | What it gates |
|---|---|---|
| `rust-linux` | ubuntu-latest + Postgres 16 service | shellcheck, `fmt --check`, `clippy -D warnings` (workspace, all targets), `cargo check --target x86_64-pc-windows-msvc -p csl-capture -p csl-audio`, moto S3 emulator started first, then `cargo test --workspace` with `CSL_REQUIRE_S3=1` (S3 tests cannot skip), storage/uploader emulator tests with a SKIP-marker check, release-mode audio drift simulation (main, nightly, or manual). See `ci.md` |
| `rust-release-check` | ubuntu-latest | release compile gate (T2.108, R105-01): `cargo check --release --workspace --locked` (libs + bins; not `--all-targets`, because csl-uploader's self dev-dependency enables the dev-only `dev-loopback` feature whose build guard aborts release builds) plus `cargo check --release --locked -p csl-api --all-targets` and the Windows cross check in release; superset of the `services/api/Dockerfile` build, catches debug-only code (`cfg(debug_assertions)` hooks) that breaks the release image. Own cache prefix `v1-linux-release`. The Docker image itself is not built in CI (only hadolint in `lint-meta`); the release check covers its compile step |
| `e2e` | ubuntu-latest + Postgres 16 service | `tools/qa/e2e.sh --strict` (real `csl-api` + PG 16 + moto/botocore venv); fails on reproduced findings or a skip (T2.14, F-33). See `ci.md` |
| `rust-windows` | windows-latest | clippy and tests for `csl-capture`, `csl-audio`, `csl-contracts` natively (first time Windows-only code is **linked**), release build of `csl-recorder.exe` uploaded as an artifact, then `cargo check`/`clippy --target x86_64-pc-windows-msvc` of `apps/desktop/src-tauri` with the real recorder staged as the externalBin sidecar (m-14) |
| `web` (matrix desktop, admin) | ubuntu-latest | Node 22 + pnpm (store cached): install `--frozen-lockfile`, typecheck, lint (`--if-present`), test, build; skipped with a notice while `apps/<app>/package.json` does not exist; admin `dist` uploaded for the image build |
| `desktop-check` | ubuntu-latest | webkit2gtk deps, frontend build, placeholder sidecar, `cargo clippy`/`cargo test` in `apps/desktop/src-tauri`; skipped until it exists |
| `plugin` | ubuntu-latest | compiles `CSLTelemetry.cs` against Rust server + Oxide.Rust assemblies (below) |
| `security` | ubuntu-latest | `cargo audit` and `cargo deny` for the root lock and for the desktop lock (`.github/deny-desktop.toml`, no ignores), `pnpm audit --prod` for both apps - all **blocking** since T2.14 (SEC-203). See `ci.md` |
| `lint-meta` | ubuntu-latest | actionlint, env-reference drift check, updater-config guard (SEC-216), version consistency, hadolint on the Dockerfile |
| `ci-ok` | ubuntu-latest | single aggregate check for branch protection (fails if any job failed/cancelled) |

Branch protection should require only `ci-ok`.

### Why some jobs are advisory

* **security**: now blocking (T2.14, SEC-203); the notes below on advisory behaviour are
  historical. A new advisory fails PRs until the lock is updated or an ignore is justified.
* **plugin**: `continue-on-error` unless the repository variable `CSL_PLUGIN_JOB_BLOCKING` is
  `true`. Reason: the job has never executed and depends on third-party downloads (SteamCMD
  anonymous login, Oxide.Rust release asset names) whose exact layout could not be verified
  offline. After one green run, set the variable to make it a hard gate. If it fails, the fix is
  almost always in `.github/scripts/fetch-plugin-refs.sh` (`OXIDE_REPO`, `OXIDE_ASSET`) or the C#
  language level (`PLUGIN_LANGVERSION`, default 7.3).

### Plugin compile details

1. `fetch-plugin-refs.sh`: SteamCMD (`app_update 258550`, anonymous) downloads the Rust dedicated
   server (several GB; disk is freed first), only `RustDedicated_Data/Managed/*.dll` is kept, then
   the Oxide.Rust release zip overlays `Oxide.*.dll` and the patched `Assembly-CSharp.dll`. The result
   (~100-200 MB) is cached with a weekly key, so the slow download happens once a week.
2. `compile-plugin.sh`: generates a throw-away `.csproj` (net48, `Microsoft.NETFramework.ReferenceAssemblies`
   from NuGet, C# 7.3) referencing those DLLs and runs `dotnet build`. Compile-only; it does not run
   the plugin. Carbon-specific references are not covered yet (add a second matrix entry using the
   Carbon release's reference assemblies when CSL confirms Carbon).

### Windows runners

Hosted Windows runners have no GPU, no hardware encoder MFTs and typically no audio endpoints.
Tests in `csl-capture`/`csl-audio` that need WGC, MFT hardware or WASAPI devices must detect that
and skip (return early with a `SKIP:` message). If a test fails on the runner only because the
device is missing, fix the test (skip), not the workflow. Real hardware validation stays manual
(release checklist) until a self-hosted GPU runner exists.

## Action pinning policy

Actions are referenced by **major-version tag** (`actions/checkout@v4`, `Swatinem/rust-cache@v2`,
`tauri-apps/tauri-action@v0`, ...), `dtolnay/rust-toolchain@stable`. Reason: SHAs could not be
looked up offline, and the Dependabot configuration (`.github/dependabot.yml`, weekly, grouped)
keeps majors current. Supply-chain hardening to do once the repo is on GitHub: pin third-party
(non-`actions/*`) actions to full commit SHAs (`pinact run` does it mechanically and Dependabot
then updates SHAs), and enable "Require actions to be pinned to a full-length commit SHA" in the
repository Actions policy.

Tool downloads in workflows are version-pinned (`actionlint` 1.7.7 script, `cargo-chef` 0.1.71,
`taiki-e/install-action` installs the latest release of cargo-audit/-deny/-cyclonedx).

## Release workflow (release.yml)

Trigger: push tag `vX.Y.Z[-pre]`, or manual dispatch with an existing tag.

1. `prepare`: `sync-version.sh --check --expect <tag>` - the tag must equal the workspace version
   and every copy (tauri.conf.json, package.json, Tauri crate) must match. Pre-release if the
   version has a `-suffix`.
2. `desktop-windows`: builds `csl-recorder.exe` (release) and stages it as the Tauri sidecar
   `apps/desktop/src-tauri/binaries/csl-recorder-x86_64-pc-windows-msvc.exe`; selects the signing mode;
   signs the sidecar; builds the NSIS installer with `tauri-apps/tauri-action` (draft release, updater
   artifacts + `latest.json` when the updater key exists); computes `SHA256SUMS.txt`.
3. `sbom`: CycloneDX 1.5 JSON for every Rust workspace member and the Tauri crate (cargo-cyclonedx), best-effort npm SBOMs.
4. `finalize`: attaches SBOMs and checksums to the **draft** release (by release id, because drafts
   cannot be addressed by tag). Nothing is published automatically.

`update-channels.yml` runs when a release is published and refreshes the rolling `channel-beta`
manifest (see `updates-and-rollback.md`).

### Required repository secrets and variables

| Name | Kind | Required | Purpose |
|---|---|---|---|
| `TAURI_SIGNING_PRIVATE_KEY` | secret | for auto-update | minisign key (`pnpm tauri signer generate`); without it no updater artifacts are produced |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | secret | if the key has a password | |
| `WINDOWS_CERTIFICATE` | secret | for PFX signing | base64 of the `.pfx` (`[Convert]::ToBase64String([IO.File]::ReadAllBytes("cert.pfx"))`) |
| `WINDOWS_CERTIFICATE_PASSWORD` | secret | for PFX signing | |
| `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET` | secrets | for Azure signing | service principal with the "Trusted Signing Certificate Profile Signer" role |
| `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE` | **variables** | for Azure signing | e.g. `https://eus.codesigning.azure.net`, account name, certificate profile |
| `CSL_PLUGIN_JOB_BLOCKING` | variable | optional | `true` makes the plugin compile job a hard gate |

Signing mode precedence: Azure (all three secrets + three variables) > PFX > unsigned. With
neither, the build proceeds **unsigned**: a workflow warning is emitted and the release body
starts with "UNSIGNED BUILD - not for distribution". The updater public key (not a secret) is
committed in `tauri.conf.json` (`plugins.updater.pubkey`); the private key must never be.

The default `GITHUB_TOKEN` is enough for the release; no PAT is needed. Repository setting
required: Actions -> "Workflow permissions" must allow creating releases (the jobs request
`contents: write` explicitly).

## Known gaps / what only a real run will tell

* Every workflow is unrun. Expected first-run fixes: deny.toml schema, Oxide asset names, pnpm
  scripts names in the apps (`typecheck`, `test`, `build` are assumed; `lint` optional), Tauri
  `--config` merge path quoting on Windows.
* `services/api` cannot start in release builds until `R2Store` is wired (`build_store`); the
  Docker image builds regardless. Without storage the container exits at startup (fail-fast), which
  orchestrators report as a crash loop; that is intentional.
* No container publishing job yet (registry undecided).
* No coverage upload, no Playwright/e2e job (admin/desktop agents own the tests; add a job when
  they exist).
* Hosted-runner Windows tests may need `skip` handling for missing devices (see above).
