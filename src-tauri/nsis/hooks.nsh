!macro NSIS_HOOK_POSTUNINSTALL
  ; Only run cleanup on actual uninstall, not during in-place upgrade ($UpdateMode = 1)
  ${If} $UpdateMode <> 1
    ; Clean up HKCU autostart registry entries written by LiteKit at runtime
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LiteKit"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "LiteSub"

    ; Clean up Roaming config files (settings & window state) on uninstall so reinstall starts fresh,
    ; while preserving LocalAppData user notes (notes.db) and models unless user checked "Delete App Data".
    SetShellVarContext current
    Delete "$APPDATA\${BUNDLEID}\settings_v2_local.json"
    Delete "$APPDATA\${BUNDLEID}\window_state.json"
    RmDir "$APPDATA\${BUNDLEID}"
    Delete "$APPDATA\com.litesub.toolbox\settings_v2_local.json"
    Delete "$APPDATA\com.litesub.toolbox\window_state.json"
    RmDir "$APPDATA\com.litesub.toolbox"
  ${EndIf}
!macroend
