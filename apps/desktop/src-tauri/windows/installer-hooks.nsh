; NSIS hooks for the CSL Capture installer (docs/release/tauri-bundle-config.md section 3).
; Registers WER minidump collection for the recorder sidecar when installed per-machine
; (HKLM needs admin). See docs/release/crash-reporting.md.
; DumpFolder is the folder the in-process handler also uses (crates/csl-capture/src/crash.rs
; crash_dir()): %LOCALAPPDATA%\CSL Capture\crashes. Uninstall removes only the registry key; crash
; files are user data and are intentionally left in place.
; Untested on Windows: verify `$MultiUser.InstallMode` against the generated installer.nsi of
; the Tauri version in use.
;
; Partner line (ADR-0015 amendment 2, brand brief section 9): "Official CSL partner" on the
; installer pages. Tauri's installer.nsi includes this file before its MUI page macros, so the
; welcome-page define below applies to MUI_PAGE_WELCOME. The finish page is customised through
; NSIS_HOOK_PREFINISHPAGE (ignored by Tauri versions without that hook). Every page also shows
; `bundle.copyright` from tauri.conf.json as the branding text at the bottom.
; Never imply Facepunch Studios or Easy Anti-Cheat endorsement.

!define MUI_WELCOMEPAGE_TEXT "Setup will install CSL Capture, an official CSL partner app. It keeps a replay buffer while you play in CSL tournaments and saves your highlights as clips.$\r$\n$\r$\nCSL Capture is not affiliated with or endorsed by Facepunch Studios or Easy Anti-Cheat.$\r$\n$\r$\n$_CLICK"

!macro NSIS_HOOK_PREFINISHPAGE
  !define MUI_FINISHPAGE_TEXT "CSL Capture has been installed on your computer.$\r$\n$\r$\nOfficial CSL partner.$\r$\n$\r$\nClick Finish to close Setup."
!macroend

; WER shares this folder with the in-process crash handler (crates/csl-capture/src/crash.rs).
; DumpCount (5) rotates only WER's csl-recorder.exe.<pid>.dmp files, and WER ignores the
; CSL_CRASH_DIR dev override; see docs/release/crash-reporting.md.
!macro NSIS_HOOK_POSTINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    WriteRegExpandStr HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpFolder" "%LOCALAPPDATA%\CSL Capture\crashes"
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpCount" 5
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpType" 1
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; Removes the key added in POSTINSTALL (with DumpFolder/DumpCount/DumpType). Does not delete
  ; %LOCALAPPDATA%\CSL Capture\crashes; the user may delete that folder (privacy inventory item 19).
  ${If} $MultiUser.InstallMode == "AllUsers"
    DeleteRegKey HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe"
  ${EndIf}
!macroend
