Unicode true
!include "MUI2.nsh"
!ifndef VERSION
!define VERSION "1.0.0"
!endif
!define SOURCE "..\client\build\windows\x64\runner\Release"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\MPX Fleet"
!define EXE "MPX-Fleet.exe"
Name "MPX Fleet"
OutFile "..\dist\MPX-Fleet-${VERSION}-Windows-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\MPX Fleet"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!define MUI_ICON "..\client\assets\tray.ico"
!define MUI_UNICON "..\client\assets\tray.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"

; Ends the app properly before its files are replaced.
!macro EndApp
  IfFileExists "$INSTDIR\${EXE}" 0 +3
  ExecWait '"$INSTDIR\${EXE}" --quit'
  Sleep 500
!macroend

Section
  SetShellVarContext current
  !insertmacro EndApp
  RMDir /r "$INSTDIR\core"
  RMDir /r "$INSTDIR\data"
  SetOutPath "$INSTDIR"
  File /r "${SOURCE}\*.*"
  File "/oname=LICENSE.txt" "..\LICENSE"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  CreateShortcut "$DESKTOP\MPX Fleet.lnk" "$INSTDIR\${EXE}"
  CreateShortcut "$SMPROGRAMS\MPX Fleet.lnk" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${KEY}" "DisplayName" "MPX Fleet"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "Publisher" "Dsd1001"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
SectionEnd

; The account stays, for installing again.
Section "Uninstall"
  SetShellVarContext current
  !insertmacro EndApp
  Delete "$DESKTOP\MPX Fleet.lnk"
  Delete "$SMPROGRAMS\MPX Fleet.lnk"
  RMDir /r "$INSTDIR"
  DeleteRegKey HKCU "${KEY}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "MPX Fleet"
SectionEnd
