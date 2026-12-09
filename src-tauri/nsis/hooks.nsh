!macro NSIS_HOOK_POSTUNINSTALL
  ; Clean up HKCU autostart registry entries written by LiteKit at runtime
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LiteKit"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LiteSub"
!macroend
