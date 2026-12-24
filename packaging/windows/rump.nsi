Unicode true
!include "MUI2.nsh"
!include "x64.nsh"

!ifndef PRODUCT_VERSION
  !define PRODUCT_VERSION "0.5.0"
!endif
!ifndef SOURCE_DIR
  !error "SOURCE_DIR must be defined"
!endif
!ifndef OUT_FILE
  !error "OUT_FILE must be defined"
!endif
!ifndef APP_ICON
  !error "APP_ICON must be defined"
!endif

Name "Rump ${PRODUCT_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$PROGRAMFILES64\Rump"
InstallDirRegKey HKLM "Software\Rump" "InstallDir"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show

!define MUI_ICON "${APP_ICON}"
!define MUI_UNICON "${APP_ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\rump-ui.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Launch Rump"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Rump" SecMain
  SetShellVarContext all
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${SOURCE_DIR}/rump-ui.exe"
  File "${SOURCE_DIR}/rumpd.exe"
  File "${SOURCE_DIR}/rump.exe"
  File "${SOURCE_DIR}/rump-mcp.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKLM "Software\Rump" "InstallDir" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "DisplayName" "Rump"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "DisplayVersion" "${PRODUCT_VERSION}"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "Publisher" "Rump contributors"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "DisplayIcon" "$INSTDIR\rump-ui.exe"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "NoModify" 1
  WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS\Rump"
  CreateShortcut "$SMPROGRAMS\Rump\Rump.lnk" "$INSTDIR\rump-ui.exe" "" "$INSTDIR\rump-ui.exe" 0
  CreateShortcut "$SMPROGRAMS\Rump\Uninstall Rump.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0
  CreateShortcut "$DESKTOP\Rump.lnk" "$INSTDIR\rump-ui.exe" "" "$INSTDIR\rump-ui.exe" 0
SectionEnd

Section "Uninstall"
  SetShellVarContext all
  Delete "$INSTDIR\rump-ui.exe"
  Delete "$INSTDIR\rumpd.exe"
  Delete "$INSTDIR\rump.exe"
  Delete "$INSTDIR\rump-mcp.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Rump\Rump.lnk"
  Delete "$SMPROGRAMS\Rump\Uninstall Rump.lnk"
  RMDir "$SMPROGRAMS\Rump"
  Delete "$DESKTOP\Rump.lnk"
  DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\Rump"
  DeleteRegKey HKLM "Software\Rump"
SectionEnd
