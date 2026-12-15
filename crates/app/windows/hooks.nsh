; Lifeline – NSIS-Hooks: Dienst wird mit der App installiert/aktualisiert/entfernt.

!macro NSIS_HOOK_PREINSTALL
  ; Laufenden Dienst stoppen, damit lifeline-agent.exe ersetzt werden kann
  nsExec::Exec 'sc.exe stop Lifeline'
  Sleep 2500
!macroend

!macro NSIS_HOOK_POSTINSTALL
  DetailPrint "Lifeline-Dienst wird eingerichtet ..."
  nsExec::ExecToLog '"$INSTDIR\lifeline-agent.exe" service install --no-copy'
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  DetailPrint "Lifeline-Dienst wird entfernt ..."
  nsExec::ExecToLog '"$INSTDIR\lifeline-agent.exe" service uninstall'
!macroend
