# Windows 安装及 DAW 集成

## 安装方式

Windows x64（Windows 10 2004 或更新版本）提供 `RynthV-Windows-x64-Portable.zip` 和 `RynthV-Setup.exe` 两种发行物。便携版解压到可写目录后运行 `rynthv.exe`，模型默认下载至同级 models/；配置仍使用用户配置目录。便携版不自动安装 Python/GPU 依赖或 VST3。安装版，采用 NSIS Modern UI 2，包含品牌图标、欢迎页、许可证、组件页、目录页、进度与完成页。支持简体中文、English、日本語。主程序不再通过 MSIX 注册，不要求导入开发证书。

默认安装到 `%LOCALAPPDATA%\Programs\RynthV`，允许选择其他目录，当前用户安装无需管理员权限。添加开始菜单快捷方式、Windows 已安装应用条目及卸载程序；桌面快捷方式可选。升级应关闭 RynthV 和 DAW，使用原目录；如需迁移目录，先卸载旧版。不自动删除以前安装的 MSIX 版本，使用 Windows 设置按需卸载，避免误删其中的配置。Linux 保留 TAR.GZ。

默认不安装额外运行时。可选 Python 3.14、CUDA PyTorch、DirectML 和 VST3。CUDA 自动安装 Python 3.14；DirectML 使用单独 Python 3.12，以匹配固定版本 wheel。两种 GPU 环境可共存。

- Python：python.org 官方 Python Install Manager（26.2 及官方 SHA256 校验）及其官方运行时目录。仅当选择 Python/GPU 且缺少管理器时才下载其官方 MSIX；RynthV 本身不使用 MSIX。
- CUDA：download.pytorch.org/whl/cu128，torch 2.10.0+cu128。
- DirectML：pypi.org/simple，torch-directml 0.2.5.dev240914，NumPy 1.26.4。

运行时位于 `%LOCALAPPDATA%\RynthVRuntime`，不修改全局 PATH 或已有 Python 环境。CUDA 与 DirectML 各用独立 venv，安装脚本检查 pip 依赖和矩阵运算。驱动或硬件不可用时仍需要 CPU 回退。安装可选组件时日志显示在 NSIS 详细信息页，失败返回非零退出码，已成功安装的主程序可以保留并重试。

## 本地打包与签名

安装 NSIS 3.x，编译 Rust release binaries，再执行：

```powershell
./packaging/windows/build-portable.ps1
./packaging/windows/build-nsis.ps1 -PluginDir dist/plugin
```

省略 PluginDir 时不包含 VST3。CI 运行普通 VST3 validator，并执行静默安装、同路径升级、卸载测试（不下载大型可选运行时）。NSIS 不要求 MSIX 的受信任证书；未签名 EXE 可能触发 Windows SmartScreen。若配置 Actions secrets `RYNTHV_SIGN_PFX_BASE64` 和 `RYNTHV_SIGN_PFX_PASSWORD`，正式标签构建使用 Authenticode 签名。旧 MSIX 构建脚本保留作备用，不是默认发行物。

## VST3 乐器（完整编辑器预览）

Windows x64 原生 VST3 组件通过 Steinberg SDK 3.8.1 构建。插件安装到当前用户的 `%LOCALAPPDATA%\Programs\Common\VST3\RynthV.vst3`，部分旧宿主需要手动设置扫描路径。升级前关闭宿主。

- 插入 RynthV 乐器，打开插件界面。插件承载完整的原有 RynthV 编辑器（钢琴卷帘、歌词、音素、声库、参数、音轨、效果、设置等），不再使用四个导入按钮。当前 Windows 实现使用独立编辑器进程与子窗口嵌入，GPU 与 Python 不进入宿主进程。
- 文件 → 保存到宿主内部（Ctrl+S）提交工程快照；保存 DAW 工程才真正写入宿主工程文件。编辑完成后自动提交，外部 RVP 与 SVP 导出仍可用。
- VST3 state v3 包含完整 RVP 和兼容 SVP 字节（各 32 MiB 上限），不是外部 SVP 路径。重新打开宿主工程时恢复到私有工作区，不依赖原 SVP 文件。外部伴奏文件、声库、模型仍需存在于可访问位置，不打包进宿主。
- 后台合成使用完整编辑器的多声库路由与混音，输出 48 kHz 双声道 PCM；含音轨效果、齐唱、伴奏和混音控制。旧状态路径及显式声库覆盖仍有兼容路径。渲染缓存按宿主采样率插值，时间线最多 600 秒。导出前应确认渲染完成。
- 同一工程更新保留最近一次成功的 PCM，关闭界面不会删除宿主状态。宿主调用保存时会请求 GUI 提交快照，超时返回失败，而不是无提示写入过期数据。
- 当前使用宿主 sample clock 播放；尚未实现宿主全局 tempo map 自动导入、双向 transport、DAW 原生撤销同步。插件仍在验证阶段：跨进程窗口焦点、DPI、宿主键盘快捷键、多窗口与实时/离线导出需要真实 DAW 测试。不是常规实时 MIDI 音源。

## ARA2

独立、默认关闭的实验构建目标 `RynthV-ARA` 使用 Celemony ARA SDK 实现主工厂、角色绑定、文档控制器和区域播放渲染器。它共享完整编辑器、文档级渲染任务及工作区；支持无拉伸区域的源偏移、移动、裁剪和多采样率播放。

选择一个音频源的区域后编辑工程，按该源的 persistent ID 替换，其他源保留缓存原音频（每文档 128 MiB，单/双声道）。完整文档 archive v3 保存 RVP、SVP 及源 ID，而非临时路径；恢复采用宿主 ID 映射，旧版归档仍可识别。部分对象归档不包含全局绑定。每个文档仍仅有一个目标音频源；在 UI 正在编辑时，当前实现拒绝覆盖已打开工程的状态恢复请求。未实现完整 ARA Bridge 模式或 tempo map 同步。

普通 VST3 与 ARA2 使用不同组件 UID。独立 Actions 工作流验证编译及 VST validator，但不等同于真实 ARA 宿主测试。安装向导暂不包含 ARA2 选项，避免分发未经宿主验证的实现。不要用于唯一一份生产工程。

设计参考：[Synthesizer V Studio 2 Pro 用户手册：Instrument Plugin Setup](https://sv2.docs.dreamtonics.com/en/inst-plugin)（宿主内部保存及完整编辑器工作方式）。RynthV 是独立项目，并未使用 Dreamtonics 插件源码。

## 卸载

在 Windows 设置的已安装应用中卸载 RynthV，或运行安装目录下的 Uninstall.exe。先关闭 RynthV 和 DAW。卸载仅移除已登记的 RynthV 程序文件、快捷方式与该安装器管理的 VST3，不递归删除用户选择的主程序目录。保留工程、声库、偏好设置及 Python 运行时。若不再使用安装器管理的运行环境，可手动移除 `%LOCALAPPDATA%\RynthVRuntime`；已有其他 Python 安装不受影响。
