use super::*;
use crate::synthesis::{
    inference::affine::device::{self, Status},
    tuning::{self, Backend},
};

pub(super) fn show(app: &mut App, ui: &mut Ui) {
    let lang = app.preferences.language;
    let config = &mut app.preferences.tuning;
    let active = tuning::active();
    section(
        ui,
        lang.text("合成引擎", "Synthesis engine", "合成エンジン"),
    );
    row(
        ui,
        lang.text("推理后端", "Inference backend", "推論バックエンド"),
        |ui| {
            ComboBox::from_id_salt("inference-backend")
                .selected_text(config.backend.label())
                .show_ui(ui, |ui| {
                    for value in [Backend::Cpu, Backend::Cuda, Backend::DirectMl] {
                        if value != Backend::DirectMl || cfg!(windows) {
                            ui.selectable_value(&mut config.backend, value, value.label());
                        }
                    }
                });
        },
    );
    if config.backend != Backend::Cpu || active.backend != Backend::Cpu {
        row(ui, "Python", |ui| {
            if ui
                .button(lang.text("选择解释器…", "Choose interpreter…", "実行ファイルを選択…"))
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    config.python = path;
                }
            }
            if ui.button(lang.text("自动查找", "Auto-detect", "自動検出")).clicked() {
                config.python.clear();
            }
        });
        if config.python.as_os_str().is_empty() {
            ui.label(lang.text("自动：查找支持所选后端的 Python 环境", "Auto: find a Python environment supporting the selected backend", "自動：選択したバックエンドに対応する Python 環境を検索"));
        } else {
            ui.add(Label::new(config.python.display().to_string()).wrap());
        }
        ui.weak(lang.text("可在 IDLE 中运行 import sys; print(sys.executable)，然后选择该文件。支持同目录的 pythonw.exe。", "In IDLE, run import sys; print(sys.executable), then select that file. pythonw.exe is accepted.", "IDLE で import sys; print(sys.executable) を実行し、そのファイルを選択してください。pythonw.exe にも対応します。"));
        ui.weak(lang.text("需安装 NumPy 和 CUDA 版 PyTorch 或 torch-directml。音质优先模式下，大型全连接层可使用 GPU。",
            "Requires NumPy and CUDA PyTorch or torch-directml. Quality first enables GPU use for large dense layers.",
            "NumPy と CUDA 版 PyTorch または torch-directml が必要です。音質優先時に大規模な全結合層を GPU で処理します。"));
    }
    ui.label(format!(
        "{} · {}",
        lang.text("本次启动", "Current session", "現在の設定"),
        active.backend.label()
    ));
    if active.backend != Backend::Cpu {
        if active.python != config.python {
            if active.python.as_os_str().is_empty() {
                ui.weak(lang.text("当前会话：自动查找", "Current session: auto-detect", "現在のセッション：自動検出"));
            } else {
                ui.add(Label::new(active.python.display().to_string()).wrap());
            }
        }
        let status = device::status();
        match &status {
            Status::Idle => {
                ui.weak(lang.text(
                    "等待首个 GPU 批次",
                    "Waiting for first GPU batch",
                    "GPU 処理待ち",
                ));
            }
            Status::Starting => {
                ui.spinner();
                ui.weak(lang.text("正在检查解释器、Torch 及 GPU 矩阵运算…", "Checking Python, Torch and GPU matrix operations…", "Python・Torch・GPU 行列演算を確認中…"));
            }
            Status::Ready { name, batches } => {
                ui.label(format!(
                    "{} · {} · {} {}",
                    name,
                    lang.text("设备校验通过", "Device verified", "デバイス確認済み"),
                    lang.text(
                        "已完成 GPU 合成批次",
                        "GPU synthesis batches",
                        "GPU 合成バッチ数"
                    ),
                    batches
                ));
            }
            Status::Failed(reason) => {
                ui.add(
                    Label::new(format!(
                        "{} · {}",
                        lang.text("已转回 CPU", "Using CPU", "CPU に切り替えました"),
                        reason
                    ))
                    .wrap(),
                );
            }
        }
        if matches!(status, Status::Idle | Status::Failed(_))
            && ui
                .button(lang.text(
                    "检测 / 重试当前设备",
                    "Check / retry current device",
                    "現在のデバイスを確認・再試行",
                ))
                .clicked()
        {
            device::probe();
        }
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(500));
    }
    ui.collapsing(
        lang.text(
            "分代声源校准",
            "Source tuning by generation",
            "世代別の音源調整",
        ),
        |ui| {
            for (profile, name) in config.profiles.iter_mut().zip(["SV1", "SV2 Compat", "SV2"]) {
                ui.push_id(name, |ui| {
                    ui.strong(name);
                    for (label, value, limit) in [
                        (
                            lang.text("声门形状", "Glottal shape", "声門形状"),
                            &mut profile.shape,
                            0.25,
                        ),
                        (
                            lang.text("清浊音偏移", "Voicing bias", "有声度補正"),
                            &mut profile.voicing,
                            0.2,
                        ),
                        (
                            lang.text("浊音气声 (dB)", "Voiced noise (dB)", "有声部の息成分 (dB)"),
                            &mut profile.noise_db,
                            6.0,
                        ),
                    ] {
                        row(ui, label, |ui| {
                            ui.add(Slider::new(value, -limit..=limit).step_by(0.01));
                        });
                    }
                    if ui
                        .button(lang.text("恢复默认", "Reset", "初期値に戻す"))
                        .clicked()
                    {
                        *profile = Default::default();
                    }
                });
            }
        },
    );
    let resolved = config.resolved();
    if resolved != *config {
        ui.weak(lang.text(
            "启动环境变量优先于界面设置。",
            "Startup environment variables override these settings.",
            "起動時の環境変数が優先されます。",
        ));
    }
    if &resolved != active {
        ui.label(lang.text(
            "重启 RynthV 后应用更改。检测按钮仅检查本次启动的设置。",
            "Restart RynthV to apply changes. Check only tests the current session.",
            "変更は RynthV の再起動後に適用されます。確認は現在のセッション設定を使用します。",
        ));
    }
}
