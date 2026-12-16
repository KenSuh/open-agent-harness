!define OAH_RETIRED_RUNNER "oah-project-tools.exe"

!macro OAH_CHECK_FILE_ACCESS name access share flags
  ; OPEN_EXISTING probes access without creating or truncating the file.
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\${name}", i ${access}, i ${share}, p 0, i 3, i ${flags}, p 0) p.r0 ?e'
  Pop $1
  ${If} $0 P= -1 ; INVALID_HANDLE_VALUE
    ${If} $1 != 2 ; ERROR_FILE_NOT_FOUND
      Abort "Could not access ${name} (Windows error $1). Close any program using it and check your permissions before retrying."
    ${EndIf}
  ${Else}
    System::Call 'kernel32::CloseHandle(p r0)'
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; Tauri's stock check in the Install section follows this hook.
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"

  Push $0
  Push $1

  ; Match NSIS File's GENERIC_WRITE and FILE_SHARE_READ access for both payloads.
  !insertmacro OAH_CHECK_FILE_ACCESS "${MAINBINARYNAME}.exe" 0x40000000 1 0
  !insertmacro OAH_CHECK_FILE_ACCESS "oah.exe" 0x40000000 1 0

  ; Probe DELETE access with full sharing and open a reparse point as the file itself.
  !insertmacro OAH_CHECK_FILE_ACCESS "${OAH_RETIRED_RUNNER}" 0x00010000 7 0x00200000
  System::Call 'kernel32::GetFileAttributesW(w "$INSTDIR\${OAH_RETIRED_RUNNER}") i.r0 ?e'
  Pop $1
  ${If} $0 == -1 ; INVALID_FILE_ATTRIBUTES
    ${If} $1 != 2 ; ERROR_FILE_NOT_FOUND
      Abort "Could not inspect the retired OAH runner (Windows error $1)."
    ${EndIf}
  ${Else}
    IntOp $0 $0 & 1 ; FILE_ATTRIBUTE_READONLY
    ${If} $0 != 0
      Abort "Could not remove the read-only retired OAH runner."
    ${EndIf}
  ${EndIf}

  Pop $1
  Pop $0

  ; Make a later stock File open failure fatal, including in silent mode.
  AllowSkipFiles off
!macroend

!macro NSIS_HOOK_POSTINSTALL
  AllowSkipFiles on

  Push $0
  Push $1

  ; Keep the v1.7.14 sidecar through app shutdown and payload extraction.
  System::Call 'kernel32::DeleteFileW(w "$INSTDIR\${OAH_RETIRED_RUNNER}") i.r0 ?e'
  Pop $1
  ${If} $0 == 0
  ${AndIf} $1 != 2 ; ERROR_FILE_NOT_FOUND
    Abort "Could not remove the retired OAH runner (Windows error $1). Close any program using it and try again."
  ${EndIf}

  Pop $1
  Pop $0
!macroend
