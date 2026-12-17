; NSIS installer for Termicrab (Windows).
; Build from the repository root with:
;   makensis /DVERSION=<version> packaging/installer.nsi
; Paths are relative to the packaging/ directory because makensis runs there.

!ifndef VERSION
  !define VERSION "0.0.0"
!endif

Unicode true
!include "LogicLib.nsh"
Name "Termicrab"
Icon "termicrab.ico"
OutFile "..\dist\Termicrab-${VERSION}-x64-setup.exe"
InstallDir "$LOCALAPPDATA\Termicrab"
InstallDirRegKey HKCU "Software\Termicrab" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

; Settings > Apps reads this key, so the install shows up there with a
; working uninstall entry.
!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Termicrab"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Install"
  ; In-app self-update runs this installer silently while Termicrab is still
  ; running: close it first so termicrab.exe is not locked, then start the new
  ; version once the files are in place.
  ${If} ${Silent}
    nsExec::Exec 'taskkill /IM termicrab.exe /F'
    Sleep 500
  ${EndIf}
  SetOutPath "$INSTDIR"
  File "..\target\x86_64-pc-windows-msvc\release\termicrab.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortCut "$SMPROGRAMS\Termicrab.lnk" "$INSTDIR\termicrab.exe"
  CreateShortCut "$DESKTOP\Termicrab.lnk" "$INSTDIR\termicrab.exe"
  WriteRegStr HKCU "Software\Termicrab" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "Termicrab"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "Pham Huu Loc"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\termicrab.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ${If} ${Silent}
    Exec '"$INSTDIR\termicrab.exe"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\termicrab.exe"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$SMPROGRAMS\Termicrab.lnk"
  Delete "$DESKTOP\Termicrab.lnk"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Termicrab"
  DeleteRegKey HKCU "${UNINST_KEY}"
SectionEnd
