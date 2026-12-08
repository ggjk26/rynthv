Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"
!include "Sections.nsh"
!include "FileFunc.nsh"

!ifndef STAGE
  !error "Use build-nsis.ps1 to prepare the staging directory"
!endif
!define KEY "Software\RynthV\Install"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\RynthV"
Name "RynthV ${VERSION}"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\RynthV"
InstallDirRegKey HKCU "${KEY}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
ShowInstDetails show
ShowUninstDetails show
BrandingText "RynthV | Singing voice synthesis"
VIProductVersion "${VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "RynthV"
VIAddVersionKey /LANG=1033 "FileDescription" "RynthV Windows Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "RynthV contributors"

!define MUI_ABORTWARNING
!define MUI_ICON "${STAGE}\RynthV.ico"
!define MUI_UNICON "${STAGE}\RynthV.ico"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "${STAGE}\header.bmp"
!define MUI_HEADERIMAGE_RIGHT
!define MUI_WELCOMEFINISHPAGE_BITMAP "${STAGE}\welcome.bmp"
!define MUI_FINISHPAGE_RUN "$INSTDIR\rynthv.exe"
!define MUI_FINISHPAGE_RUN_NOTCHECKED
!define MUI_LANGDLL_REGISTRY_ROOT HKCU
!define MUI_LANGDLL_REGISTRY_KEY "${KEY}"
!define MUI_LANGDLL_REGISTRY_VALUENAME "Language"
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "${STAGE}\app\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_UNPAGE_FINISH
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "Japanese"

LangString MainName ${LANG_ENGLISH} "RynthV editor (required)"
LangString MainName ${LANG_SIMPCHINESE} "RynthV 编辑器（必选）"
LangString MainName ${LANG_JAPANESE} "RynthV エディター（必須）"
LangString PyName ${LANG_ENGLISH} "Python 3.14 + 3.12 x64 (bundled)"
LangString PyName ${LANG_SIMPCHINESE} "Python 3.14 + 3.12 x64 (bundled)"
LangString PyName ${LANG_JAPANESE} "Python 3.14 + 3.12 x64 (bundled)"
LangString CudaName ${LANG_ENGLISH} "PyTorch CUDA 12.8"
LangString CudaName ${LANG_SIMPCHINESE} "PyTorch CUDA 12.8（NVIDIA）"
LangString CudaName ${LANG_JAPANESE} "PyTorch CUDA 12.8（NVIDIA）"
LangString DmlName ${LANG_ENGLISH} "PyTorch DirectML"
LangString DmlName ${LANG_SIMPCHINESE} "PyTorch DirectML"
LangString DmlName ${LANG_JAPANESE} "PyTorch DirectML"
LangString PluginName ${LANG_ENGLISH} "VST3 instrument"
LangString PluginName ${LANG_SIMPCHINESE} "VST3 乐器插件"
LangString PluginName ${LANG_JAPANESE} "VST3 インストゥルメント"
LangString DesktopName ${LANG_ENGLISH} "Desktop shortcut"
LangString DesktopName ${LANG_SIMPCHINESE} "桌面快捷方式"
LangString DesktopName ${LANG_JAPANESE} "デスクトップのショートカット"
LangString MainDesc ${LANG_ENGLISH} "Editor, synthesis and DAW renderer. No commercial voicebanks are bundled."
LangString MainDesc ${LANG_SIMPCHINESE} "编辑器、合成工具及 DAW 渲染器。不包含商业声库。"
LangString MainDesc ${LANG_JAPANESE} "エディター、合成ツール、DAW レンダラー。商用歌声データベースは含みません。"
LangString PyDesc ${LANG_ENGLISH} "Bundled portable CPython 3.12 and 3.14, extracted into the RynthV directory."
LangString PyDesc ${LANG_SIMPCHINESE} "内置便携 CPython 3.12 和 3.14，自动解压到 RynthV 目录。"
LangString PyDesc ${LANG_JAPANESE} "同梱のポータブル CPython 3.12 と 3.14 を RynthV フォルダーに展開します。"
LangString CudaDesc ${LANG_ENGLISH} "Includes Python 3.12, CUDA-enabled Torch and NumPy. Several GB of downloads."
LangString CudaDesc ${LANG_SIMPCHINESE} "自动安装 Python 3.12、CUDA 版 Torch 和 NumPy。需要数 GB 下载空间。"
LangString CudaDesc ${LANG_JAPANESE} "Python 3.12、CUDA 版 Torch、NumPy を導入します。数 GB の通信が必要です。"
LangString DmlDesc ${LANG_ENGLISH} "Uses a separate Python 3.12 runtime for compatible DirectML wheels."
LangString DmlDesc ${LANG_SIMPCHINESE} "独立 Python 3.12 环境，适配 DirectML 的现有安装包。"
LangString DmlDesc ${LANG_JAPANESE} "DirectML 対応の独立した Python 3.12 環境を導入します。"
LangString VstDesc ${LANG_ENGLISH} "Install project playback instrument in the per-user VST3 folder. Close DAWs before upgrading."
LangString VstDesc ${LANG_SIMPCHINESE} "安装工程播放型 VST3 到当前用户插件目录。升级前关闭 DAW。"
LangString VstDesc ${LANG_JAPANESE} "ユーザー用 VST3 フォルダーに導入します。更新前に DAW を終了してください。"
LangString DesktopDesc ${LANG_ENGLISH} "Create a shortcut on your desktop."
LangString DesktopDesc ${LANG_SIMPCHINESE} "在桌面创建 RynthV 快捷方式。"
LangString DesktopDesc ${LANG_JAPANESE} "デスクトップにショートカットを作成します。"
LangString Failed ${LANG_ENGLISH} "Installation failed. Close RynthV and DAWs, inspect the details, then retry."
LangString Failed ${LANG_SIMPCHINESE} "安装失败。请关闭 RynthV 与 DAW，查看详细日志后重试。"
LangString Failed ${LANG_JAPANESE} "インストールに失敗しました。RynthV と DAW を終了し、詳細を確認して再試行してください。"
Var ExistingDir

