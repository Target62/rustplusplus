# Running the desktop against a local http backend (R-DEV)

Debug builds can talk to a local `http://` backend (for example `csl-api` on `127.0.0.1:8080`
with the moto S3 emulator from `tools/qa/s3-emulator.sh`). Two things are needed:

1. Point the app at the backend: `CSL_API_URL=http://127.0.0.1:8080` (debug builds only accept
   an `http` API origin when it is loopback).
2. Allow `http` loopback **storage** for upload parts with the dev-only cargo feature:

```bash
cd apps/desktop
CSL_API_URL=http://127.0.0.1:8080 pnpm tauri dev --features dev-loopback
```

Without `--features dev-loopback` the uploader refuses `http` part URLs (SEC-211) even in a debug
build; the API calls still work, the first multipart upload fails with a URL-policy error.

The feature is declared in `apps/desktop/src-tauri/Cargo.toml` (`dev-loopback =
["csl-uploader/dev-loopback"]`, not in `default`). It enables `UrlPolicy::allow_loopback_http`
only while the API itself is an `http` loopback origin.

## Why it cannot reach a release

| Layer | What it does |
|---|---|
| `compile_error!` in `apps/desktop/src-tauri/src/lib.rs` | `cfg(all(feature = "dev-loopback", not(debug_assertions)))`: a release profile build with the feature does not compile |
| `.github/scripts/assert-release-guard.sh` (CI job `desktop-check`) | runs `cargo check --release --features dev-loopback` and **fails the job if that succeeds** or fails for another reason: proves the guard is still there. Linux only (the guard is platform independent; the job already has the Tauri system libraries) |
| `.github/scripts/check-release-features.sh` (CI job `lint-meta`) | fails if `release.yml` / `update-channels.yml` mention `dev-loopback` or `--all-features` at all, if `ci.yml` combines them with `tauri build`, `tauri-action`, `--bundles` or `--release`, if the crate's `default` features list the feature, or if `tauri.conf.json` build hooks reference it |

Rules for release/bundle workflow steps: never pass `--features` to the desktop build, never use
`--all-features` (it would turn the feature on; the compile guard would then fail the release,
which is the intended backstop, not the plan). Run locally:

```bash
.github/scripts/check-release-features.sh
# needs the Tauri system libs, apps/desktop/dist and a binaries/csl-recorder-<triple> placeholder
# (see the desktop-check job); use a throw-away CARGO_TARGET_DIR
.github/scripts/assert-release-guard.sh
```

`cargo clippy --all-features` on the desktop crate in a **debug** profile is fine (and compiles);
only release/bundle steps are guarded.
