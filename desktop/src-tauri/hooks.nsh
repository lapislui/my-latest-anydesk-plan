; Removing the app also offers to remove the lock screen service, which lives in Program Files
; and needs administrator rights. The installer may run this uninstaller during an update, so it
; asks instead of assuming.
!macro NSIS_HOOK_PREUNINSTALL
  ReadRegStr $R9 HKLM "SYSTEM\CurrentControlSet\Services\RemotePlayService" "ImagePath"
  StrCmp $R9 "" rph_no_service
  MessageBox MB_YESNO|MB_ICONQUESTION "Lock screen and admin prompt control is on. Remove it too?$\r$\n$\r$\nYes also deletes the paired devices and accounts, so every phone has to be paired again.$\r$\nNo keeps it running. Choose No if you are updating Remote Play." /SD IDNO IDNO rph_no_service
  rph_remove_service:
  ExecShellWait "runas" "$PROGRAMFILES64\Remote Play Service\remote-play-service.exe" "--uninstall"
  ; Still there if the Windows prompt was declined or the removal failed.
  ReadRegStr $R9 HKLM "SYSTEM\CurrentControlSet\Services\RemotePlayService" "ImagePath"
  StrCmp $R9 "" rph_no_service
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Lock screen and admin prompt control was not removed and is still running.$\r$\n$\r$\nChoose Retry to try again, or Cancel to keep it." /SD IDCANCEL IDRETRY rph_remove_service
  rph_no_service:
!macroend
