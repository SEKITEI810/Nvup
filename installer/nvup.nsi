; nvup installer (NSIS, per-user, no admin rights required)
Unicode True
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define APPNAME "nvup"
!define APPVERSION "0.8.0"
!define PUBLISHER "SEKITEI810"
!define APPURL "https://github.com/SEKITEI810/Nvup"

Name "${APPNAME} ${APPVERSION}"
OutFile "..\nvup-${APPVERSION}-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\nvup"
InstallDirRegKey HKCU "Software\${APPNAME}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "nvup - NVIDIA driver updater without the NVIDIA App"

VIProductVersion "${APPVERSION}.0"
VIAddVersionKey "ProductName" "${APPNAME}"
VIAddVersionKey "FileDescription" "nvup installer - NVIDIA GeForce driver updater without the NVIDIA App"
VIAddVersionKey "FileVersion" "${APPVERSION}"
VIAddVersionKey "CompanyName" "${PUBLISHER}"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 ${PUBLISHER}. MIT License."

!define MUI_ICON "..\nvup.ico"
!define MUI_UNICON "..\nvup.ico"
!define MUI_ABORTWARNING

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\nvup.exe"
!define MUI_FINISHPAGE_RUN_PARAMETERS "--gui"
!define MUI_FINISHPAGE_RUN_TEXT "Launch nvup"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Japanese"

Section "nvup (required)" SecMain
  SectionIn RO
  SetOutPath "$INSTDIR"
  ; Close a running tray instance so the exe can be replaced
  nsExec::ExecToLog '"$INSTDIR\nvup.exe" --remove-tray'
  Sleep 500
  File "..\nvup.exe"
  File "..\LICENSE"
  File "..\README.md"
  File "..\CHANGELOG.md"
  CreateDirectory "$SMPROGRAMS\nvup"
  CreateShortcut "$SMPROGRAMS\nvup\nvup.lnk" "$INSTDIR\nvup.exe" "--gui" "$INSTDIR\nvup.exe" 0
  CreateShortcut "$SMPROGRAMS\nvup\Uninstall nvup.lnk" "$INSTDIR\uninstall.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\${APPNAME}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayVersion" "${APPVERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "Publisher" "${PUBLISHER}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "DisplayIcon" "$INSTDIR\nvup.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "URLInfoAbout" "${APPURL}"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}" "NoRepair" 1
SectionEnd

Section "Tray resident with update notifications (autostart)" SecTray
  nsExec::ExecToLog '"$INSTDIR\nvup.exe" --install-tray'
SectionEnd

Section /o "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\nvup.lnk" "$INSTDIR\nvup.exe" "--gui" "$INSTDIR\nvup.exe" 0
SectionEnd

LangString DESC_SecMain ${LANG_ENGLISH} "The nvup program files and Start Menu shortcuts."
LangString DESC_SecMain ${LANG_JAPANESE} "nvup本体とスタートメニューのショートカットです。"
LangString DESC_SecTray ${LANG_ENGLISH} "Keep nvup in the system tray and get a notification when a new NVIDIA driver is released. Starts automatically at logon."
LangString DESC_SecTray ${LANG_JAPANESE} "タスクトレイに常駐し、新しいNVIDIAドライバーが出たら通知します。ログオン時に自動起動します。"
LangString DESC_SecDesktop ${LANG_ENGLISH} "Create a shortcut on the desktop."
LangString DESC_SecDesktop ${LANG_JAPANESE} "デスクトップにショートカットを作成します。"

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} $(DESC_SecMain)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecTray} $(DESC_SecTray)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} $(DESC_SecDesktop)
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Section "Uninstall"
  nsExec::ExecToLog '"$INSTDIR\nvup.exe" --remove-tray'
  Sleep 500
  Delete "$DESKTOP\nvup.lnk"
  Delete "$SMPROGRAMS\nvup\nvup.lnk"
  Delete "$SMPROGRAMS\nvup\Uninstall nvup.lnk"
  RMDir "$SMPROGRAMS\nvup"
  Delete "$INSTDIR\nvup.exe"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\CHANGELOG.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPNAME}"
  DeleteRegKey HKCU "Software\${APPNAME}"
SectionEnd
