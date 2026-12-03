#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod editor;
mod ui;

use rynthv::{midi, model, storage, synthesis};

fn main() -> eframe::Result {
    use ui::settings::{GraphicsBackend, Preferences};

    // Parsing occurs before eframe creates the graphics device. A project
    // path can still be supplied as the first positional argument.
    let mut path = None;
    let mut override_backend = None;
    let mut daw_root: Option<std::path::PathBuf> = None;
    let mut daw_mode = String::from("VST3i");
    for arg in std::env::args_os().skip(1) {
        if let Some(value)=arg.to_str().and_then(|text| text.strip_prefix("--daw-session=")) {
            let root=std::path::PathBuf::from(value);
            if root.is_absolute() && root.is_dir() { daw_root=Some(root); }
        } else if let Some(value)=arg.to_str().and_then(|text| text.strip_prefix("--daw-mode=")) {
            if value=="ARA2" {daw_mode=value.into();}
        } else if let Some(value) = arg.to_str().and_then(|text| text.strip_prefix("--graphics=")) {
            match GraphicsBackend::parse_flag(value) {
                Some(value) if value.supported() => override_backend = Some(value),
                _ => eprintln!("Unsupported graphics backend {value:?}; try --graphics=auto"),
            }
        } else if path.is_none() {
            path = Some(std::path::PathBuf::from(arg));
        }
    }
    if let Some(root)=daw_root.as_ref() {
        let snapshot=root.join("project.rvp");
        if snapshot.is_file() {path=Some(snapshot);}
    }
    let (preferences, preferences_error) = rynthv::platform::config_directory()
        .map(|directory| Preferences::startup(&directory.join("preferences.json")))
        .unwrap_or_default();
    let selected = override_backend
        .unwrap_or(preferences.graphics_backend)
        .on_this_platform();

    let mut gpu = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    gpu.instance_descriptor.backends = selected.backends();
    #[cfg(windows)]
    {
        // DX12 uses the Windows shader compiler already supported by RynthV.
        // The option is ignored when the Vulkan backend was selected.
        gpu.instance_descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!(
                    "../assets/branding/app-icon.png"
                ))
                .expect("embedded app icon must be a valid PNG"),
            )
            .with_decorations(daw_root.is_none())
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([820.0, 560.0]),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
            wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(gpu),
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "RynthV",
        options,
        Box::new(move |cc| {
            let mut app=app::App::new(
                cc,
                path,
                selected,
                preferences,
                preferences_error,
            );
            if let Some(root)=daw_root { app.enable_daw(root,daw_mode); }
            Ok(Box::new(app))
        }),
    )
}
