; Hooks of the Windows installer (NSIS; tauri.conf.json, bundle.windows.nsis.installerHooks).
;
; The app starts the daemon from the smurg.exe beside it, and the daemon keeps running when the app is
; closed. Windows does not let the file of a running program be replaced or deleted, only renamed. So
; before the new files are copied, a smurg.exe that cannot be deleted is renamed to smurg.exe.<n>.old:
; the running daemon goes on from the renamed file until it stops, the new smurg.exe takes the old
; name, and the next install (or the uninstall) deletes the old files that nothing runs any more.
; (`smurg update` of the command does the same with its own file: scripts/install.ps1.)

!macro NSIS_HOOK_PREINSTALL
  Push $R9
  Delete "$INSTDIR\smurg.exe.*.old"
  ClearErrors
  Delete "$INSTDIR\smurg.exe"
  IfErrors 0 smurg_preinstall_done
    StrCpy $R9 0
    smurg_preinstall_next:
      IntOp $R9 $R9 + 1
      IfFileExists "$INSTDIR\smurg.exe.$R9.old" smurg_preinstall_next
    Rename "$INSTDIR\smurg.exe" "$INSTDIR\smurg.exe.$R9.old"
  smurg_preinstall_done:
  Pop $R9
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  Delete "$INSTDIR\smurg.exe.*.old"
!macroend
