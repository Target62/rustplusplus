# Tauri bundle and updater configuration (for the lead to apply)

`apps/desktop/src-tauri/tauri.conf.json` belongs to the Desktop agent until it merges, so the
release-related settings are recorded here. Merge these keys into the existing file (Tauri v2
schema). `release.yml` already works with them: it stages the sidecar, overrides signing options
with `--config <json>` at build time and turns `createUpdaterArtifacts` off when no updater key
exists.

## 1. Snippet

```jsonc
{
  "productName": "CSL Capture",
  "version": "0.1.0",                       // kept in sync by .github/scripts/sync-version.sh
  "identifier": "gg.csl.capture",           // pick once; changing it breaks updates and per-user data paths
  "bundle": {
    "active": true,
    "targets": ["nsis"],                    // no MSI: pre-release SemVer is rejected by WiX
    "createUpdaterArtifacts": true,         // release.yml sets false when the updater key is absent
    "externalBin": ["binaries/csl-recorder"],
    "windows": {
      "webviewInstallMode": { "type": "downloadBootstrapper" },
      "nsis": {
        "installMode": "both",              // per-user by default, per-machine on UAC elevation; see crash-reporting.md
        "installerHooks": "windows/installer-hooks.nsh",
        "languages": ["English"],
        "displayLanguageSelector": false
      }
    }
  },
  "plugins": {
    "updater": {
      "pubkey": "<contents of the .pub file from `pnpm tauri signer generate`>",
      "endpoints": [
        "https://github.com/Target62/rustplusplus/releases/latest/download/latest.json"
      ],
      "windows": { "installMode": "passive" }
    }
  }
}
```

Notes:

* Certificate thumbprint / `signCommand` are **not** committed; CI injects them (see
  `code-signing.md`). A local unsigned build works with this file as is (set
  `"createUpdaterArtifacts": false` locally if you have no updater key).
* The repository slug in `endpoints` is `Target62/rustplusplus` (from the workspace
  `repository` field); adjust if the repo moves.
* `installMode: both` lets the installer run without elevation (current user) while still
  allowing an elevated install, which is what enables the WER dump registration; with
  `currentUser` only, the in-process crash handler (`crash-reporting.md`, implemented) is the only dump source.

## 2. Sidecar: `csl-recorder`

`externalBin: ["binaries/csl-recorder"]` makes `tauri build` require a file named with the **Rust
target triple** next to that path:

| Target | File that must exist before `tauri build` |
|---|---|
| Windows x64 (only supported target) | `apps/desktop/src-tauri/binaries/csl-recorder-x86_64-pc-windows-msvc.exe` |
| Linux dev/CI check (placeholder, empty file) | `apps/desktop/src-tauri/binaries/csl-recorder-x86_64-unknown-linux-gnu` |

* The bundler strips the suffix: the installed file is `csl-recorder.exe` next to the app exe.
* Produced by `cargo build --release -p csl-capture --bin csl-recorder` (`target/release/csl-recorder.exe`);
  `release.yml` copies and signs it. The CI `desktop-check` job creates an empty placeholder because
  `tauri-build` only checks existence.
* Running it from the app: Tauri shell plugin `Command::new_sidecar("csl-recorder")` /
  `app.shell().sidecar("csl-recorder")` (capability `shell:allow-spawn` scoped to that sidecar with
  fixed args `--session <id>`). The desktop agent decides the supervisor design; the sidecar file name
  above is the contract.
* Add `apps/desktop/src-tauri/binaries/` to `.gitignore` (build output, not source).
* Both ARM64 Windows and macOS/Linux are out of scope; add their triples here if that changes.

## 3. NSIS installer hooks (`windows/installer-hooks.nsh`)

Registers WER minidump collection for the recorder when the install is per-machine (HKLM needs
admin) - details and the alternative in `crash-reporting.md`:

```nsis
!macro NSIS_HOOK_POSTINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    WriteRegExpandStr HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpFolder" "%LOCALAPPDATA%\CSL Capture\crashes"
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpCount" 5
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpType" 1
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    DeleteRegKey HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe"
  ${EndIf}
!macroend
```

(Variable names depend on the Tauri NSIS template version; verify `$MultiUser.InstallMode` against
the generated `installer.nsi` of the Tauri version in use. Untested - needs a Windows run.)

## 4. Updater channels at runtime

The updater plugin reads `endpoints` from config, but the app can override them per check, which is
how stable/beta works (`updates-and-rollback.md`):

```rust
// stable: releases/latest/download/latest.json ; beta: releases/download/channel-beta/latest.json
let url = if beta { BETA_MANIFEST } else { STABLE_MANIFEST };
let update = app.updater_builder().endpoints(vec![url.parse()?])?.build()?.check().await?;
```

Required capability: `updater:default`. The check must never run while a recording/match is in
progress, and installing must wait for the recorder to stop (Desktop agent's responsibility).

## 5. Frontend scripts expected by CI

`apps/desktop/package.json` must provide `typecheck`, `test`, `build` (CLAUDE.md contract) and
optionally `lint`. `beforeBuildCommand` should be the frontend build (`pnpm build`) with
`frontendDist` pointing at its output, because both `desktop-check` and `release.yml` rely on it.
