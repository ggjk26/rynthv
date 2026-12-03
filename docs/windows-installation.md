# Windows 安装及 DAW 集成

## 安装方式

Windows x64（Windows 10 2004 或更新版本）默认发行物为 `RynthV-Setup.exe`，采用 NSIS Modern UI 2，包含品牌图标、欢迎页、许可证、组件页、目录页、进度与完成页。支持简体中文、English、日本語。主程序不再通过 MSIX 注册，不要求导入开发证书。

默认安装到 `%LOCALAPPDATA%\Programs\RynthV`，允许选择其他目录，当前用户安装无需管理员权限。添加开始菜单快捷方式、Windows 已安装应用条目及卸载程序；桌面快捷方式可选。升级应关闭 RynthV 和 DAW，使用原目录；如需迁移目录，先卸载旧版。不自动删除以前安装的 MSIX 版本，使用 Windows 设置按需卸载，避免误删其中的配置。Linux 保留 TAR.GZ。

默认不安装额外运行时。可选 Python 3.14、CUDA PyTorch、DirectML 和 VST3。CUDA 自动安装 Python 3.14；DirectML 使用单独 Python 3.12，以匹配固定版本 wheel。两种 GPU 环境可共存。

- Python：python.org 官方 Python Install Manager（26.2 及官方 SHA256 校验）及其官方运行时目录。仅当选择 Python/GPU 且缺少管理器时才下载其官方 MSIX；RynthV 本身不使用 MSIX。
- CUDA：download.pytorch.org/whl/cu128，torch 2.10.0+cu128。
- DirectML：pypi.org/simple，torch-directml 0.2.5.dev240914，NumPy 1.26.4。

运行时位于 `%LOCALAPPDATA%\RynthVRuntime`，不修改全局 PATH 或已有 Python 环境。CUDA 与 DirectML 各用独立 venv，安装脚本检查 pip 依赖和矩阵运算。驱动或硬件不可用时仍需要 CPU 回退。安装可选组件时日志显示在 NSIS 详细信息页，失败返回非零退出码，已成功安装的主程序可以保留并重试。

## 本地打包与签名

安装 NSIS 3.x，编译 Rust release binaries，再执行：

```powershell
./packaging/windows/build-nsis.ps1 -PluginDir dist/plugin
```

省略 PluginDir 时不包含 VST3。CI 运行普通 VST3 validator，并执行静默安装、同路径升级、卸载测试（不下载大型可选运行时）。NSIS 不要求 MSIX 的受信任证书；未签名 EXE 可能触发 Windows SmartScreen。若配置 Actions secrets `RYNTHV_SIGN_PFX_BASE64` 和 `RYNTHV_SIGN_PFX_PASSWORD`，正式标签构建使用 Authenticode 签名。旧 MSIX 构建脚本保留作备用，不是默认发行物。

## VST3 乐器（实验性）

Windows x64 原生 VST3 组件通过 Steinberg SDK 3.8.1 构建，SDK 版本由 CI 固定；不分发第三方商业声库。插件安装到当前用户的 `%LOCALAPPDATA%\Programs\Common\VST3\RynthV.vst3`，部分旧宿主需要手动设置扫描路径。更新时关闭宿主，NSIS 暂存完整插件并替换自己管理的旧版本；对于未登记的既有 RynthV 插件，会提示是否替换。

1. 在 RynthV 保存 RVP/SVP 工程，并完成声库配置。
2. 通过安装向导勾选 VST3，再在 DAW 扫描并插入 RynthV 乐器。
3. 在插件中选择工程、可选声库，等待渲染完成。
4. 播放宿主时间线。修改工程后保存并点击 Re-render。插件可打开独立 RynthV 编辑器，也可取消当前后台渲染。同一工程、声库及源的重新渲染保留上一份完整 PCM，切换工程或声库时清除旧缓存。

插件通过当前用户的安装注册表定位 `rynthv-daw-render.exe`，不会执行工程状态提供的任意程序路径。旧 MSIX 执行别名仅用于向后兼容。后台进程进行神经网络推理，实时回调仅播放缓存，不做模型读取、Python 初始化或磁盘访问。插件状态保存工程与声库路径，不嵌入工程文件。缓存是 48 kHz 单声道干声，按宿主采样率插值播放；支持最长 600 秒的时间线。正式导出前必须确认缓存已完成，移动工程文件后需重新选择路径。

当前是工程播放型乐器，而非 MIDI 实时歌唱乐器。尚未提供 DAW 内置完整编辑器、MIDI 歌词输入、宿主 tempo map 双向同步、多声库混音、原工程效果链及齐唱；编辑和变速仍在独立 RynthV 完成。SDK validator 不能替代真实 DAW 兼容测试。

## ARA2

已建立独立、默认关闭的 ARA2 实验构建目标 `RynthV-ARA`。它通过 Celemony ARA SDK 注册真实的 ARA 主工厂、角色绑定、文档控制器和区域播放渲染器，支持无拉伸区域的源时间偏移、移动、裁剪和多采样率播放。文档事务与区域增删通过非实时锁保护；实时回调只尝试读取原音频缓存或明确选择的合成 PCM。原音频缓存上限为每文档 128 MiB，暂只支持单/双声道；未缓存或不支持的源可能静音。

实验版的编辑器和播放实例共享同一文档的渲染任务与缓存。选择一个音频源的区域后打开 RynthV 工程，按该源的 persistent ID 进行替换，其他源保留原始音频缓存。完整文档归档可保存工程、声库与源 ID，恢复时使用宿主提供的 ID 映射，旧版归档标记仍可识别；部分对象归档不包含全局绑定。尚未验证真实宿主的归档、撤销和独立角色生命周期，仍不应在唯一一份工程或生产导出中使用。

实验目标的独立 Actions 工作流固定 ARA SDK 与 VST SDK 版本，检查编译、VST validator 和区域时钟测试；并不等同于 Celemony ARA host 测试。安装向导暂不包含 ARA2 选项，避免向用户分发未经宿主验证的实现。

## 卸载

在 Windows 设置的已安装应用中卸载 RynthV，或运行安装目录下的 Uninstall.exe。先关闭 RynthV 和 DAW。卸载仅移除已登记的 RynthV 程序文件、快捷方式与该安装器管理的 VST3，不递归删除用户选择的主程序目录。保留工程、声库、偏好设置及 Python 运行时。若不再使用安装器管理的运行环境，可手动移除 `%LOCALAPPDATA%\RynthVRuntime`；已有其他 Python 安装不受影响。
