use crate::{synthesis::vocal_midi::qwen::{self, Action, Config, MODELS}, ui::settings::UiLanguage};
use eframe::egui::*;
use std::{sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}, path::PathBuf};

#[derive(Default)]
pub(super) struct Manager {
    job: Option<(Receiver<Result<String,String>>,Arc<AtomicBool>)>,
    message: Option<Result<String,String>>,
    progress:qwen::ProgressSink,
    page:ModelPage,
    adopt:Option<Action>,
}
#[derive(Clone,Copy,Default,PartialEq,Eq)]
enum ModelPage{#[default] Library,Runtime,Advanced}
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
        self.adopt=match action{
            Action::DownloadManaged(_)|Action::DownloadPair|Action::DownloadDemucsManaged|Action::DownloadRmvpeManaged=>Some(action),
            _=>None,
        };
        self.progress=qwen::ProgressSink::default();
        let progress=self.progress.clone();
        match std::thread::Builder::new().name("qwen-model-manager".into()).spawn(move || {
            let result=qwen::with_progress(progress,||qwen::manage(&config,action,&worker));
            let _ = tx.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => self.job = Some((rx,cancel)),
            Err(e) => {self.adopt=None;self.message = Some(Err(e.to_string()));},
        }
    }
    pub(super) fn poll(&mut self,config:&mut Config) {
        if let Some((rx,_)) = &self.job {
            let result = match rx.try_recv() {
                Ok(r) => Some(r),
                Err(TryRecvError::Disconnected) => Some(Err("Model worker stopped".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.job=None;
                let adopt=self.adopt.take();
                if result.is_ok(){
                    // Switch away from an external override only after
                    // the user-requested managed download succeeded.
                    match adopt{
                        Some(Action::DownloadManaged(i))=>config.overrides[i]=PathBuf::new(),
                        Some(Action::DownloadPair)=>{let selected=config.selected();config.overrides[selected]=PathBuf::new();if !config.uses_tifa(){config.overrides[2]=PathBuf::new();}},
                        Some(Action::DownloadDemucsManaged)=>config.demucs_cache=PathBuf::new(),
                        Some(Action::DownloadRmvpeManaged)=>config.rmvpe_model=PathBuf::new(),
                        _=>{}
                    }
                }
                self.message=Some(result);
            }
        }
    }
}

pub(super) fn show(manager: &mut Manager, config: &mut Config, lang: UiLanguage, ui: &mut Ui, transcription_busy: bool) {
    let t = |zh: &'static str,en: &'static str,ja: &'static str| lang.text(zh,en,ja);
    manager.poll(config);
    let busy = manager.busy();
    ui.separator();
    ui.heading(t("人声转 MIDI · 配置中心","Vocal to MIDI · Setup","歌声 MIDI 変換・設定"));
    ui.add_enabled_ui(!busy && !transcription_busy,|ui| {
        ui.horizontal_wrapped(|ui|{
            ui.selectable_value(&mut manager.page,ModelPage::Library,t("模型管理","Model library","モデル管理"));
            ui.selectable_value(&mut manager.page,ModelPage::Runtime,t("运行环境","Runtime","実行環境"));
            ui.selectable_value(&mut manager.page,ModelPage::Advanced,t("提取与高级设置","Extraction & advanced","抽出・詳細"));
        });
        ui.separator();
        match manager.page{
            ModelPage::Library=>{
        let python_ok=!config.downloader_python_paths().is_empty();
        ui.group(|ui|{
            ui.strong(t("下载保存位置","Download location","ダウンロード保存先"));
            ui.horizontal_wrapped(|ui|{
                if ui.selectable_label(config.root.as_os_str().is_empty(),t("默认：程序目录 / models","Default: application / models","既定：アプリ / models")).clicked(){config.root=PathBuf::new();}
                if ui.selectable_label(!config.root.as_os_str().is_empty(),t("自定义目录…","Custom directory…","任意のフォルダー…")).clicked(){
                    if let Some(path)=rfd::FileDialog::new().pick_folder(){config.root=path;}
                }
            });
            if let Ok(root)=config.model_root(){ui.monospace(root.display().to_string());}
            ui.checkbox(&mut config.auto_download,t("转换时自动下载缺失模型","Download missing models during conversion","変換時に不足モデルを取得"));
            ui.weak(t("所有“下载到保存目录”操作均使用此位置；可自由切换。下载成功后才切换对应模型来源。","All Download to storage actions use this location. The model source switches only after success.","保存先への取得はすべてこの位置を使用。成功後にモデルの参照先を切り替えます。"));
        });
        ui.group(|ui|{
            ui.strong(t("复用已有模型（只读）","Reuse existing models (read-only)","既存モデルを再利用（読み取り専用）"));
            ui.horizontal_wrapped(|ui|{
                if ui.button(t("选择 Vocal2Midi / 模型总目录…","Select Vocal2Midi / model root…","Vocal2Midi・モデルルートを選択…")).clicked(){
                    if let Some(path)=rfd::FileDialog::new().pick_folder(){config.shared_models=path;}
                }
                if ui.button(t("清除","Clear","クリア")).clicked(){config.shared_models=PathBuf::new();}
            });
            if !config.shared_models.as_os_str().is_empty(){ui.monospace(config.shared_models.display().to_string());}
            ui.weak(t("支持原版 Qwen safetensors、HF 缓存及 RMVPE ONNX。转换版 Qwen 请选择下方独立 ASR 后端。","Reuse original Qwen safetensors, HF caches and RMVPE ONNX. For converted Qwen select the separate ASR backend below.","元の Qwen safetensors・HF キャッシュ・RMVPE ONNX を再利用。変換版 Qwen は下の ASR を選択。"));
            if ui.add_enabled(python_ok,Button::new(t("检查并准备已启用模型","Check and prepare enabled models","有効モデルを確認・準備"))).clicked(){manager.start(config,Action::PrepareEnabled,ui.ctx());}
        });
        ui.separator();
        ui.group(|ui|{
            ui.strong(t("歌词识别后端","Lyric recognition backend","歌詞認識バックエンド"));
            ui.radio_value(&mut config.converted_asr,false,t("原版 Qwen（PyTorch / CUDA）","Original Qwen (PyTorch / CUDA)","元の Qwen（PyTorch / CUDA）"));
            if ui.radio_value(&mut config.converted_asr,true,t("Vocal2Midi 转换版 Qwen（ONNX / GGUF）","Vocal2Midi converted Qwen (ONNX / GGUF)","Vocal2Midi 変換版 Qwen（ONNX / GGUF）")).changed()&&config.converted_asr{
                config.enabled=true;config.aligner="qwen".into();config.sliced_reference=false;
            }
            if config.converted_asr{
                ui.weak(t("ASR 在独立 Vocal2Midi 环境执行，时间对齐仍使用原版 Qwen3-ForcedAligner。必须显式指定歌词语言；不会执行 TiFA。仅选择自己信任的本地程序目录。","ASR runs in the separate Vocal2Midi environment; timing uses original Qwen3-ForcedAligner. Select an explicit lyric language. TiFA is not used. Select only a trusted local installation.","ASR は独立した Vocal2Midi 環境、時刻は元の Qwen3-ForcedAligner。言語を明示してください。TiFA は使用しません。信頼するローカル環境のみ指定。"));
                for (label,path,folder) in [
                    (t("Vocal2Midi 程序目录…","Vocal2Midi installation…","Vocal2Midi プログラム…"),&mut config.converted_root,true),
                    (t("转换版 ASR 模型目录…","Converted ASR model folder…","変換版 ASR モデル…"),&mut config.converted_model,true),
                    (t("Vocal2Midi Python…","Vocal2Midi Python…","Vocal2Midi Python…"),&mut config.converted_python,false),
                ]{
                    ui.horizontal_wrapped(|ui|{
                        if ui.button(label).clicked(){
                            let pick=if folder{rfd::FileDialog::new().pick_folder()}else{rfd::FileDialog::new().pick_file()};
                            if let Some(p)=pick{*path=p;}
                        }
                        if ui.button(t("自动查找","Auto locate","自動検索")).clicked(){*path=PathBuf::new();}
                    });
                    if !path.as_os_str().is_empty(){ui.weak(path.display().to_string());}
                }
                ComboBox::from_id_salt("converted-asr-device").selected_text(&config.converted_device).show_ui(ui,|ui|{
                    ui.selectable_value(&mut config.converted_device,"cpu".into(),"CPU");
                    ui.selectable_value(&mut config.converted_device,"dml".into(),"DirectML");
                });
                match config.converted_status(){
                    Ok(())=>{ui.colored_label(Color32::LIGHT_GREEN,t("已找到转换版运行时和模型（尚未推理验证）","Converted runtime and model found (not inference-tested)","変換版ランタイム・モデルを検出（推論未検証）"));},
                    Err(e)=>{ui.colored_label(Color32::YELLOW,e);},
                }
                for path in [config.converted_root_path(),config.converted_asr_path(),config.converted_python_path()].into_iter().flatten(){ui.weak(path.display().to_string());}
                if !config.converted_language_ready(){ui.colored_label(Color32::YELLOW,t("请在提取与高级设置中指定歌词语言。","Set a lyric language under Extraction & advanced.","抽出・詳細で歌詞言語を指定してください。"));}
            }
        });
        config.asr = config.selected();
        ui.radio_value(&mut config.asr,0,"Qwen3-ASR-1.7B");
        ui.radio_value(&mut config.asr,1,"Qwen3-ASR-0.6B");
        let download_label=if config.converted_asr{t("下载原版 ForcedAligner","Download original ForcedAligner","元の ForcedAligner を取得")}else if config.uses_tifa(){t("下载所选 ASR（TiFA 使用本地模型）","Download selected ASR (local TiFA model)","ASR を取得（TiFA はローカル）")}else{t("一键下载所选 ASR + 对齐器","Download selected ASR + aligner","ASR とアライナーを一括取得")};
        if ui.add_enabled(python_ok && !manager.busy(),Button::new(download_label)).clicked() { manager.start(config,if config.converted_asr{Action::DownloadManaged(2)}else{Action::DownloadPair},ui.ctx()); }
        for (i,name) in MODELS.iter().enumerate() {
            
            ui.group(|ui| {
                ui.strong(*name);
                if config.converted_asr&&i!=2{ui.weak(t("可选：当前转换版后端不需要此原版 ASR。","Optional: not required by the converted backend.","任意：変換版バックエンドでは不要。"));}
                let path = config.model(i);
                let present = path.as_ref().is_ok_and(|p| qwen::model_files_present(p));
                if present {ui.colored_label(Color32::LIGHT_GREEN,t("已发现原版权重","Original weights found","元の重みを検出"));}else{ui.colored_label(Color32::YELLOW,t("需要检查路径或格式","Check model path or format","パス・形式を確認"));}
                if !present{if let Ok(path)=&path{ui.weak(qwen::model_status(path));}}
                if let Ok(path) = &path { ui.weak(path.display().to_string()); }
                ui.hyperlink_to(t("官方模型说明","Official model card","公式モデル情報"),format!("https://huggingface.co/Qwen/{name}"));
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("下载到保存目录","Download to storage","保存先へ取得"))).clicked() { manager.start(config,Action::DownloadManaged(i),ui.ctx()); }
                    if ui.button(t("选择已有模型…","Use existing model…","既存モデルを選択…")).clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() { config.overrides[i] = path; }
                    }
                    if ui.button(t("默认路径","Default path","既定パス")).clicked() { config.overrides[i] = PathBuf::new(); }
                });
            });
        }
        ui.group(|ui| {
            ui.strong("Demucs 4.1.0");
            ui.checkbox(&mut config.separation,t("启用人声分离","Separate vocals","ボーカル分離"));
            ui.hyperlink_to(t("官方版本","Official release","公式リリース"),"https://pypi.org/project/demucs/4.1.0/");
            ComboBox::from_id_salt("demucs-model").selected_text(config.demucs_name()).show_ui(ui,|ui| {
                ui.selectable_value(&mut config.demucs_model,"htdemucs".into(),"HTDemucs");
                ui.selectable_value(&mut config.demucs_model,"htdemucs_ft".into(),"HTDemucs-ft");
            });
            if let Ok(path) = config.demucs_path() { ui.weak(path.display().to_string()); }
            ui.label(if config.demucs_present() { t("缓存模型存在","Cached model present","キャッシュあり") } else { t("未下载","Not downloaded","未取得") });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("安装 4.1.0","Install 4.1.0","4.1.0 を導入"))).clicked() { manager.start(config,Action::InstallDemucs,ui.ctx()); }
                if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("下载到保存目录","Download to storage","保存先へ取得"))).clicked() { manager.start(config,Action::DownloadDemucsManaged,ui.ctx()); }
                if ui.button(t("使用已有缓存…","Use existing cache…","既存キャッシュ…")).clicked() {
                    if let Some(p)=rfd::FileDialog::new().pick_folder() { config.demucs_cache=p; }
                }
                if ui.button(t("默认路径","Default path","既定パス")).clicked() { config.demucs_cache=PathBuf::new(); }
            });
        });
        ui.group(|ui| {
            ui.strong("RMVPE (ONNX)");
            ui.checkbox(&mut config.rmvpe,t("使用神经网络音高检测","Use neural pitch estimation","ニューラル音高検出"));
            ui.hyperlink_to("rmvpe-onnx 0.2.3","https://pypi.org/project/rmvpe-onnx/0.2.3/");
            ComboBox::from_id_salt("rmvpe-device").selected_text(&config.rmvpe_device).show_ui(ui,|ui| {
                for (id,label) in [("cpu","CPU"),("cuda","CUDA"),("dml","DirectML"),("auto",t("自动","Auto","自動"))] {
                    ui.selectable_value(&mut config.rmvpe_device,id.into(),label);
                }
            });
            ui.weak(t("CUDA / DirectML 需另行安装兼容的 ONNX Runtime 运行时。","CUDA / DirectML require a compatible ONNX Runtime variant.","CUDA / DirectML には対応する ONNX Runtime が必要です。"));
            ui.add(Slider::new(&mut config.rmvpe_threshold,0.01..=0.99).step_by(0.01).text(t("清浊音阈值","Voicing threshold","有声しきい値")));
            if let Ok(path)=config.rmvpe_path() { ui.weak(path.display().to_string()); }
            ui.label(if config.rmvpe_present() { t("模型文件存在","Model file present","モデルあり") } else { t("未下载","Not downloaded","未取得") });
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("安装依赖","Install dependencies","依存関係を導入"))).clicked() { manager.start(config,Action::InstallRmvpe,ui.ctx()); }
                if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("下载到保存目录","Download to storage","保存先へ取得"))).clicked() { manager.start(config,Action::DownloadRmvpeManaged,ui.ctx()); }
                if ui.button(t("选择 ONNX…","Select ONNX…","ONNX を選択…")).clicked() {
                    if let Some(p)=rfd::FileDialog::new().add_filter("ONNX",&["onnx"]).pick_file() { config.rmvpe_model=p; }
                }
                if ui.button(t("默认路径","Default path","既定パス")).clicked() { config.rmvpe_model=PathBuf::new(); }
            });
        });

            },
            ModelPage::Runtime=>{
        ui.weak(t("建议使用独立 Python 3.12 环境（软件目录 runtime/cuda312），预装对应 CPU/CUDA 版 PyTorch。模型下载独立使用 Python 3.10–3.14，优先内置 3.14；不会修改推理环境。","Use dedicated Python 3.12 (runtime/cuda312) with CPU/CUDA PyTorch. Model downloads use Python 3.10–3.14 independently, preferring bundled 3.14.","専用 Python 3.12 環境（Setup: cuda312）に CPU/CUDA PyTorch を導入してください。モデル取得は独立した Python 3.10–3.14（同梱 3.14 優先）を使用します。"));
        ui.horizontal(|ui| {
            if ui.button(t("选择 Python…","Choose Python…","Python を選択…")).clicked() {
                if let Some(path) = rfd::FileDialog::new().pick_file() { config.python = path; manager.message = None; }
            }
            if ui.button(t("清除","Clear","クリア")).clicked() { config.python = PathBuf::new(); manager.message = None; }
        });
        ui.weak(t("模型下载环境独立于下方推理环境。","Model downloader is independent of the inference environment below.","モデル取得環境は下の推論環境から独立しています。"));
        ui.label(if config.python.as_os_str().is_empty() { t("自动发现 Python（开始任务时检查兼容性）","Auto-discover Python (check compatibility on job start)","Python 自動検出（ジョブ開始時に互換性を確認）").to_owned() } else { config.python.display().to_string() });
        if config.python.as_os_str().is_empty() {
            ui.collapsing(t("发现的 Python 环境","Discovered Python environments","検出した Python 環境"), |ui| {
                for path in config.discovered_python_paths() { ui.weak(path.display().to_string()); }
            });
        }
        let python_ok = config.python_path().is_ok();
        ui.horizontal_wrapped(|ui| {
            if ui.add_enabled(python_ok,Button::new(t("检测环境","Check environment","環境を確認"))).clicked() { manager.start(config,Action::Probe,ui.ctx()); }
            if ui.add_enabled(!config.downloader_python_paths().is_empty()&&!manager.busy(),Button::new(t("安装模型下载组件","Install model downloader","モデル取得機能を導入"))).clicked(){manager.start(config,Action::InstallDownloader,ui.ctx());}
            if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("安装 Qwen 依赖","Install Qwen dependencies","Qwen 依存関係を導入"))).on_hover_text(t("在所选 Python 环境中执行 pip install qwen-asr==0.0.6","Runs pip install qwen-asr==0.0.6 in the selected environment","選択環境で pip install qwen-asr==0.0.6 を実行")).clicked() { manager.start(config,Action::Install,ui.ctx()); }
        });
        ComboBox::from_id_salt("qwen-device").selected_text(&config.device).show_ui(ui,|ui| {
            for (id,label) in [("auto",t("自动","Auto","自動")),("cuda","CUDA"),("cpu","CPU")] { ui.selectable_value(&mut config.device,id.into(),label); }
        });
        ui.horizontal_wrapped(|ui|{
            if ui.checkbox(&mut config.reuse_models,t("跨任务复用已加载模型","Reuse loaded models across jobs","ジョブ間でモデルを再利用")).changed()&&!config.reuse_models{
                manager.start(config,Action::ReleaseResident,ui.ctx());
            }
            if ui.add_enabled(!manager.busy(),Button::new(t("释放模型内存","Release model memory","モデルメモリを解放"))).clicked(){
                manager.start(config,Action::ReleaseResident,ui.ctx());
            }
        });
        ui.add_enabled_ui(config.reuse_models,|ui|{
            config.reuse_idle_seconds=config.reuse_idle_seconds.clamp(30,600);
            ui.add(Slider::new(&mut config.reuse_idle_seconds,30..=600).suffix(" s").text(t("模型空闲保留时间","Model idle retention","モデルの待機保持時間")));
        });
        ui.weak(t("Qwen / Demucs 各保留一个模型；GPU 推理后尝试转存至 RAM。相同输入复用最近一次分离与歌词结果（最多 384 + 4 MiB）。释放模型内存同时清除结果缓存。","Keep one model bundle per backend and park GPU weights in RAM when safe. Identical inputs reuse the latest stem and lyrics (up to 384 + 4 MiB). Release also clears result caches.","各バックエンドのモデルを1つ保持し、可能な場合は RAM に退避。同一入力では直近の分離・歌詞結果を再利用（最大384 + 4 MiB）。解放で結果キャッシュも消去。"));
        if ui.add_enabled(python_ok && !manager.busy(),Button::new(t("检测分离及音高环境","Check separation and pitch environment","分離・音高環境の確認"))).clicked() { manager.start(config,Action::ProbeExtra,ui.ctx()); }
        ui.weak(t("ROSVOT 暂停开发；当前专注 Qwen + RMVPE。","ROSVOT paused; focus on Qwen + RMVPE.","ROSVOT は休止中。Qwen + RMVPE を優先。"));

            },
            ModelPage::Advanced=>{
        if ui.button(t("精度优先：Qwen 1.7B + RMVPE","Accuracy preset: Qwen 1.7B + RMVPE","精度優先：Qwen 1.7B + RMVPE")).clicked(){
            config.enabled=true;config.asr=0;config.rmvpe=true;config.rosvot=false;
            config.rmvpe_threshold=0.03;config.slice_mode="smart".into();
        }
        if ui.button(t("已分离 / 带混音人声：Qwen + RMVPE","Mixed vocal stem preset: Qwen + RMVPE","分離済み・ミックス歌声：Qwen + RMVPE")).clicked(){
            config.enabled=true;config.asr=0;config.rmvpe=true;config.rosvot=false;
            config.separation=false;config.mixed_vocals=true;config.center_strength=0.65;config.rmvpe_threshold=0.03;config.slice_mode="smart".into();
        }
        ComboBox::from_id_salt("qwen-language").selected_text(&config.language).show_ui(ui,|ui| {
            for id in ["auto","Chinese","Cantonese","English","Japanese","Korean","Spanish","French","German","Russian","Italian","Portuguese"] { ui.selectable_value(&mut config.language,id.into(),id); }
        });
        ui.checkbox(&mut config.enabled,t("使用 Qwen 自动识别歌词","Automatically recognize lyrics with Qwen","Qwen で歌詞を自動認識"));
        ui.group(|ui|{
            ui.strong(t("对齐后端（二选一）","Alignment backend (exclusive)","アラインメント（排他選択）"));
            if config.converted_asr{config.aligner="qwen".into();}
            ui.radio_value(&mut config.aligner,"qwen".into(),"Qwen3-ForcedAligner-0.6B");
            if ui.add_enabled(!config.converted_asr,RadioButton::new(config.aligner=="tifa","TiFA ONNX")).clicked(){config.aligner="tifa".into();}
            ui.weak(t("Qwen ASR 仍负责歌词识别；仅运行所选对齐器。","Qwen ASR recognizes lyrics; only the selected aligner runs.","Qwen ASR で歌詞認識し、選択したアライナーのみ実行。"));
        });
        if config.uses_tifa(){ui.group(|ui|{
            ui.strong("TiFA ONNX");
            ui.hyperlink_to("Vocal2Midi","https://github.com/Xiantaidu/Vocal2Midi");
            ui.weak(t("选择已安装依赖的可信本地 Vocal2Midi 源码与完整 TiFA 模型包；独立 Python 环境。仅中英日，必须切片。","Use a trusted local Vocal2Midi checkout with dependencies and complete TiFA model bundle in a separate Python environment. Chinese/English/Japanese; slicing required.","信頼できるローカル Vocal2Midi と完全な TiFA モデル、独立 Python 環境を指定。中英日・分割必須。"));
            for (label,path,folder) in [(t("TiFA Python…","TiFA Python…","TiFA Python…"),&mut config.tifa_python,false),(t("Vocal2Midi 源码…","Vocal2Midi checkout…","Vocal2Midi ソース…"),&mut config.tifa_root,true),(t("TiFA 模型目录…","TiFA model folder…","TiFA モデル…"),&mut config.tifa_model,true)]{
                if ui.button(label).clicked(){let pick=if folder{rfd::FileDialog::new().pick_folder()}else{rfd::FileDialog::new().pick_file()};if let Some(p)=pick{*path=p;}}
                ui.weak(path.display().to_string());
            }
            ComboBox::from_id_salt("tifa-device").selected_text(&config.tifa_device).show_ui(ui,|ui|{for (id,label) in [("cpu","CPU"),("cuda","CUDA"),("dml","DirectML")]{ui.selectable_value(&mut config.tifa_device,id.into(),label);}});
            if ui.add_enabled(config.tifa_present(),Button::new(t("检测 TiFA 环境","Check TiFA environment","TiFA 環境確認"))).clicked(){manager.start(config,Action::TifaProbe,ui.ctx());}
        });}
        ui.group(|ui|{
            ui.strong(t("ASR 智能音频切片","ASR phrase slicing","ASR 音声分割"));
            ui.add_enabled_ui(config.enabled,|ui|{
                let label=match config.slice_mode.as_str(){"smart"=>t("智能（RMVPE / 能量）","Smart (RMVPE / energy)","スマート（RMVPE / エネルギー）"),"energy"=>t("能量切片","Energy slicing","エネルギー分割"),_=>t("关闭（模型默认）","Off (model default)","無効（モデル既定）")};
                ComboBox::from_id_salt("asr-slice-mode").selected_text(label).show_ui(ui,|ui|{
                    for (id,label) in [("off",t("关闭（模型默认）","Off (model default)","無効（モデル既定）")),("energy",t("能量切片","Energy slicing","エネルギー分割")),("smart",t("智能（RMVPE / 能量）","Smart (RMVPE / energy)","スマート（RMVPE / エネルギー）"))]{
                        ui.selectable_value(&mut config.slice_mode,id.into(),label);
                    }
                });
                config.slice_min=config.slice_min.clamp(2,30);
                config.slice_max=config.slice_max.clamp(config.slice_min,30);
                ui.add_enabled_ui(config.slice_mode!="off",|ui|{
                    ui.add(Slider::new(&mut config.slice_min,2..=30).suffix(" s").text(t("目标最短片段","Target minimum slice","目標最短区間")));
                    config.slice_max=config.slice_max.max(config.slice_min);
                    ui.add(Slider::new(&mut config.slice_max,config.slice_min..=30).suffix(" s").text(t("最大片段","Maximum core slice","最大コア区間")));
                    config.asr_batch_size=config.asr_batch_size.clamp(1,4);
                    ui.add_enabled(!config.uses_tifa(),Slider::new(&mut config.asr_batch_size,1..=4).text(t("ASR 批量推理上限","ASR maximum batch","ASR 最大バッチ")));
                    ui.weak(t("CUDA 显存不足时自动缩小批次；CPU 与未切片模式保持单条。1 为原有逐片行为。","CUDA allocation failures reduce batch size; CPU and unsliced mode use one item. 1 preserves single-slice behavior.","CUDA メモリ不足時はバッチ縮小。CPU・非分割時は1件。1は従来の逐次処理。"));
                });
                ui.weak(t("智能模式复用 RMVPE 有声掩码；关闭 RMVPE 时回退到能量切片。保留绝对时间轴、短片段和 250 ms 边界上下文。","Smart mode reuses the RMVPE voiced mask, falling back to energy without RMVPE. Preserves absolute time, short slices and 250 ms edge context.","スマート分割は RMVPE の有声マスクを再利用し、無効時はエネルギー分割。絶対時刻・短区間・250 ms の文脈を保持。"));
                ui.add_enabled(!config.uses_tifa()&&!config.converted_asr&&(config.slice_mode!="off"||config.vocaloid_profile),Checkbox::new(&mut config.sliced_reference,t("已知中日英歌词：ASR 匹配后分片强制对齐（实验性）","Known Mandarin/Japanese/English lyrics: match ASR then align slices (experimental)","既知の中日英歌詞：ASR 照合後に区間アラインメント（実験的）")));
                ui.weak(t("仅英语且启用切片时生效；需完整 ASR 与对齐器模型，匹配不明确则停止。","English and slicing only; requires ASR and aligner models. Ambiguous reference matching stops.","英語・分割有効時のみ。ASR とアライナーが必要。曖昧な照合は中止。"));
            });
        });
        ui.group(|ui|{
            ui.strong(t("残留混音处理","Residual mix conditioning","残留ミックス処理"));
            ui.checkbox(&mut config.mixed_vocals,t("启用中央人声增强与音高候选校正","Center focus and pitch candidate correction","中央歌声強調と音高候補補正"));
            ui.add_enabled_ui(config.mixed_vocals,|ui|{
                ui.add(Slider::new(&mut config.center_strength,0.0..=1.0).step_by(0.05).text(t("增强强度","Focus strength","強調強度")));
                ui.weak(t("适用于 KIM Vocals 2 等已分离素材；不会消除所有中央和声。0 仅关闭频谱增强，仍保留 RMVPE 抗干扰处理。","For separated stems such as KIM Vocals 2; centered harmonies may remain. Zero disables spectral focus but retains RMVPE ambiguity handling.","KIM Vocals 2 等の分離済み音声向け。中央のハモリは残ることがあります。0 はスペクトル強調のみ無効。"));
            });
        });

            },
        }
    });
    if let Some((_,cancel)) = &manager.job {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(t("模型任务执行中…","Model task running…","モデル処理中…"));
            if ui.button(t("取消","Cancel","キャンセル")).clicked() { cancel.store(true,Ordering::Relaxed); }
        });
        show_progress(ui,&manager.progress);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
    }
    if let Some(result) = &manager.message {
        match result {
            Ok(message) => { ui.label(message); },
            Err(error) => { ui.colored_label(Color32::LIGHT_RED,error); },
        }
    }
}

