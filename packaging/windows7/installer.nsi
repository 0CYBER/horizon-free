!include "MUI2.nsh"
!include "LogicLib.nsh"

Name "Horizon for Windows 7"
OutFile "dist\Horizon-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Horizon"
InstallDirRegKey HKCU "Software\Horizon\Windows7" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUnInstDetails show
BrandingText "Horizon community Windows 7 build"

!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_TEXT "Horizon will use your existing Minecraft Java Edition 26.4.1 files. Minecraft files are not included."
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

Function .onInit
  SetShellVarContext current
FunctionEnd

Section "Horizon" SEC_MAIN
  SetShellVarContext current
  SetOutPath "$INSTDIR"
  File "dist\horizon-client.exe"
  File "dist\horizon-prepare.exe"
  File "dist\combase.dll"
  File "dist\research-lock.json"
  File "dist\horizon-facts-26.4.1.zip"
  File "dist\26.4.1-official.json"
  File "packaging\windows7\first-run.ps1"
  File "packaging\windows7\README-FIRST-RUN.txt"

  WriteRegStr HKCU "Software\Horizon\Windows7" "InstallDir" "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Horizon-Windows7" "DisplayName" "Horizon for Windows 7"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Horizon-Windows7" "DisplayVersion" "0.1.0"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Horizon-Windows7" "UninstallString" "$\"$INSTDIR\Uninstall.exe$\""

  DetailPrint "Preparing Horizon from the Minecraft files already on this computer..."
  ExecWait '"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoLogo -NoProfile -ExecutionPolicy Bypass -File "$INSTDIR\first-run.ps1" -InstallDir "$INSTDIR"' $0
  ${If} $0 != 0
    MessageBox MB_ICONSTOP "Horizon setup could not finish. The error above explains what happened. You can run Horizon-Setup.exe again after fixing the issue."
    Abort
  ${EndIf}
SectionEnd

Section "Uninstall"
  SetShellVarContext current
  Delete "$DESKTOP\Horizon.lnk"
  Delete "$SMPROGRAMS\Horizon\Horizon.lnk"
  RMDir "$SMPROGRAMS\Horizon"
  Delete "$INSTDIR\Horizon.cmd"
  Delete "$INSTDIR\first-run.ps1"
  Delete "$INSTDIR\README-FIRST-RUN.txt"
  Delete "$INSTDIR\horizon-client.exe"
  Delete "$INSTDIR\horizon-prepare.exe"
  Delete "$INSTDIR\combase.dll"
  Delete "$INSTDIR\research-lock.json"
  Delete "$INSTDIR\horizon-facts-26.4.1.zip"
  Delete "$INSTDIR\26.4.1-official.json"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\.local"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Horizon-Windows7"
  DeleteRegKey HKCU "Software\Horizon\Windows7"
SectionEnd
