; Agents call sessionglow-cli.exe on every event. Windows lets a running program be
; renamed but not overwritten, so the setup unpacks the new one beside it and swaps the names.
; shortcut: keeps the current helper if the one from an earlier update still runs, use a unique name if that happens
!macro NSIS_HOOK_POSTINSTALL
  Delete "$INSTDIR\sessionglow-cli.old.exe"
  Rename "$INSTDIR\sessionglow-cli.exe" "$INSTDIR\sessionglow-cli.old.exe"
  Rename "$INSTDIR\sessionglow-cli.new.exe" "$INSTDIR\sessionglow-cli.exe"
  Delete "$INSTDIR\sessionglow-cli.old.exe"
!macroend

; An update must keep the agents connected, and it runs this uninstaller too: with /UPDATE, or
; without it when the user starts a new setup and lets it uninstall the old version first. The
; setup runs uninstall.exe in place; started from Windows, it runs as a renamed temporary copy.
!macro NSIS_HOOK_PREUNINSTALL
  ${If} $UpdateMode <> 1
  ${AndIf} $EXEFILE != "uninstall.exe"
    ; First, because the user can still cancel here
    !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
    nsExec::Exec /TIMEOUT=20000 '"$INSTDIR\sessionglow-cli.exe" hooks uninstall --all'
    Pop $0
  ${EndIf}
  Delete "$INSTDIR\sessionglow-cli.exe"
  Delete "$INSTDIR\sessionglow-cli.old.exe"
!macroend
