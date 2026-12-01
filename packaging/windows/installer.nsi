; GlazeClip Windows Installer (NSIS Modern UI 2, Unicode, HiDPI, Per-User, LZMA)
;
; Build with:
;   makensis /DAPP_VERSION=0.4.6 /DAPP_VI_VERSION=0.4.6.0 \
;            /DAPP_EXE=target\release\glazeclip.exe \
;            /DOUT_FILE=dist\GlazeClip-v0.4.6-x64-setup.exe \
;            packaging\windows\installer.nsi
;
; Silent auto-update contract (glaze-updater / ADR-007):
;   GlazeClip-<tag>-x64-setup.exe /S /reopen

Unicode True
ManifestDPIAware true
ManifestSupportedOS all

SetCompressor /SOLID lzma
SetCompressorDictSize 16

; ---------------------------------------------------------------------------
; Build-time parameters (overridable via makensis /D...)
; ---------------------------------------------------------------------------
!ifndef APP_NAME
  !define APP_NAME "GlazeClip"
!endif
!ifndef APP_PUBLISHER
  !define APP_PUBLISHER "GlazeClip"
!endif
!ifndef APP_URL
  !define APP_URL "https://github.com/adityahimaone/glazeclip"
!endif
!ifndef APP_EXE_NAME
  !define APP_EXE_NAME "glazeclip.exe"
!endif
!ifndef APP_VERSION
  !define APP_VERSION "0.4.11"
!endif
!ifndef APP_VI_VERSION
  !define APP_VI_VERSION "0.4.11.0"
!endif
!ifndef ROOT_DIR
  !define ROOT_DIR "..\.."
!endif
!ifndef APP_EXE
  !define APP_EXE "${ROOT_DIR}\target\release\glazeclip.exe"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "${ROOT_DIR}\dist\GlazeClip-v${APP_VERSION}-x64-setup.exe"
!endif

!define UNINSTALL_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_NAME}"
!define RUN_REG_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define TRAY_WND_CLASS "GlazeClipTrayClass"
!define TRAY_WND_TITLE "GlazeClipTray"

; ---------------------------------------------------------------------------
; Standard NSIS 3.x Built-in Includes (zero third-party plugins)
; ---------------------------------------------------------------------------
!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!include "WinMessages.nsh"
!include "x64.nsh"

!insertmacro GetParameters
!insertmacro GetOptions
!insertmacro GetSize

; ---------------------------------------------------------------------------
; Installer Attributes
; ---------------------------------------------------------------------------
Name "${APP_NAME} ${APP_VERSION}"
OutFile "${OUT_FILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${UNINSTALL_REG_KEY}" "InstallLocation"
RequestExecutionLevel user
ShowInstDetails nevershow
ShowUninstDetails nevershow
BrandingText "${APP_NAME} ${APP_VERSION}"

; ---------------------------------------------------------------------------
; Variables
; ---------------------------------------------------------------------------
Var ReopenAfterSilent
Var DeleteUserData
Var UninstDialog
Var UninstDataCheckbox

; ---------------------------------------------------------------------------
; Modern UI 2 Branding & Configuration
; ---------------------------------------------------------------------------
!define MUI_ICON "${ROOT_DIR}\crates\glazeclip\assets\app.ico"
!define MUI_UNICON "${ROOT_DIR}\crates\glazeclip\assets\app.ico"

!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_RIGHT
!define MUI_HEADERIMAGE_BITMAP "${ROOT_DIR}\packaging\windows\installer-header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "${ROOT_DIR}\packaging\windows\installer-header.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${ROOT_DIR}\packaging\windows\installer-sidebar.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "${ROOT_DIR}\packaging\windows\installer-sidebar.bmp"

!define MUI_ABORTWARNING
!define MUI_COMPONENTSPAGE_SMALLDESC

!define MUI_WELCOMEPAGE_TITLE "Welcome to ${APP_NAME} Setup"
!define MUI_WELCOMEPAGE_TEXT "Setup will guide you through installing ${APP_NAME} ${APP_VERSION} on your computer.$\r$\n$\r$\n${APP_NAME} installs per-user with no administrator rights required, and keeps your clipboard history and Encrypted Vault safely in your user profile.$\r$\n$\r$\nClick Next to continue."

