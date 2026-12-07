# CI hardening (T2.14)

Companion to [ci-cd.md](ci-cd.md) (job map, secrets, pinning). This page documents the jobs and
guards added for code-review items M-2 and m-14 and security items SEC-203 and SEC-216. None of
these workflows could run on GitHub from the authoring environment; they were validated with
actionlint, shellcheck and by running the same commands locally (see the agent report).

## S3 and e2e coverage (M-2, F-33)

Problem: `services/api/tests/r2_storage.rs` and `tests/integration/tests/e2e_server_pipeline.rs`
print `SKIP` and pass when no emulator or e2e environment is configured, which is what CI did.

* `rust-linux` starts moto (`tools/qa/s3-emulator.sh start`) **before** `cargo test --workspace`
  and exports `CSL_S3_TEST_ENDPOINT` and friends through `$GITHUB_ENV`. Postgres 16 is the service
  container; the DB URL variables are job-level env.
* `CSL_REQUIRE_S3=1` (job env) turns a skip into a failure in the two test files above. This is
  the only test-side change: an `assert!`/`ensure!` on the variable right before the existing SKIP
  message. Outside CI nothing changes (the variable is unset and the tests still skip).
* `csl-storage` (`s3_emulator`) and `csl-uploader` (`e2e_moto`) do not read the variable. Their
  dedicated single-threaded step runs with `--nocapture`, tees the output and fails if it contains
  a `SKIP:` / `SKIPPED` marker.
* The moto virtualenv (`tools/.venv`) is cached on the hash of `tools/qa/s3-emulator.sh`.
* Job `e2e` runs `tools/qa/e2e.sh --strict` with a Postgres 16 service container, the cached venv
  (moto + botocore, used as the SigV4 oracle through `CSL_SIGV4_PYTHON`) and `Swatinem/rust-cache`.
  `--strict` fails on the open findings the run reproduces and also exports `CSL_REQUIRE_S3=1`.
  The job is part of `ci-ok`.
* Not done: the MinIO leg for signature enforcement (second half of F-33); moto does not verify
  presigned signatures.

## Desktop crate on Windows (m-14)

`rust-windows` additionally builds the desktop frontend (`pnpm build`, `frontendDist` is `../dist`)
and runs `cargo check` and `cargo clippy --all-targets --target x86_64-pc-windows-msvc` in
`apps/desktop/src-tauri` (its own workspace and lock, own cache key).

externalBin sidecar: `tauri-build` requires `binaries/csl-recorder-<triple>.exe` to exist. The job
already builds `csl-recorder.exe` (release) for the artifact, so it **stages that real binary**
under `apps/desktop/src-tauri/binaries/csl-recorder-x86_64-pc-windows-msvc.exe`, exactly like
`release.yml`. No empty placeholder is used on Windows. The Linux `desktop-check` job still creates
an empty placeholder for the host triple, because nothing is executed there.

## Supply chain (SEC-203)

`security` is blocking and covers both lockfiles:

| Step | Scope |
|---|---|
| `cargo audit --file Cargo.lock` | root lock, reads `.cargo/audit.toml` (ignores RUSTSEC-2023-0071, RUSTSEC-2026-0459) |
| `cargo audit --file Cargo.lock` in `apps/desktop/src-tauri` | desktop lock; run from that directory so the root `.cargo/audit.toml` is **not** read: no ignores |
| `cargo deny --config deny.toml check advisories licenses bans sources` | root workspace |
| `cargo deny --manifest-path apps/desktop/src-tauri/Cargo.toml --config .github/deny-desktop.toml check ...` | desktop workspace, no ignores, `licenses` added (MPL-2.0 and `Apache-2.0 WITH LLVM-exception` allowed for Tauri's transitive crates) |
| `pnpm audit --prod` | `apps/desktop`, `apps/admin` |

The RUSTSEC-2026-0459 ignore (libsqlite3-sys 0.30 in the root lock, pinned by sqlx 0.8's optional
sqlite driver) is documented as valid for the **root lock only**. The earlier claim that the
desktop workspace resolves a fixed rusqlite was false for `apps/desktop/src-tauri/Cargo.lock`.

Current baseline of the desktop lock (2026-12-07, local advisory DB of 1617 advisories): 4
vulnerabilities (RUSTSEC-2026-0459 libsqlite3-sys 0.30.1, RUSTSEC-2026-0009 time 0.3.45,
RUSTSEC-2026-0194/0195 quick-xml 0.38.4) plus 4 unmaintained warnings (chrono, zbus_names, zvariant,
zvariant_derive; warnings do not fail `cargo audit`). The `security` job therefore fails until
Agent 07's lockfile update (T2.13c: `rusqlite` 0.43, `time` >= 0.3.47, quick-xml fix) lands. That is
intended: it is the SEC-203 gate. Do not "fix" it by adding ignores to `.github/deny-desktop.toml`
without an ADR note.

## Updater guard (SEC-216)

`.github/scripts/check-updater-config.sh` (run in `lint-meta`) fails when `tauri-plugin-updater` is
a dependency of the desktop crate while `plugins.updater.pubkey` is empty, when any updater
endpoint is not `https://`, or when `dangerousInsecureTransportProtocol` appears in the updater
config. While the plugin is not linked the empty pubkey is allowed (inert config).

The updater **private** key must live only in CI secrets (`TAURI_SIGNING_PRIVATE_KEY`, used by the
`release.yml` build step). Recommended hardening, not applied here because it needs repository
settings: create a GitHub `release` environment with required reviewers, move the signing secrets
into it and add `environment: release` to the release job.

## Dev-loopback guard (R-DEV, T2.26)

`lint-meta` runs `.github/scripts/check-release-features.sh` (no `dev-loopback` / `--all-features`
in release or bundle steps); `desktop-check` runs `.github/scripts/assert-release-guard.sh`, which
requires `cargo check --release --features dev-loopback` on the desktop crate to fail with the
`compile_error!` guard. Details and the local dev command: [dev-loopback.md](dev-loopback.md).
`release.yml` also exports the repository variable `CSL_UPLOAD_HOSTS` to the desktop build
([upload-hosts.md](upload-hosts.md)).
