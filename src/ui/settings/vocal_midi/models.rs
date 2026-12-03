use crate::{synthesis::vocal_midi::qwen::{self, Action, Config, MODELS}, ui::settings::UiLanguage};
use eframe::egui::*;
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}, path::PathBuf};

#[derive(Default)]
pub(super) struct Manager {
    job: Option<(Receiver<Result<String,String>>,Arc<AtomicBool>)>,
    message: Option<Result<String,String>>,
}
impl Drop for Manager {
    fn drop(&mut self) { if let Some((_, cancel)) = &self.job { cancel.store(true,Ordering::Relaxed); } }
}
impl Manager {
    pub(super) fn busy(&self) -> bool { self.job.is_some() }
    fn start(&mut self, config: &Config, action: Action, ctx: &Context) {
        let config = config.clone();
        let ctx = ctx.clone();
        let (tx,rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = cancel.clone();
        self.message = None;
        match std::thread::Builder::new().name("qwen-model-manager".into()).spawn(move || {
            let result = qwen::manage(&config,action,&worker);
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => self.job = Some((rx,cancel)),
            Err(e) => self.message = Some(Err(e.to_string())),
        }
    }
    fn poll(&mut self) {
        if let Some((rx,_)) = &self.job {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Disconnected) => Some(Err("Model worker stopped".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result { self.job = None; self.message = Some(result); }
        }
    }
}

pub(super) fn show(manager: &mut Manager, config: &mut Config, lang: UiLanguage, ui: &mut Ui, transcription_busy: bool) {
    let t = |zh: &'static str,en: &'static str,ja: &'static str| lang.text(zh,en,ja);
    manager.poll();
    let busy = manager.busy();
    ui.separator();
    ui.heading(t("模型与运行环境","Models and runtime","モデルと実行環境"));
    ui.add_enabled_ui(!busy && !transcription_busy,|ui| {
        ui.checkbox(&mut config.enabled,t("使用 Qwen 自动识别歌词","Automatically recognize lyrics with Qwen","Qwen で歌詞を自動認識"));
        ui.weak(t("建议使用独立 Python 3.12 环境，预装对应 CPU/CUDA 版 PyTorch。不会修改歌声合成环境。","Use a dedicated Python 3.12 environment with CPU/CUDA PyTorch installed. Keep it separate from synthesis.","合成環境とは別の Python 3.12 環境に CPU/CUDA PyTorch を導入してください。"));
        ui.horizontal(|ui| {
            if ui.button(t("选择 Python…","Choose Python…","Python を選択…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().pick_file() { config.python = path; manager.message = None; }
            }
            if ui.button(t("清除","Clear","クリア")).clicked() { config.python = PathBuf::new(); manager.message = None; }
        });
        ui.label(if config.python.as_os_str().is_empty() { t("未配置 Python","Python not configured","Python 未設定").to_owned() } else { config.python.display().to_string() });
        let python_ok = config.python_path().is_ok();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(python_ok,Button::new(t("检测环境","Check environment","環境を確認"))).clicked() { manager.start(config,Action::Probe,ui.ctx()); }
            if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("安装 Qwen 依赖","Install Qwen dependencies","Qwen 依存関係を導入"))).on_hover_text(t("在所选 Python 环境中执行 pip install qwen-asr==0.0.6","Runs pip install qwen-asr==0.0.6 in the selected environment","選択環境で pip install qwen-asr==0.0.6 を実行")).clicked() { manager.start(config,Action::Install,ui.ctx()); }
        });
        ComboBox::from_id_salt("qwen-device").selected_text(&config.device).show_ui(ui,|ui| {
            for (id,label) in [("auto",t("自动","Auto","自動")),("cuda","CUDA"),("cpu","CPU")] { ui.selectable_value(&mut config.device,id.into(),label); }
        });
        ComboBox::from_id_salt("qwen-language").selected_text(&config.language).show_ui(ui,|ui| {
            for id in ["auto","Chinese","English","Japanese","Korean","Spanish","French","German","Russian","Italian","Portuguese"] { ui.selectable_value(&mut config.language,id.into(),id); }
        });
        ui.separator();
        ui.label(t("模型保存目录（Hugging Face 官方仓库）","Model storage (official Hugging Face repositories)","モデル保存先（公式 Hugging Face リポジトリ）"));
        ui.horizontal(|ui| {
            if ui.button(t("更改目录…","Change folder…","フォルダーを変更…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().pick_folder() { config.root = path; }
            }
            if ui.button(t("默认","Default","既定")).clicked() { config.root = PathBuf::new(); }
        });
        if let Ok(p) = config.model(0) { if let Some(root) = p.parent() { ui.label(root.display().to_string()); } }
        ui.weak(t("模型需要数 GB 磁盘空间；文件存在不代表已通过推理验证。","Models require several GB of disk space. File presence is not an inference test.","数 GB の空き容量が必要です。ファイルの存在は推論の検証を意味しません。"));
        config.asr = config.selected();
        ui.radio_value(&mut config.asr,0,"Qwen3-ASR-1.7B");
        ui.radio_value(&mut config.asr,1,"Qwen3-ASR-0.6B");
        if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("一键下载所选 ASR + 对齐器","Download selected ASR + aligner","ASR とアライナーを一括取得"))).clicked() { manager.start(config,Action::DownloadPair,ui.ctx()); }
        for (i,name) in MODELS.iter().enumerate() {
            ui.group(|ui| {
                ui.strong(*name);
                let path = config.model(i);
                let present = path.as_ref().is_ok_and(|p| qwen::model_files_present(p));
                ui.label(if present { t("模型文件存在","Model files present","モデルファイルあり") } else { t("未下载 / 不完整","Missing / incomplete","未取得・不完全") });
                if let Ok(path) = &path { ui.weak(path.display().to_string()); }
                ui.hyperlink_to(t("官方模型说明","Official model card","公式モデル情報"),format!("https://huggingface.co/Qwen/{name}"));
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("下载 / 修复","Download / repair","取得・修復"))).clicked() { manager.start(config,Action::Download(i),ui.ctx()); }
                    if ui.button(t("选择已有模型…","Use existing model…","既存モデルを選択…")).clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() { config.overrides[i] = path; }
                    }
                    if ui.button(t("默认路径","Default path","既定パス")).clicked() { config.overrides[i] = PathBuf::new(); }
                });
            });
        }
    });
    if let Some((_,cancel)) = &manager.job {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(t("模型任务执行中…","Model task running…","モデル処理中…"));
            if ui.button(t("取消","Cancel","キャンセル")).clicked() { cancel.store(true,Ordering::Relaxed); }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    if let Some(result) = &manager.message {
        match result {
            Ok(message) => { ui.label(message); },
            Err(error) => { ui.colored_label(Color32::LIGHT_RED,error); },
        }
    }
}