!define MUI_FINISHPAGE_TITLE "${APP_NAME} is ready"
!define MUI_FINISHPAGE_TEXT "${APP_NAME} ${APP_VERSION} has been installed on your computer.$\r$\n$\r$\nPress Ctrl+Shift+V anytime to open your clipboard deck.$\r$\n$\r$\nClick Finish to close Setup."
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE_NAME}"
!define MUI_FINISHPAGE_RUN_TEXT "Launch ${APP_NAME} now"

; ---------------------------------------------------------------------------
; Wizard Pages
; ---------------------------------------------------------------------------
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${ROOT_DIR}\LICENSE"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

; Uninstaller Pages
!insertmacro MUI_UNPAGE_WELCOME
UninstPage custom un.DataOptionsCreate un.DataOptionsLeave
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH

; Language (must precede VIAddVersionKey)
!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------------------
; Setup Executable PE Version Info
; ---------------------------------------------------------------------------
VIProductVersion "${APP_VI_VERSION}"
VIFileVersion "${APP_VI_VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductName" "${APP_NAME}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "CompanyName" "${APP_PUBLISHER}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "LegalCopyright" "Copyright (c) GlazeClip Contributors (MIT License)"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileDescription" "${APP_NAME} Windows Installer"
VIAddVersionKey /LANG=${LANG_ENGLISH} "FileVersion" "${APP_VI_VERSION}"
VIAddVersionKey /LANG=${LANG_ENGLISH} "ProductVersion" "${APP_VERSION}"

; ---------------------------------------------------------------------------
; Helper Macro: Gracefully close running GlazeClip before install/uninstall
; ---------------------------------------------------------------------------
!macro CloseRunningGlazeClip
  StrCpy $1 0
  FindWindow $0 "${TRAY_WND_CLASS}" "${TRAY_WND_TITLE}"
  ${If} $0 != 0
    DetailPrint "Closing running ${APP_NAME}..."
    SendMessage $0 ${WM_CLOSE} 0 0 /TIMEOUT=2000
    ${DoWhile} $0 != 0
      ${If} $1 >= 20
        ${ExitDo}
      ${EndIf}
      Sleep 150
      IntOp $1 $1 + 1
      FindWindow $0 "${TRAY_WND_CLASS}" "${TRAY_WND_TITLE}"
    ${Loop}
    ; Safety fallback if the tray window did not close within 3 seconds
    ${If} $0 != 0
      nsExec::ExecToLog 'taskkill /F /IM ${APP_EXE_NAME}'
      Pop $2
      Sleep 300
    ${EndIf}
  ${EndIf}
!macroend

; ---------------------------------------------------------------------------
; Installer Sections
; ---------------------------------------------------------------------------
Section "${APP_NAME} (Required)" SecCore
  SectionIn RO

  !insertmacro CloseRunningGlazeClip

  SetOutPath "$INSTDIR"
  File "/oname=${APP_EXE_NAME}" "${APP_EXE}"

  ; Write per-user Uninstaller
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  ; Compute installed footprint in KB for Apps & Features
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0

  ; Register in Windows Apps & Features (HKCU per-user)
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "Publisher" "${APP_PUBLISHER}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "URLInfoAbout" "${APP_URL}"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE_NAME},0"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL_REG_KEY}" "QuietUninstallString" '"$INSTDIR\Uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINSTALL_REG_KEY}" "EstimatedSize" "$0"
SectionEnd

Section "Start Menu Shortcut" SecStartMenu
  SetOutPath "$INSTDIR"
  CreateShortcut "$SMPROGRAMS\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE_NAME}" "" "$INSTDIR\${APP_EXE_NAME}" 0 SW_SHOWNORMAL "" "Native Liquid Glass Clipboard Manager"
SectionEnd

Section "Desktop Shortcut" SecDesktop
  SetOutPath "$INSTDIR"
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE_NAME}" "" "$INSTDIR\${APP_EXE_NAME}" 0 SW_SHOWNORMAL "" "Native Liquid Glass Clipboard Manager"
SectionEnd

Section "Start ${APP_NAME} with Windows" SecStartup
  WriteRegStr HKCU "${RUN_REG_KEY}" "${APP_NAME}" '"$INSTDIR\${APP_EXE_NAME}"'
SectionEnd

