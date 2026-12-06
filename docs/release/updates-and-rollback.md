# Auto-update channels and rollback

Mechanism: Tauri v2 updater plugin. Each release carries `latest.json` plus a `.sig` (minisign) per
installer, produced by `tauri build` when `bundle.createUpdaterArtifacts` is true and
`TAURI_SIGNING_PRIVATE_KEY` is set. The app verifies the signature with the public key compiled
into `tauri.conf.json`; an attacker who controls the download host still cannot push an update.
This is independent from Authenticode signing (which only matters for SmartScreen/AV).

## Channels

| Channel | Manifest URL | Who gets it |
|---|---|---|
| stable (default) | `https://github.com/Target62/rustplusplus/releases/latest/download/latest.json` | everyone; GitHub's `latest` never resolves to a pre-release |
| beta | `https://github.com/Target62/rustplusplus/releases/download/channel-beta/latest.json` | players who opt in (Settings -> Updates -> Beta) |

* Tags `vX.Y.Z` are stable, `vX.Y.Z-beta.N` / `-rc.N` are pre-releases (set automatically by `release.yml`).
* `update-channels.yml` copies `latest.json` of every **published** release into the rolling
  `channel-beta` pre-release, so beta users receive both betas and stable releases (always the
  newest). Stable users never see pre-releases.
* The updater only offers versions greater than the installed one (SemVer, `-beta.N < final`), so
  switching from beta back to stable waits for the next stable version; it never downgrades
  automatically. To move a beta user back immediately, publish a higher PATCH or use the manual
  reinstall path below.
* The channel choice is a user setting in the app (Desktop agent): it picks the endpoint passed to
  `updater_builder().endpoints(...)` (snippet in `tauri-bundle-config.md`).
* Platform key in `latest.json`: `windows-x86_64` only.

### Rollout controls

* Draft -> publish is the staged gate: a draft is invisible to the updater. Publishing stable is the
  moment players can update; do it at a quiet time (not during a tournament window) and announce
  first in the CSL staff channel.
* Staged rollout (percentage) is not supported by GitHub-hosted manifests. If needed later, host
  the manifest behind a tiny endpoint on the API (`GET /v1/updates/{channel}/{target}/{current}`)
  that returns 204 for players outside the rollout bucket (hash of install id). Recorded as a future
  option, not planned.
* The app checks at startup and every 6 h, never during a recording, buffering session or upload
  of a highlight clip; installation happens on next restart or when the user clicks "Update now"
  (`installMode: passive`).

## Rollback procedure

Decision rule: roll back when a stable release causes recording failure, crashes at start, data
loss, anti-cheat interaction, or an upload/auth outage that affects more than a handful of players
and no hotfix can ship within ~2 h.

1. **Stop the bleeding (minutes).** In GitHub, mark the bad release as pre-release or revert it to
   draft: it leaves `releases/latest`, so new update checks resolve to the previous stable. Players who
   already updated stay on the bad version (updaters do not downgrade).
2. **Beta channel.** Re-upload the previous good `latest.json` to `channel-beta`
   (`gh release upload channel-beta latest.json --clobber`), otherwise beta users keep resolving to the bad build.
3. **Ship a fix-forward build.** Updaters only move to a *higher* version. Publish `X.Y.(Z+1)` that
   contains the previous good code (revert commit) rather than trying to re-publish the old number.
   Mark it as the rollback in the changelog. This is the real rollback for installed clients.
4. **Manual path for broken installs** (app crashes before it can update): link players to the
   previous installer asset on the old release page (still downloadable even when it is a
   pre-release/draft-revert; keep old release assets, never delete them). Installer upgrades in
   place; user data (`%APPDATA%`, local DB) is untouched.
5. **Backend.** The backend must stay compatible with the previous client (versioning policy), so
   normally only the desktop is rolled back. If the backend release is the cause: redeploy the
   previous image tag (`infra/deploy/README.md`); only restore the database from backup when a
   migration destroyed data (migrations are additive precisely to avoid that).
6. **Plugin.** Replace `CSLTelemetry.cs` on the servers with the previous file and
   `oxide.reload CSLTelemetry`; the backend accepts the previous protocol version.
7. **Post-mortem** within 3 working days: add a regression test or checklist item, update this
   document.

## Revoking a compromised or bad updater key

If the updater private key leaks, a new key pair must be generated and shipped via a **manually
installed** release (installed apps trust only the old public key and cannot be updated to a new
key by the old key's updates unless that last update is signed with the old key and contains the new
pubkey in its config). Procedure: (1) sign one final release with the old key whose
`tauri.conf.json` already contains the new pubkey, (2) rotate the secret, (3) from then on sign
with the new key. If the old key is already in hostile hands, only a manual reinstall is safe.
