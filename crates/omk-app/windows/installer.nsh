; 설치 프로그램 훅 — 옛 Windows 앱(Electron, OpenMake Companion 0.1.x)을 새 앱으로 바꾼다.
;
; 두 앱은 식별자가 달라 설치 프로그램이 서로를 모른다. 둘이 함께 남으면 트레이에 둘이 떠 같은 PC 를 따로 연결한다.
;   PREINSTALL  : 옛 앱이 떠 있으면 묻고 끝낸다(취소하면 아무것도 바꾸지 않고 멈춘다).
;   POSTINSTALL : 새 앱이 다 깔린 뒤 옛 앱의 제거 프로그램을 조용히 돌린다. 못 지우면 알리고, 새 앱은 그대로 둔다.
;
; 사용자 자료는 어느 쪽도 지우지 않는다: 옛 앱의 것은 %APPDATA%\openmake-companion-desktop(Electron 이 package.json 의 name 으로 정한다),
; 새 앱의 것은 %APPDATA%\OpenMake Companion 이다. 옛 제거 프로그램은 --delete-app-data 를 줄 때만 자료를 지우므로 그 인자를 주지 않는다.

!define OLDAPP_NAME "OpenMake Companion"
; electron-builder 가 appId(cc.openmake.companion)에서 만든 값(UUID v5) — 옛 앱의 레지스트리 자리다. 옛 앱은 동결이라 바뀌지 않는다.
!define OLDAPP_GUID "5dc6100b-cd5c-5d45-9e38-a58378a4b10d"

Var OldAppDir
Var OldAppMessage

; $OldAppDir = 옛 앱이 깔린 폴더, 없으면 빈 글. ROOT 는 HKCU(나만) 또는 HKLM(모든 사용자).
!macro OldAppFind ROOT
  ReadRegStr $OldAppDir ${ROOT} "Software\${OLDAPP_GUID}" "InstallLocation"
  ${If} $OldAppDir != ""
  ${AndIfNot} ${FileExists} "$OldAppDir\Uninstall ${OLDAPP_NAME}.exe"
    StrCpy $OldAppDir ""
  ${EndIf}
!macroend

!macro OldAppStop ROOT
  !insertmacro OldAppFind ${ROOT}
  ${If} $OldAppDir != ""
    ; Tauri 의 매크로 — 그 실행 파일을 연 프로세스를 찾아, 묻고(조용한 설치는 묻지 않고) 끝낸다. 취소·실패는 설치를 멈춘다.
    !insertmacro CheckIfAppIsRunning "$OldAppDir\${OLDAPP_NAME}.exe" "${OLDAPP_NAME}"
  ${EndIf}
!macroend

; FLAG 는 옛 제거 프로그램이 어느 쪽 설치를 지울지(/currentuser·/allusers). 모든 사용자용은 제거 프로그램이 관리자 확인(UAC)을 띄운다.
!macro OldAppRemove ROOT FLAG
  !insertmacro OldAppFind ${ROOT}
  ${If} $OldAppDir != ""
    DetailPrint "${OLDAPP_NAME}: $OldAppDir"
    ; 제 폴더를 지우는 프로그램이라 밖으로 복사해 돌린다. `_?=` 는 끝날 때까지 기다리게 한다(마지막 인자, 따옴표 없이).
    ; --updated 는 electron-builder 가 판을 올릴 때 주는 인자다 — 쓰는 중인 파일이 있으면 되돌리고 멈춘다.
    InitPluginsDir
    CopyFiles /SILENT "$OldAppDir\Uninstall ${OLDAPP_NAME}.exe" "$PLUGINSDIR\old-uninstall.exe"
    ExecWait '"$PLUGINSDIR\old-uninstall.exe" /S ${FLAG} --updated _?=$OldAppDir'
    Delete "$PLUGINSDIR\old-uninstall.exe"
    ClearErrors
    ${If} ${FileExists} "$OldAppDir\${OLDAPP_NAME}.exe"
      ${Select} $LANGUAGE
        ${Case} 1042
          StrCpy $OldAppMessage "옛 앱 ${OLDAPP_NAME} 을 지우지 못했습니다. Windows 설정의 설치된 앱에서 직접 제거해 주세요."
        ${Case} 1041
          StrCpy $OldAppMessage "以前のアプリ ${OLDAPP_NAME} を削除できませんでした。Windows の設定の「インストールされているアプリ」から削除してください。"
        ${Case} 2052
          StrCpy $OldAppMessage "无法移除旧应用 ${OLDAPP_NAME}。请在 Windows 设置的“已安装的应用”中手动卸载。"
        ${Case} 1031
          StrCpy $OldAppMessage "Die alte App ${OLDAPP_NAME} konnte nicht entfernt werden. Bitte deinstallieren Sie sie in den Windows-Einstellungen unter „Installierte Apps“."
        ${Default}
          StrCpy $OldAppMessage "The old app ${OLDAPP_NAME} could not be removed. Please uninstall it from Installed apps in Windows Settings."
      ${EndSelect}
      DetailPrint $OldAppMessage
      ${If} $PassiveMode <> 1
        MessageBox MB_OK|MB_ICONEXCLAMATION $OldAppMessage /SD IDOK
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro OldAppStop HKCU
  !insertmacro OldAppStop HKLM
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro OldAppRemove HKCU "/currentuser"
  !insertmacro OldAppRemove HKLM "/allusers"
!macroend
