; NSIS installer for Termicrab (Windows).
; Build from the repository root with:
;   makensis /DVERSION=<version> packaging/installer.nsi
; Paths are relative to the packaging/ directory because makensis runs there.

!ifndef VERSION
  !define VERSION "0.0.0"
!endif

Unicode true
Name "Termicrab"
Icon "termicrab.ico"
OutFile "..\dist\Termicrab-${VERSION}-x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Termicrab"
InstallDirRegKey HKCU "Software\Termicrab" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Install"
  SetOutPath "$INSTDIR"
  File "..\target\x86_64-pc-windows-msvc\release\termicrab.exe"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortCut "$SMPROGRAMS\Termicrab.lnk" "$INSTDIR\termicrab.exe"
  CreateShortCut "$DESKTOP\Termicrab.lnk" "$INSTDIR\termicrab.exe"
  WriteRegStr HKCU "Software\Termicrab" "InstallDir" "$INSTDIR"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\termicrab.exe"
  Delete "$INSTDIR\uninstall.exe"
  Delete "$SMPROGRAMS\Termicrab.lnk"
  Delete "$DESKTOP\Termicrab.lnk"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Termicrab"
SectionEnd
