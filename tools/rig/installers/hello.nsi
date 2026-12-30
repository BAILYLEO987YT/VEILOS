; An installer of one program, as NSIS makes most of them.
Unicode true
; (The program it installs is a 64-bit one either way.)
!ifdef X86
Target x86-unicode
OutFile "hello-nsis-32.exe"
!else
Target amd64-unicode
OutFile "hello-nsis.exe"
!endif
Name "Hello NSIS"
InstallDir "$PROGRAMFILES64\HelloNSIS"
RequestExecutionLevel admin
!include MUI2.nsh
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\HelloNSIS"
Section
  SetShellVarContext all
  SetOutPath $INSTDIR
  File build/hello.exe
  WriteUninstaller $INSTDIR\uninstall.exe
  CreateShortcut "$SMPROGRAMS\Hello NSIS.lnk" $INSTDIR\hello.exe
  WriteRegStr HKLM "Software\HelloNSIS" "Dir" $INSTDIR
  WriteRegStr HKLM "${UNINSTALL}" "DisplayName" "Hello NSIS"
  WriteRegStr HKLM "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
SectionEnd
Section Uninstall
  SetShellVarContext all
  Delete $INSTDIR\hello.exe
  Delete $INSTDIR\uninstall.exe
  Delete "$SMPROGRAMS\Hello NSIS.lnk"
  RMDir $INSTDIR
  DeleteRegKey HKLM "Software\HelloNSIS"
  DeleteRegKey HKLM "${UNINSTALL}"
SectionEnd
