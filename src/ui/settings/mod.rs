mod pages;
mod preferences;
mod graphics;
mod shortcuts;
mod widgets;
mod vocal_midi;
pub use vocal_midi::{Tool as VocalMidiTool, ClipTool as ClipVocalMidi};
pub(crate) use vocal_midi::show_clip as show_clip_vocal_midi;

use crate::{
    app::App,
    ui::{
        child,
        icons::{Icon, IconButton},
        theme::*,
    },
};
use eframe::egui::*;
pub use preferences::{Preferences, UiLanguage, VocalModePreset};
pub use graphics::{GraphicsBackend, GraphicsInfo};

const FILL: Color32 = Color32::from_rgb(61, 59, 63);
const DIVIDER: Color32 = Color32::from_rgb(76, 74, 78);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Page {
    #[default]
    General,
    Audio,
    Editing,
    Recording,
    Rendering,
    Voicebanks,
    VocalMidi,
    Shortcuts,
}

impl Page {
    const ALL: [Self; 8] = [
        Self::General,
        Self::Audio,
        Self::Editing,
        Self::Recording,
        Self::Rendering,
        Self::Voicebanks,
        Self::VocalMidi,
        Self::Shortcuts,
    ];
    fn label(self, language: UiLanguage) -> &'static str {
        match self {
            Self::General => language.text("常规", "General", "一般"),
            Self::Audio => language.text("音频与 MIDI", "Audio & MIDI", "オーディオ・MIDI"),
            Self::Editing => language.text("编辑", "Editing", "編集"),
            Self::Recording => language.text("录制", "Recording", "録音"),
            Self::Rendering => language.text("渲染", "Rendering", "レンダリング"),
            Self::Voicebanks => language.text("声库目录", "Voice folders", "歌声フォルダー"),
            Self::VocalMidi => language.text("人声转 MIDI", "Vocal to MIDI", "歌声 MIDI 変換"),
            Self::Shortcuts => language.text("快捷键", "Shortcuts", "ショートカット"),
        }
    }
}

/// Open an immediately accessible dedicated page for all voicebank roots.
pub fn open_voice_paths(app: &mut App, ctx: &Context) {
    ctx.data_mut(|data| data.insert_temp(Id::new("settings-page"), Page::Voicebanks));
    app.voice_manager = false;
    app.settings = true;
    ctx.request_repaint();
}

pub(crate) fn open_vocal_midi_settings(app:&mut App,ctx:&Context){
    ctx.data_mut(|data|data.insert_temp(Id::new("settings-page"),Page::VocalMidi));
    app.settings=true;
    ctx.request_repaint();
}