Section "$(MainName)" SecMain
  SectionIn RO
  ; Silent installs bypass the directory page, so enforce the same guard here.
  ${If} $ExistingDir != ""
  ${AndIf} $ExistingDir != $INSTDIR
    DetailPrint "Uninstall the previous RynthV installation before moving it."
    Call FailInstall
  ${EndIf}
  SetOutPath "$INSTDIR"
  ClearErrors
  File /r "${STAGE}\app\*"
  IfErrors installFailed
  SetOutPath "$INSTDIR\runtime"
  ; Do not overwrite packages or existing interpreter files on upgrade.
  SetOverwrite off
  File /r "${STAGE}\runtime\*"
  IfErrors installFailed
  SetOverwrite on
  SetOutPath "$INSTDIR"
  IfErrors installFailed
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  IfErrors installFailed
  WriteRegStr HKCU "${KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "RynthV"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "Publisher" "RynthV"
  WriteRegStr HKCU "${UNKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\rynthv.exe"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '$\"$INSTDIR\Uninstall.exe$\"'
  WriteRegStr HKCU "${UNKEY}" "QuietUninstallString" '$\"$INSTDIR\Uninstall.exe$\" /S'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1
  CreateDirectory "$SMPROGRAMS\RynthV"
  CreateShortcut "$SMPROGRAMS\RynthV\RynthV.lnk" "$INSTDIR\rynthv.exe"
  CreateShortcut "$SMPROGRAMS\RynthV\Uninstall.lnk" "$INSTDIR\Uninstall.exe"
  Goto done
  installFailed:
    Call FailInstall
  done:
SectionEnd

!macro RuntimeSection COMPONENT
  DetailPrint "Installing optional ${COMPONENT} runtime..."
  InitPluginsDir
  SetOutPath "$INSTDIR"
  nsExec::ExecToLog '"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\install-runtime.ps1" -Component ${COMPONENT} -InstallDir "$INSTDIR"'
  Pop $0
  ${If} $0 != "0"
    DetailPrint "Optional component ${COMPONENT} failed: $0"
    Call FailInstall
  ${EndIf}
!macroend

Section "$(PyName)" SecPython
  SectionIn RO
  !insertmacro RuntimeSection python
SectionEnd
Section /o "$(CudaName)" SecCuda
  !insertmacro RuntimeSection cuda
SectionEnd
Section /o "$(DmlName)" SecDml
  !insertmacro RuntimeSection directml
SectionEnd

