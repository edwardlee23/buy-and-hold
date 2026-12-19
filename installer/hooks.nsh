; Installer hooks, named by bundle.windows.nsis.installerHooks in tauri.conf.json.
;
; bnh.exe is installed next to the app, and a terminal may still be running it
; when the app updates itself or is uninstalled. Tauri's own check covers only
; the app's executable, so a running bnh.exe would stay the old version next to
; a new app (NSIS lets a file in use be skipped). This closes bnh.exe the same
; way Tauri closes the app: it asks first, unless the installer runs passive (as
; an update does) or silent, and stops when the user cancels.

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\bnh.exe" "bnh"
  ; A file that is still in use offers Retry or Cancel, never Ignore.
  AllowSkipFiles off
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CheckIfAppIsRunning "$INSTDIR\bnh.exe" "bnh"
!macroend