pub(super) fn show_metrics(ui:&mut Ui,sink:&qwen::ProgressSink,lang:UiLanguage){
    let t=|zh:&'static str,en:&'static str,ja:&'static str|lang.text(zh,en,ja);
    let Some(state)=sink.lock().ok().map(|s|s.clone())else{return;};
    if state.metrics.is_empty(){return;}
    ui.collapsing(t("转换性能统计","Conversion performance","変換性能統計"),|ui|{
        let eligible=state.metrics.iter().filter(|m|m.success&&m.cache_hit.is_some()).count();
        let hits=state.metrics.iter().filter(|m|m.success&&m.cache_hit==Some(true)).count();
        ui.label(format!("{}: {:.2} s | {}: {}/{}",t("总耗时","Total time","総時間"),state.elapsed_seconds,t("本任务缓存命中","Job cache hits","キャッシュ命中"),hits,eligible));
        for m in &state.metrics{
            ui.horizontal_wrapped(|ui|{
                ui.label(format!("{} · {:.2} s",m.stage,m.seconds));
                if !m.success{ui.colored_label(Color32::LIGHT_RED,t("失败","Failed","失敗"));}
                else if m.cache_hit==Some(true){ui.strong(t("缓存","Cache hit","キャッシュ"));}
                if !m.memory.is_empty(){ui.weak(&m.memory);}
            });
        }
        ui.weak(t("RAM 为 worker 采样 RSS；CUDA 为 PyTorch 分配器峰值，不是整卡显存。","RAM is sampled worker RSS; CUDA is PyTorch allocator peak, not total GPU VRAM.","RAM はワーカーの RSS、CUDA は PyTorch アロケータのピーク（GPU 全体ではない）。"));
    });
}
pub(super) fn show_progress(ui:&mut Ui,sink:&qwen::ProgressSink){
    let state=sink.lock().ok().map(|s|s.clone());
    if let Some(state)=state.filter(|s|!s.stage.is_empty()){
        ui.label(state.stage);
        if !state.detail.is_empty(){ui.weak(state.detail);}
    }
}