; Component Descriptions
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCore} "Core ${APP_NAME} application and uninstaller (required)."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStartMenu} "Add a ${APP_NAME} shortcut to the Windows Start Menu."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} "Add a ${APP_NAME} shortcut to your Desktop."
  !insertmacro MUI_DESCRIPTION_TEXT ${SecStartup} "Automatically launch ${APP_NAME} in the system tray when you sign in to Windows."
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; ---------------------------------------------------------------------------
; Installer Callbacks
; ---------------------------------------------------------------------------
Function .onInit
  SetShellVarContext current
  StrCpy $ReopenAfterSilent "0"

  ; Ensure 64-bit Windows (glazeclip.exe is x64)
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} requires 64-bit Windows 10 or Windows 11."
    Abort
  ${EndIf}

  ; Parse silent updater /reopen flag (glaze-updater/src/platform.rs)
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/reopen" $R1
  ${IfNot} ${Errors}
    StrCpy $ReopenAfterSilent "1"
  ${EndIf}

  ; Preserve user choices on upgrades instead of forcing shortcuts/autostart back on
  ReadRegStr $0 HKCU "${UNINSTALL_REG_KEY}" "InstallLocation"
  ${If} $0 != ""
    ; Existing installation detected
    ${IfNot} ${FileExists} "$DESKTOP\${APP_NAME}.lnk"
      SectionSetFlags ${SecDesktop} 0
    ${EndIf}

    ClearErrors
    ReadRegStr $1 HKCU "${RUN_REG_KEY}" "${APP_NAME}"
    ${If} ${Errors}
    ${OrIf} $1 == ""
      SectionSetFlags ${SecStartup} 0
    ${EndIf}
  ${EndIf}
FunctionEnd

Function .onInstSuccess
  ; In silent update mode (/S /reopen), relaunch GlazeClip automatically
  ${If} ${Silent}
  ${AndIf} $ReopenAfterSilent == "1"
    Exec '"$INSTDIR\${APP_EXE_NAME}"'
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; Uninstaller Callbacks & Custom Data-Retention Page
; ---------------------------------------------------------------------------
Function un.onInit
  SetShellVarContext current
  ; Always preserve user data by default (including silent /S uninstalls)
  StrCpy $DeleteUserData "0"
FunctionEnd

Function un.DataOptionsCreate
  !insertmacro MUI_HEADER_TEXT "Uninstall Options" "Choose whether to keep or remove your ${APP_NAME} data."

  nsDialogs::Create 1018
  Pop $UninstDialog
  ${If} $UninstDialog == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 36u "Setup will uninstall ${APP_NAME} from:$\r$\n$INSTDIR$\r$\n$\r$\nBy default, your clipboard history, Encrypted Vault, and settings are preserved."
  Pop $0

  ${NSD_CreateCheckbox} 0 46u 100% 18u "Also remove clipboard history, Encrypted Vault, and settings (%APPDATA%\${APP_NAME})"
  Pop $UninstDataCheckbox
  ${NSD_SetState} $UninstDataCheckbox ${BST_UNCHECKED}

  ${NSD_CreateLabel} 14u 66u 94% 28u "Warning: Checking this option permanently deletes history.db, vault.db, cached thumbnails, and local settings. This cannot be undone."
  Pop $1

  nsDialogs::Show
FunctionEnd

Function un.DataOptionsLeave
  ${NSD_GetState} $UninstDataCheckbox $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $DeleteUserData "1"
  ${Else}
    StrCpy $DeleteUserData "0"
  ${EndIf}
FunctionEnd

; ---------------------------------------------------------------------------
; Uninstaller Section
; ---------------------------------------------------------------------------
Section "Uninstall"
  !insertmacro CloseRunningGlazeClip

  ; Remove shortcuts
  Delete "$SMPROGRAMS\${APP_NAME}.lnk"
  RMDir /r "$SMPROGRAMS\${APP_NAME}"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  ; Remove Launch-at-Login registry entry
  DeleteRegValue HKCU "${RUN_REG_KEY}" "${APP_NAME}"

  ; Remove application files & install directory
  Delete "$INSTDIR\${APP_EXE_NAME}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"

  ; Remove Add/Remove Programs registration
  DeleteRegKey HKCU "${UNINSTALL_REG_KEY}"

  ; Remove user data ONLY if explicitly opted in via interactive uninstaller checkbox
  ${If} $DeleteUserData == "1"
    RMDir /r "$APPDATA\${APP_NAME}"
    RMDir /r "$LOCALAPPDATA\${APP_NAME}"
  ${EndIf}
SectionEnd
