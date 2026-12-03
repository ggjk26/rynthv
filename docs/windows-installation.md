# Windows 安装及 DAW 集成

## 安装方式

Windows x64（Windows 10 2004 或更新版本）提供两个入口：

- `RynthV-Setup.exe`：内含签名 MSIX 与可选 VST3 组件的安装向导。
- `RynthV-Windows-x64.msix`：只安装编辑器与命令行程序。

Linux 仍保留 TAR.GZ。商业声库与模型不随安装器分发。

安装向导默认不安装额外运行时。可选 Python 3.14、CUDA PyTorch、DirectML、VST3。CUDA 选择项会同时选中 Python 3.14。DirectML 采用单独的 Python 3.12，原因是固定版本的 torch-directml wheel 不兼容 CPython 3.14。两种 GPU 环境可以共存。

下载源：

- Python：python.org 官方 Python Install Manager（固定版本与 SHA256 校验）及其官方运行时目录。
- CUDA：download.pytorch.org/whl/cu128，torch 2.10.0+cu128。
- DirectML：pypi.org/simple，torch-directml 0.2.5.dev240914。

运行时位于 `%LOCALAPPDATA%\RynthVRuntime`，不修改全局 PATH 或现有 Python 安装。CUDA 与 DirectML 使用独立 venv。完成安装后，在 RynthV 渲染设置选择所需后端与自动检测，已有手动 Python 路径优先。驱动、GPU 可用性及实际推理仍须验证；下载成功不表示硬件一定兼容。CUDA 安装可能需要数 GB 网络流量及磁盘空间。

## 签名

MSIX 要求签名和受信任的发布者。PR 预构建使用临时开发证书，附带公钥 `RynthV-Development.cer`，仅用于受控测试。安装器不会自动导入证书、不关闭系统安全策略。仅在核验构建来源和签名后，由测试者按照本机策略选择是否信任开发证书。正式发行使用持久代码签名证书，GitHub Actions 需要配置变量 `RYNTHV_MSIX_PUBLISHER` 和 secrets `RYNTHV_SIGN_PFX_BASE64`、`RYNTHV_SIGN_PFX_PASSWORD`。发布者必须与证书 subject 一致。没有正式证书时拒绝标签发行。

## VST3 乐器（实验性）

Windows x64 原生 VST3 组件通过 Steinberg SDK 3.8.1 构建，SDK 版本由 CI 固定；不分发第三方商业声库。插件安装到当前用户的 `%LOCALAPPDATA%\Programs\Common\VST3\RynthV.vst3`，部分旧宿主需要手动设置扫描路径。更新时关闭宿主并先移除旧插件目录，安装器不会无提示覆盖已存在的插件。

1. 在 RynthV 保存 RVP/SVP 工程，并完成声库配置。
2. 通过安装向导勾选 VST3，再在 DAW 扫描并插入 RynthV 乐器。
3. 在插件中选择工程、可选声库，等待渲染完成。
4. 播放宿主时间线。修改工程后保存并点击 Re-render。

插件通过 MSIX 的 `rynthv-daw-render-bridge.exe` 执行别名调用同包渲染器；若别名被禁用，必须在 Windows 应用执行别名设置启用。后台进程进行神经网络推理，实时回调仅播放缓存，不做模型读取、Python 初始化或磁盘访问。插件状态保存工程与声库路径，不嵌入工程文件。缓存是 48 kHz 单声道干声，按宿主采样率插值播放；支持最长 600 秒的时间线。正式导出前必须确认缓存已完成，移动工程文件后需重新选择路径。

当前是工程播放型乐器，而非 MIDI 实时歌唱乐器。尚未提供 DAW 内置完整编辑器、MIDI 歌词输入、宿主 tempo map 双向同步、多声库混音、原工程效果链及齐唱；编辑和变速仍在独立 RynthV 完成。SDK validator 不能替代真实 DAW 兼容测试。

## ARA2

已建立独立、默认关闭的 ARA2 实验构建目标 `RynthV-ARA`。它通过 Celemony ARA SDK 注册真实的 ARA 主工厂、角色绑定、文档控制器和区域播放渲染器，支持无拉伸区域的源时间偏移、移动、裁剪和多采样率播放。文档事务与区域增删通过非实时锁保护；实时回调只尝试读取原音频缓存或明确选择的合成 PCM。原音频缓存上限为每文档 128 MiB，暂只支持单/双声道；未缓存或不支持的源可能静音。

实验版仅在同一播放实例关联唯一音频源时使用该实例的 RynthV 工程替换区域内容。多个源默认保留已缓存原音频。宿主将编辑器和播放角色分配给不同实例时，替换缓存尚未实现文档级共享。ARA archive 目前只保存版本标记，工程路径仍由 VST3 state 保存，尚不保证宿主工程完整恢复。不得用于唯一一份工程或生产导出。

实验目标的独立 Actions 工作流固定 ARA SDK 与 VST SDK 版本，检查编译、VST validator 和区域时钟测试；并不等同于 Celemony ARA host 测试。安装向导中的 ARA2 选项仍禁用，避免向用户分发未经宿主验证的实现。

## 卸载

Windows 设置可卸载 MSIX 主程序。外置 Python 环境和 VST3 文件不属于 MSIX 生命周期；退出 RynthV 和 DAW 后，若不再使用，可手动删除上述 RynthVRuntime 及 RynthV.vst3 目录。用户工程、已有 Python、外部声库与其他插件不受影响。Python Install Manager 是独立的官方应用，按需从 Windows 设置管理。
