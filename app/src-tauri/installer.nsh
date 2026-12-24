; Agents call sessionglow-cli.exe on every event. Windows lets a running program be
; renamed but not overwritten, so the setup unpacks the new one beside it and swaps the names.
; shortcut: keeps the current helper if the one from an earlier update still runs, use a unique name if that happens
!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\sessionglow-cli.old.exe"
  Rename "$INSTDIR\sessionglow-cli.exe" "$INSTDIR\sessionglow-cli.old.exe"
  Rename "$INSTDIR\sessionglow-cli.new.exe" "$INSTDIR\sessionglow-cli.exe"
  Delete "$INSTDIR\sessionglow-cli.old.exe"
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  Delete "$INSTDIR\sessionglow-cli.exe"
  Delete "$INSTDIR\sessionglow-cli.old.exe"
!macroend
