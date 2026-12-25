; Removing the app also offers to remove the lock screen service, which lives in Program Files
; and needs administrator rights. The installer may run this uninstaller during an update, so it
; asks instead of assuming.
!macro NSIS_HOOK_PREUNINSTALL
  ReadRegStr $R9 HKLM "SYSTEM\CurrentControlSet\Services\RemotePlayService" "ImagePath"
  StrCmp $R9 "" rph_no_service
  MessageBox MB_YESNO|MB_ICONQUESTION "Lock screen and admin prompt control is on.$\r$\n$\r$\nRemove it too? Choose No if you are updating Remote Play." /SD IDNO IDNO rph_no_service
  ExecShellWait "runas" "$INSTDIR\remote-play-service.exe" "--uninstall"
  rph_no_service:
!macroend
