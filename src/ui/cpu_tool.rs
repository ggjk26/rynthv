use crate::{app::App, synthesis::cpu, ui::theme::*};
use eframe::egui::*;
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

#[derive(Default)]
pub struct Tool {
    pub open: bool,
    pending: Option<Receiver<cpu::Benchmark>>,
    report: Option<cpu::Benchmark>,
    result: Option<Result<(), String>>,
}

pub fn show(app: &mut App, ctx: &Context) {
    let tool = &mut app.cpu_tool;
    if let Some(receiver) = &tool.pending {
        match receiver.try_recv() {
            Ok(report) => {
                tool.result = Some(cpu::save(&report.profile));
                tool.report = Some(report);
                tool.pending = None;
            }
            Err(TryRecvError::Disconnected) => {
                tool.pending = None;
                tool.result = Some(Err("CPU benchmark stopped unexpectedly".into()));
            }
            Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }
    if !tool.open {
        return;
    }
    let lang = app.preferences.language;
    Window::new(lang.text(
        "人工神经网络性能调整工具",
        "Neural network performance tuning",
        "ニューラルネットワークの性能調整",
    ))
    .open(&mut tool.open)
    .default_width(390.0)
    .frame(Frame::new().fill(PANEL).inner_margin(14.0).corner_radius(6))
    .show(ctx, |ui| {
        let (icon, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        crate::ui::icons::Icon::Cpu.paint(ui, icon, GREEN);
        if ui
            .add_enabled(
                tool.pending.is_none(),
                Button::new(lang.text("测算并应用", "Benchmark and apply", "測定して適用")),
            )
            .clicked()
        {
            let (sender, receiver) = mpsc::sync_channel(1);
            let repaint = ctx.clone();
            match std::thread::Builder::new()
                .name("cpu-performance-benchmark".into())
                .spawn(move || {
                    let _ = sender.send(cpu::benchmark());
                    repaint.request_repaint();
                }) {
                Ok(_) => {
                    tool.pending = Some(receiver);
                    tool.result = None;
                }
                Err(error) => tool.result = Some(Err(error.to_string())),
            }
        }
        if tool.pending.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(lang.text(
                    "正在测算 CPU 吞吐",
                    "Measuring CPU throughput",
                    "CPU スループットを測定中",
                ));
            });
        }
        if let Some(profile) = cpu::profile() {
            ui.label(format!(
                "{}  {}",
                lang.text("推理线程", "Inference threads", "推論スレッド"),
                profile.threads
            ));
            ui.label(format!(
                "{}  {}",
                lang.text("性能逻辑核", "Performance logical CPUs", "高性能論理コア"),
                profile.performance_cpus()
            ));
            ui.label(if profile.fixed14 {
                "AVX2 i8 × i16 (14-bit)"
            } else {
                "Float"
            });
        }
        if let Some(report) = &tool.report {
            ui.monospace(format!("FP   {:.2} GMAC/s", report.precise_macs / 1e9));
            if let Some(fixed) = report.fixed_macs {
                ui.monospace(format!("I14  {:.2} GMAC/s", fixed / 1e9));
            }
            if !report.cores.is_empty() {
                ui.collapsing(
                    lang.text(
                        "各逻辑核吞吐",
                        "Throughput by logical CPU",
                        "論理コア別スループット",
                    ),
                    |ui| {
                        ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                            for &(index, score) in &report.cores {
                                ui.monospace(format!("CPU {index:02}   {:.2} GMAC/s", score / 1e9));
                            }
                        });
                    },
                );
            }
        }
        if let Some(result) = &tool.result {
            match result {
                Ok(()) => {
                    ui.weak(lang.text("配置已保存", "Profile saved", "設定を保存しました"));
                }
                Err(error) => {
                    ui.colored_label(Color32::LIGHT_RED, error);
                }
            }
        }
    });
}
