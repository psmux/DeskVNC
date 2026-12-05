Unicode true
!include "MUI2.nsh"

Name "DeskVNCViewer"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\DeskVNCViewer"
InstallDirRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "InstallLocation"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "DeskVNCViewer"
    SetOutPath "$INSTDIR"
    File /oname=deskvncviewer.exe "${VIEWER_EXE}"
    File /oname=dvv.exe "${DVV_EXE}"
    WriteUninstaller "$INSTDIR\Uninstall.exe"
    CreateShortcut "$SMPROGRAMS\DeskVNCViewer.lnk" "$INSTDIR\deskvncviewer.exe"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "DisplayName" "DeskVNCViewer"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "DisplayVersion" "${VERSION}"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "DisplayIcon" "$INSTDIR\deskvncviewer.exe"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "InstallLocation" "$INSTDIR"
    WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "NoModify" 1
    WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer" "NoRepair" 1
SectionEnd

Section "Uninstall"
    Delete "$SMPROGRAMS\DeskVNCViewer.lnk"
    Delete "$INSTDIR\deskvncviewer.exe"
    Delete "$INSTDIR\dvv.exe"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
    DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\DeskVNCViewer"
SectionEnd
