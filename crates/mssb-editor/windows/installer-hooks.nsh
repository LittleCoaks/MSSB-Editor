; Hooks for the Windows installer that `cargo tauri build` makes.
;
; Versions up to 0.4 (the Python app) had their own NSIS installer: it put the
; program in "Program Files\MSSB Editor" and registered it under the uninstall
; key "MSSBEditor", in the 32-bit registry view. This installer uses the same
; folder but its own key, so without this hook an update from 0.4 leaves the old
; entry in Apps and the old Start menu folder behind.
;
; The hook runs the old uninstaller silently before any file is copied. It
; removes the old program ("MSSB Editor.exe" and _internal\), its Start menu
; folder and its key, and keeps the settings, cache and exports, which the new
; version reads from the same folders. The hook ends in the 64-bit view, which
; is the one Tauri's installer sets on x64 (context.nsh).

!macro MSSB_FIND_OLD_INSTALL VIEW
  SetRegView ${VIEW}
  ${If} $R0 == ""
    ReadRegStr $R0 HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\MSSBEditor" "InstallLocation"
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  Push $R0
  StrCpy $R0 ""
  !insertmacro MSSB_FIND_OLD_INSTALL 32
  !insertmacro MSSB_FIND_OLD_INSTALL 64
  SetRegView 64
  ${If} $R0 != ""
  ${AndIf} ${FileExists} "$R0\Uninstall.exe"
    DetailPrint "Removing the previous version from $R0"
    ; _?= keeps the uninstaller from copying itself away, so ExecWait waits for it
    ExecWait '"$R0\Uninstall.exe" /S _?=$R0'
    Delete "$R0\Uninstall.exe"
    RMDir "$R0"
  ${EndIf}
  Pop $R0
!macroend
