; Undithered Studio Windows 10+ (x64) Single-File Portable Launcher (.exe)
; Zero-admin user-mode self-extracting portable executable (caches runtime per version for instant relaunch)
!include "WinVer.nsh"
!include "x64.nsh"
!include "FileFunc.nsh"

!define APP_NAME "Undithered Studio"
!define APP_VERSION "2.0.0"
!define APP_EXE "Undithered.exe"

Name "${APP_NAME} ${APP_VERSION} Portable"
OutFile "${OUT_FILE}"
Unicode True
RequestExecutionLevel user
SilentInstall silent
AutoCloseWindow true
Icon "${ICON_FILE}"
SetCompressor /SOLID lzma

VIProductVersion "2.0.0.0"
VIAddVersionKey "ProductName" "${APP_NAME} Portable"
VIAddVersionKey "CompanyName" "Undithered"
VIAddVersionKey "FileDescription" "${APP_NAME} Portable (Windows 10+ x64)"
VIAddVersionKey "FileVersion" "${APP_VERSION}"
VIAddVersionKey "ProductVersion" "${APP_VERSION}"
VIAddVersionKey "LegalCopyright" "GPL-3.0-or-later"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} Portable requires 64-bit Windows 10 or newer."
    Abort
  ${EndIf}
  ${IfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} Portable requires Windows 10 (64-bit) or newer."
    Abort
  ${EndIf}
FunctionEnd

Section "PortableRun"
  StrCpy $0 "$LOCALAPPDATA\Undithered\portable-${APP_VERSION}"
  IfFileExists "$0\.stamp-${APP_VERSION}" already_extracted
    CreateDirectory "$0"
    SetOutPath "$0"
    File /r "${STAGE_DIR}\*.*"
    FileOpen $1 "$0\.stamp-${APP_VERSION}" w
    FileWrite $1 "${APP_VERSION}"
    FileClose $1
  already_extracted:
  ${GetParameters} $2
  SetOutPath "$0"
  Exec '"$0\${APP_EXE}" $2'
SectionEnd