!ifdef WITH_VST3
Section /o "$(PluginName)" SecVst
  ; Only the RynthV bundle is touched, never the enclosing DAW plug-in folder.
  StrCpy $1 "$LOCALAPPDATA\Programs\Common\VST3"
  CreateDirectory "$1"
  GetTempFileName $2 "$1"
  Delete "$2"
  CreateDirectory "$2"
  SetOutPath "$2"
  ClearErrors
  File /r "${STAGE}\plugin\RynthV.vst3\*"
  IfErrors vstStageFailed
  SetOutPath "$INSTDIR"
  GetTempFileName $3 "$1"
  Delete "$3"
  IfFileExists "$1\RynthV.vst3\*.*" 0 vstPublish
  ; Refuse to overwrite an unowned bundle without explicit confirmation.
  ReadRegDWORD $4 HKCU "${KEY}" "VST3"
  ${If} $4 != 1
    IfSilent vstStageFailed
    MessageBox MB_YESNO|MB_ICONQUESTION "Replace the existing RynthV VST3 bundle? Close all DAWs first." IDYES +2
    Goto vstStageFailed
  ${EndIf}
  ClearErrors
  Rename "$1\RynthV.vst3" "$3"
  IfErrors vstStageFailed
  vstPublish:
  ClearErrors
  Rename "$2" "$1\RynthV.vst3"
  IfErrors vstRollback
  WriteRegDWORD HKCU "${KEY}" "VST3" 1
  RMDir /r "$3"
  Goto vstDone
  vstRollback:
    IfFileExists "$3\*.*" 0 vstStageFailed
    Rename "$3" "$1\RynthV.vst3"
  vstStageFailed:
    SetOutPath "$INSTDIR"
    RMDir /r "$2"
    Call FailInstall
  vstDone:
SectionEnd
!endif

Section /o "$(DesktopName)" SecDesktop
  CreateShortcut "$DESKTOP\RynthV.lnk" "$INSTDIR\rynthv.exe"
SectionEnd

!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
 !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} $(MainDesc)
 !insertmacro MUI_DESCRIPTION_TEXT ${SecPython} $(PyDesc)
 !insertmacro MUI_DESCRIPTION_TEXT ${SecCuda} $(CudaDesc)
 !insertmacro MUI_DESCRIPTION_TEXT ${SecDml} $(DmlDesc)
 !ifdef WITH_VST3
 !insertmacro MUI_DESCRIPTION_TEXT ${SecVst} $(VstDesc)
 !endif
 !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} $(DesktopDesc)
!insertmacro MUI_FUNCTION_DESCRIPTION_END

Function FailInstall
  IfSilent +2
  MessageBox MB_OK|MB_ICONSTOP "$(Failed)"
  SetErrorLevel 1
  Abort
FunctionEnd

Function .onInit
  SetRegView 64
  SetShellVarContext current
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "RynthV requires Windows x64."
    SetErrorLevel 1
    Abort
  ${EndIf}
  ReadRegStr $ExistingDir HKCU "${KEY}" "InstallDir"
  IfSilent noLanguage
  !insertmacro MUI_LANGDLL_DISPLAY
  noLanguage:
  ; A silent CI install can explicitly select the plug-in (no downloads).
  !ifdef WITH_VST3
  ${GetParameters} $0
  ClearErrors
  ${GetOptions} $0 "/VST3" $1
  IfErrors +2
  !insertmacro SelectSection ${SecVst}
  !endif
FunctionEnd

Function .onVerifyInstDir
  ; Upgrades stay at their previous path; uninstall first to relocate.
  ${If} $ExistingDir != ""
  ${AndIf} $ExistingDir != $INSTDIR
    Abort
  ${EndIf}
FunctionEnd

Function un.onInit
  SetRegView 64
  SetShellVarContext current
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section "Uninstall"
  ; No recursive deletion of the user-selected installation directory.
  ReadRegStr $0 HKCU "${KEY}" "InstallDir"
  ${If} $0 != $INSTDIR
    SetErrorLevel 1
    Abort
  ${EndIf}
  ReadRegDWORD $1 HKCU "${KEY}" "VST3"
  ${If} $1 == 1
    ClearErrors
    RMDir /r "$LOCALAPPDATA\Programs\Common\VST3\RynthV.vst3"
    IfErrors uninstallFailed
  ${EndIf}
  ClearErrors
  Delete "$INSTDIR\rynthv.exe"
  Delete "$INSTDIR\rynthv-synth.exe"
  Delete "$INSTDIR\rynthv-flat-inspect.exe"
  Delete "$INSTDIR\rynthv-daw-render.exe"
  Delete "$INSTDIR\install-runtime.ps1"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\MOZC-DICTIONARY-LICENSE.txt"
  IfErrors uninstallFailed
  Delete "$SMPROGRAMS\RynthV\RynthV.lnk"
  Delete "$SMPROGRAMS\RynthV\Uninstall.lnk"
  RMDir "$SMPROGRAMS\RynthV"
  Delete "$DESKTOP\RynthV.lnk"
  DeleteRegKey HKCU "${UNKEY}"
  DeleteRegKey HKCU "${KEY}"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  ; Deliberately retain user projects, voicebanks, preferences and runtime venvs.
  Goto uninstallDone
  uninstallFailed:
    DetailPrint "Close RynthV and DAWs before uninstalling."
    SetErrorLevel 1
    Abort
  uninstallDone:
SectionEnd
