# Versioning, changelog and release flow

## SemVer policy

CSL Capture uses [Semantic Versioning 2.0.0](https://semver.org). One version number covers the
whole product (desktop app + recorder sidecar + backend + plugin release train): `MAJOR.MINOR.PATCH[-PRE]`.

| Bump | When |
|---|---|
| MAJOR | breaking wire/protocol change that forces clients and backend to upgrade together (`csl-contracts` breaking change, telemetry protocol bump, DB change that cannot be rolled back), or a change of anti-cheat posture |
| MINOR | new user-visible capability, additive API/contract fields, new settings |
| PATCH | bug fixes, performance fixes, dependency updates, encoder/driver workarounds |
| `-beta.N` | published to the beta channel only (`updates-and-rollback.md`) |
| `-rc.N` | optional release candidate for the final hardware checklist |

Before 1.0.0 (current `0.1.0`), MINOR may include breaking changes, but they still need an ADR
when they touch `csl-contracts` (CLAUDE.md hard rule). Compatibility rules between components:

* The backend must accept the previous MINOR of the desktop app for at least 60 days (desktop
  updates are opt-in/delayed for players); the API declares the minimum supported client version
  (proposed: `GET /version` with `min_client`), and the app shows "update required" instead of
  failing opaquely.
* The telemetry plugin (`Info` version in `CSLTelemetry.cs`, `PluginVersion` constant) carries its
  own `1.x.y` number tied to the telemetry `ProtocolVersion`; bump the protocol only with a backend
  that accepts both.
* Database migrations are forward-only and additive (see `infra/deploy/README.md`).

## Single version source

`[workspace.package].version` in the root `Cargo.toml` is the source of truth. Copies that cannot
inherit it are written by `.github/scripts/sync-version.sh`:

| File | Field |
|---|---|
| `apps/desktop/src-tauri/tauri.conf.json` | `version` (drives installer name, updater comparison) |
| `apps/desktop/package.json`, `apps/admin/package.json` | `version` |
| `apps/desktop/src-tauri/Cargo.toml` | `[package] version` (separate Cargo workspace) |

```bash
.github/scripts/sync-version.sh            # rewrite copies after editing the workspace version
.github/scripts/sync-version.sh --check    # CI: fail on drift (job lint-meta)
.github/scripts/sync-version.sh --check --expect v0.2.0   # release.yml: tag must match
```

Proposal for the lead: the Tauri crate could instead use `tauri.conf.json` without a `version` key,
because Tauri then falls back to the `Cargo.toml` package version; that removes one copy but the
Tauri crate still lives in its own workspace, so the script remains useful. The plugin's version
string is not synchronised on purpose (own cadence).

## Changelog process

`CHANGELOG.md` (root, lead-owned) follows Keep a Changelog: `Unreleased` at the top, sections
`Added / Changed / Fixed / Security / Removed`, user-visible language (no commit hashes).

1. Every PR that changes behaviour adds a bullet under `Unreleased` (agents put them in their
   report; the lead consolidates, per CLAUDE.md).
2. Release PR: rename `Unreleased` to `X.Y.Z - YYYY-MM-DD`, add a fresh empty `Unreleased`, bump the
   workspace version, run `sync-version.sh`, update `Cargo.lock` (`cargo check`).
3. The GitHub release notes are the changelog section for that version plus the standard footer
   (checksums, signing state). The updater `latest.json` `notes` field is taken from the release
   body, so keep it short and player-readable.
4. Security fixes are listed under `Security` without exploit detail until the fix is rolled out.

## Release flow (summary)

1. Release PR (version bump + changelog) merged to `main`, CI green (`ci-ok`).
2. Beta first for every MINOR/MAJOR: tag `vX.Y.Z-beta.1` -> draft -> checklist (automated + a
   subset of hardware) -> publish as pre-release -> beta channel gets it.
3. Stable: tag `vX.Y.Z` -> `release.yml` -> draft -> **full checklist** (`release-checklist.md`) ->
   publish -> stable channel (`releases/latest`) gets it.
4. Tags are created on `main` by a maintainer: `git tag -s vX.Y.Z -m "CSL Capture X.Y.Z"`; tags are
   never moved; a bad release is superseded by a new PATCH (or rolled back, see
   `updates-and-rollback.md`).