pub fn show(app: &mut App, ctx: &Context) {
    let id = Id::new("settings-page");
    let mut page = ctx.data_mut(|data| data.get_temp::<Page>(id).unwrap_or_default());
    let size = (ctx.content_rect().size() - vec2(40.0, 48.0))
        .min(vec2(800.0, 610.0))
        .max(vec2(240.0, 240.0));
    let before = app.preferences.clone();
    let mut close = false;
    let modal = Modal::new(Id::new("settings"))
        .backdrop_color(Color32::from_black_alpha(115))
        .frame(
            Frame::new()
                .fill(FILL)
                .corner_radius(4)
                .stroke(Stroke::new(1.0, DIVIDER)),
        )
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let header = Rect::from_min_size(rect.min, vec2(rect.width(), 50.0));
            ui.painter().rect_filled(
                Rect::from_min_size(header.min, vec2(header.width(), 3.0)),
                2.0,
                GREEN.gamma_multiply(0.85),
            );
            let mut title = child(ui, header.shrink2(vec2(18.0, 10.0)), "settings-title");
            title.spacing_mut().interact_size.y = 30.0;
            title.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(17.0), Sense::hover());
                Icon::Settings.paint(ui, icon, MUTED);
                ui.label(RichText::new(app.preferences.language.text("设置", "Settings", "設定")).font(section_title_font()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close = ui
                        .add(
                            IconButton::new(Icon::Close, app.preferences.language.text("关闭设置", "Close settings", "設定を閉じる"))
                                .size(Vec2::splat(24.0))
                                .icon_size(13.0),
                        )
                        .clicked();
                });
            });
            ui.painter().hline(
                header.x_range(),
                header.bottom(),
                Stroke::new(1.0, Color32::from_rgb(44, 42, 45)),
            );
            let nav_width = if size.x >= 680.0 { 188.0 } else { 148.0 };
            let split = rect.left() + nav_width;
            let nav_rect = Rect::from_min_max(
                pos2(rect.left() + 12.0, header.bottom() + 16.0),
                pos2(split - 16.0, rect.bottom() - 12.0),
            );
            let mut nav = child(ui, nav_rect, "settings-navigation");
            ScrollArea::vertical()
                .id_salt("settings-navigation-scroll")
                .show(&mut nav, |ui| {
                    ui.spacing_mut().item_spacing.y = 12.0;
                    for candidate in Page::ALL {
                        if navigation(ui, candidate, page == candidate, app.preferences.language).clicked() {
                            page = candidate;
                        }
                    }
                });
            ui.painter().vline(
                split,
                header.bottom() + 8.0..=rect.bottom() - 8.0,
                Stroke::new(1.0, DIVIDER),
            );
            let content_rect = Rect::from_min_max(
                pos2(split + 20.0, header.bottom() + 18.0),
                rect.max - vec2(20.0, 18.0),
            );
            let mut content = child(ui, content_rect, ("settings-content", page));
            content.spacing_mut().item_spacing.y = 8.0;
            content.spacing_mut().interact_size.y = 30.0;
            content.visuals_mut().widgets.inactive.bg_fill = Color32::from_rgb(75, 73, 77);
            content.visuals_mut().widgets.inactive.weak_bg_fill = Color32::from_rgb(75, 73, 77);
            content.visuals_mut().widgets.inactive.corner_radius = CornerRadius::same(4);
            ScrollArea::vertical()
                .id_salt(("settings-page-scroll", page))
                .auto_shrink([false, false])
                .show(&mut content, |ui| {
                    ui.set_width((ui.available_width() - 8.0).max(1.0));
                    ui.label(
                        RichText::new(page.label(app.preferences.language))
                            .font(section_title_font())
                            .size(15.0),
                    );
                    ui.add_space(18.0);
                    match page {
                        Page::General => pages::general(app, ui),
                        Page::Audio => pages::audio(app, ui),
                        Page::Editing => pages::editing(app, ui),
                        Page::Recording => pages::recording(ui, app.preferences.language),
                        Page::Rendering => pages::rendering(app, ui),
                        Page::Voicebanks => crate::ui::voice_library::settings(app, ui),
                        Page::VocalMidi => vocal_midi::show(app, ui),
                        Page::Shortcuts => shortcuts::show(ui, app.preferences.language),
                    }
                });
        });
    ctx.data_mut(|data| data.insert_temp(id, page));
    if app.preferences != before {
        app.preferences.apply(ctx);
    }
    if close || modal.should_close() {
        app.settings = false;
    }
    if !app.settings||page!=Page::VocalMidi{app.vocal_midi.stop_review_audio();}
}

fn navigation(ui: &mut Ui, page: Page, selected: bool, language: UiLanguage) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click());
    let hover = ui.ctx().animate_bool_with_time(
        response.id.with("navigation-hover"),
        response.hovered() && !selected,
        0.1,
    );
    if selected || hover > 0.001 {
        ui.painter().rect_filled(
            rect,
            5,
            if selected {
                BUTTON_ACTIVE
            } else {
                FILL.lerp_to_gamma(BUTTON_HOVER, hover)
            },
        );
    }
    if selected {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min + vec2(1.0, 6.0), vec2(3.0, rect.height() - 12.0)),
            1.0,
            GREEN,
        );
    }
    let icon = Rect::from_center_size(rect.left_center() + vec2(19.0, 0.0), Vec2::splat(18.0));
    match page {
        Page::General => Icon::Settings.paint(ui, icon, MUTED),
        Page::Editing => Icon::Notes.paint(ui, icon, MUTED),
        Page::Recording => {
            ui.painter()
                .circle_stroke(icon.center(), 7.0, Stroke::new(1.0, MUTED));
        }
        Page::Rendering => Icon::Render.paint(ui, icon, MUTED),
        Page::Voicebanks | Page::VocalMidi => Icon::Microphone.paint(ui, icon, MUTED),
        Page::Audio => widgets::speaker(ui, icon),
        Page::Shortcuts => widgets::keyboard(ui, icon),
    }
    ui.painter().text(
        rect.left_center() + vec2(37.0, 0.0),
        Align2::LEFT_CENTER,
        page.label(language),
        if selected {
            section_title_font()
        } else {
            FontId::proportional(12.0)
        },
        if selected { TEXT } else { MUTED.lerp_to_gamma(TEXT, hover) },
    );
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, page.label(language))
    });
    response.on_hover_cursor(CursorIcon::PointingHand)
}
