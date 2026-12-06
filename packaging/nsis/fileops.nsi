!include "MUI2.nsh"

Name "FileOps"
OutFile "..\..\dist\release\FileOps-Setup-0.1.1-x64.exe"
InstallDir "$PROGRAMFILES64\FileOps"
RequestExecutionLevel admin
Unicode True

Function .onInit
    SetRegView 64
FunctionEnd

Function un.onInit
    SetRegView 64
FunctionEnd

!define MUI_ABORTWARNING
!define MUI_ICON "..\..\ui\src-tauri\icons\icon.ico"
!define MUI_UNICON "..\..\ui\src-tauri\icons\icon.ico"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Indonesian"
!insertmacro MUI_LANGUAGE "English"

Section "FileOps Core & Shell Integration" SecMain
    ; Stop previous FileOps instances if upgrading (never kill explorer.exe)
    nsExec::Exec 'taskkill.exe /F /IM fileops-service.exe'
    nsExec::Exec 'taskkill.exe /F /IM fileops_service.exe'
    nsExec::Exec 'taskkill.exe /F /IM fileops-ui.exe'
    Delete /REBOOTOK "$INSTDIR\fileops_hook.dll"
    ${If} ${FileExists} "$INSTDIR\fileops_shellext.dll"
        Delete "$INSTDIR\fileops_shellext.dll"
        ${If} ${FileExists} "$INSTDIR\fileops_shellext.dll"
            GetTempFileName $0 "$INSTDIR"
            Delete "$0"
            Rename "$INSTDIR\fileops_shellext.dll" "$0"
            Delete /REBOOTOK "$0"
        ${EndIf}
    ${EndIf}

    SetOutPath "$INSTDIR"

    File "..\..\dist\release\fileops-service.exe"
    File "..\..\dist\release\fileops-ui.exe"
    File "..\..\dist\release\fileops-installer.exe"
    File "..\..\dist\release\fileops_shellext.dll"
    File "..\..\ui\src-tauri\icons\icon.ico"
    File "..\..\packaging\sparse\AppxManifest.xml"
    SetOutPath "$INSTDIR\Assets"
    File "..\..\packaging\sparse\Assets\Square150x150Logo.png"
    File "..\..\packaging\sparse\Assets\Square44x44Logo.png"
    SetOutPath "$INSTDIR"

    WriteUninstaller "$INSTDIR\Uninstall.exe"

    nsExec::ExecToStack '"$INSTDIR\fileops-installer.exe" install --install-dir "$INSTDIR"'
    Pop $0
    Pop $1
    ${If} $0 != 0
        MessageBox MB_OK|MB_ICONSTOP "Instalasi FileOps gagal (kode $0): $1. Melakukan rollback otomatis..."
        nsExec::Exec '"$INSTDIR\fileops-installer.exe" uninstall --install-dir "$INSTDIR" --no-restart-explorer'
        RMDir /r "$INSTDIR"
        Abort
    ${EndIf}

    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "DisplayName" "FileOps"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "DisplayIcon" "$INSTDIR\icon.ico"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "DisplayVersion" "0.1.1"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "Publisher" "FileOps"
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "UninstallString" '"$INSTDIR\Uninstall.exe"'
    WriteRegStr HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "NoModify" 1
    WriteRegDWORD HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps" "NoRepair" 1

    ; Start Menu & Desktop shortcuts
    CreateDirectory "$SMPROGRAMS\FileOps"
    CreateShortcut "$SMPROGRAMS\FileOps\FileOps.lnk" "$INSTDIR\fileops-ui.exe" "" "$INSTDIR\icon.ico" 0
    CreateShortcut "$DESKTOP\FileOps.lnk" "$INSTDIR\fileops-ui.exe" "" "$INSTDIR\icon.ico" 0

    ; Start resident per-user service immediately
    Exec '"$INSTDIR\fileops-service.exe"'
SectionEnd

Section "Uninstall"
    nsExec::Exec '"$INSTDIR\fileops-installer.exe" uninstall --install-dir "$INSTDIR"'
    DeleteRegKey HKLM "Software\Microsoft\Windows\CurrentVersion\Uninstall\FileOps"
    Delete "$INSTDIR\fileops-service.exe"
    Delete "$INSTDIR\fileops-ui.exe"
    Delete "$INSTDIR\fileops-installer.exe"
    Delete "$INSTDIR\AppxManifest.xml"
    Delete "$INSTDIR\icon.ico"
    Delete "$INSTDIR\Assets\Square150x150Logo.png"
    Delete "$INSTDIR\Assets\Square44x44Logo.png"
    RMDir "$INSTDIR\Assets"
    Delete "$DESKTOP\FileOps.lnk"
    Delete "$SMPROGRAMS\FileOps\FileOps.lnk"
    RMDir "$SMPROGRAMS\FileOps"
    Delete "$INSTDIR\Uninstall.exe"
    RMDir "$INSTDIR"
SectionEnd
