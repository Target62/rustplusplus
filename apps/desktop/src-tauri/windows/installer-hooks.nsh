; NSIS hooks for the CSL Capture installer (docs/release/tauri-bundle-config.md section 3).
; Registers WER minidump collection for the recorder sidecar when installed per-machine
; (HKLM needs admin). See docs/release/crash-reporting.md.
; Untested on Windows: verify `$MultiUser.InstallMode` against the generated installer.nsi of
; the Tauri version in use.

!macro NSIS_HOOK_POSTINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    WriteRegExpandStr HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpFolder" "%LOCALAPPDATA%\CSL Capture\crashdumps"
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpCount" 5
    WriteRegDWORD     HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe" "DumpType" 1
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $MultiUser.InstallMode == "AllUsers"
    DeleteRegKey HKLM "SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\csl-recorder.exe"
  ${EndIf}
!macroend
