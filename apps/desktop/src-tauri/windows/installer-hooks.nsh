!macro NSIS_HOOK_PREINSTALL
  Push $0
  Push $1

  ; Delete the v1.7.14 sidecar left by an in-place replacement. Only an absent file is harmless.
  System::Call 'kernel32::DeleteFileW(w "$INSTDIR\oah-project-tools.exe") i.r0 ?e'
  Pop $1
  ${If} $0 == 0
  ${AndIf} $1 != 2 ; ERROR_FILE_NOT_FOUND
    Abort "Could not remove the retired OAH runner (Windows error $1). Close any program using it and try again."
  ${EndIf}

  Pop $1
  Pop $0
!macroend
