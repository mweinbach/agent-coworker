; The Windows installer of Cowork Blood. It installs for one person, so Windows asks for no administrator and the app can
; update itself afterwards. Chats and settings are in ~\.cowork-blood-desktop, which neither half of this ever touches.
;
;   makensis -DVERSION=2027.1.2 "-DTREE=C:\made\Cowork Blood" -DOUT=C:\upload\setup.exe installer.nsi
;
; TREE is the folder that delivery.main made. Both halves take /S for a run without questions, and the installer also takes
; /D=FOLDER as its last option. Exit codes: 1 cancelled, 2 refused or failed.

Unicode true
SetCompressor /SOLID lzma
ManifestDPIAware true
ManifestSupportedOS all
RequestExecutionLevel user

!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!include x64.nsh
!include WinVer.nsh

!define NAME "Cowork Blood"
; The app corrects the version here after it updated itself: native_shell/src/c/win.c has the same key.
!define LISTED "Software\Microsoft\Windows\CurrentVersion\Uninstall\CoworkBlood"
; In every package, so it tells a folder of ours from any other.
!define MARK "cowork-package.json"

Name "${NAME}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\${NAME}"
InstallDirRegKey HKCU "${LISTED}" "InstallLocation"
BrandingText "${NAME} ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "${NAME}"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey FileDescription "${NAME} Setup"
VIAddVersionKey CompanyName "Cowork"
VIAddVersionKey LegalCopyright ""

!define MUI_ICON "${TREE}\icon.ico"
!define MUI_UNICON "${TREE}\icon.ico"
; The logo on its own ground, at twice the size for sharp screens.
!define MUI_WELCOMEFINISHPAGE_BITMAP "installer.bmp"
!define MUI_ABORTWARNING
!define MUI_WELCOMEPAGE_TEXT "This installs ${NAME} ${VERSION} for you. It needs no administrator, and later versions arrive by themselves.$\r$\n$\r$\nIf ${NAME} is already here, this replaces the program and keeps your chats and settings."
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_LEAVE CheckFolder
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\cowork-desktop.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Open ${NAME}"
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Add a shortcut to the desktop"
!define MUI_FINISHPAGE_SHOWREADME_NOTCHECKED
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION DesktopShortcut
!insertmacro MUI_PAGE_FINISH

!define MUI_UNCONFIRMPAGE_TEXT_TOP "This removes the program. Your chats and settings stay in $PROFILE\.cowork-blood-desktop for the next time. Delete that folder if you don't want them anymore."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

; Says why it stops, or only ends with 2 when nobody is there to read it.
!macro Refuse TEXT
  MessageBox MB_OK|MB_ICONSTOP "${TEXT}" /SD IDOK
  SetErrorLevel 2
  Quit
!macroend

; Windows doesn't let anyone write to a program that runs. Waits until all three are closed.
!macro WaitUntilClosed UN
Function ${UN}WaitUntilClosed
  again:
  StrCpy $1 ""
  !insertmacro Probe "cowork-desktop.exe"
  !insertmacro Probe "cowork-server.exe"
  !insertmacro Probe "cowork.exe"
  StrCmp $1 "" closed
  MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${NAME} is still open ($1). Close it, and then choose Retry." /SD IDCANCEL IDRETRY again
  SetErrorLevel 2
  Quit
  closed:
FunctionEnd
!macroend

!macro Probe FILE
  ${If} ${FileExists} "$INSTDIR\${FILE}"
    ClearErrors
    FileOpen $0 "$INSTDIR\${FILE}" a
    ${If} ${Errors}
      StrCpy $1 "${FILE}"
    ${Else}
      FileClose $0
    ${EndIf}
  ${EndIf}
!macroend

!insertmacro WaitUntilClosed ""
!insertmacro WaitUntilClosed "un."

; The uninstaller clears this folder, so it must not be one that has something else in it.
; Leaves $2 empty when the folder is fine.
Function LookAtFolder
  StrCpy $2 ""
  ${If} ${FileExists} "$INSTDIR\${MARK}"
    Return
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\*.*"
    ${DirState} "$INSTDIR" $0
    ${If} $0 <> 0
      StrCpy $2 "$INSTDIR has other files in it. Choose an empty or a new folder."
    ${EndIf}
  ${EndIf}
FunctionEnd

Function CheckFolder
  Call LookAtFolder
  ${If} $2 != ""
    MessageBox MB_OK|MB_ICONEXCLAMATION "$2" /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Function .onInit
  ${IfNot} ${RunningX64}
  ${OrIfNot} ${AtLeastWin10}
    !insertmacro Refuse "${NAME} needs a 64-bit Windows 10 or later."
  ${EndIf}
FunctionEnd

Function DesktopShortcut
  CreateShortcut "$DESKTOP\${NAME}.lnk" "$INSTDIR\cowork-desktop.exe" "" "$INSTDIR\icon.ico"
FunctionEnd

Section
  SetShellVarContext current
  Call LookAtFolder
  ${If} $2 != ""
    !insertmacro Refuse "$2"
  ${EndIf}
  Call WaitUntilClosed
  SetOutPath "$INSTDIR"
  SetOverwrite on
  ClearErrors
  File /r "${TREE}\*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  ${If} ${Errors}
    !insertmacro Refuse "Windows didn't let the installer write to $INSTDIR."
  ${EndIf}
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\cowork-desktop.exe" "" "$INSTDIR\icon.ico"

  WriteRegStr HKCU "${LISTED}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${LISTED}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${LISTED}" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKCU "${LISTED}" "Publisher" "Cowork"
  WriteRegStr HKCU "${LISTED}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${LISTED}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${LISTED}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${LISTED}" "NoModify" 1
  WriteRegDWORD HKCU "${LISTED}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${LISTED}" "EstimatedSize" "$0"
SectionEnd

Section Uninstall
  SetShellVarContext current
  ${IfNot} ${FileExists} "$INSTDIR\${MARK}"
    !insertmacro Refuse "$INSTDIR doesn't have ${NAME} in it, so nothing was removed."
  ${EndIf}
  Call un.WaitUntilClosed
  ; What the package has, and what updates have left. By kind and not by name, as a later version may bring another library.
  ; A file that someone else put here stays, and then so does the folder.
  Delete "$INSTDIR\*.exe"
  Delete "$INSTDIR\*.dll"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\${MARK}"
  FindFirst $0 $1 "$INSTDIR\.cowork-update-*"
  ${DoWhile} $1 != ""
    RMDir /r "$INSTDIR\$1"
    FindNext $0 $1
  ${Loop}
  FindClose $0
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\${NAME}.lnk"
  Delete "$DESKTOP\${NAME}.lnk"
  DeleteRegKey HKCU "${LISTED}"
SectionEnd
