use super::{
    POPUP_KNOB,
    numeric::{self, ControlResponse, Geometry, Spec},
};
use crate::{model::VoiceParameter, ui::theme::*};
use eframe::egui::*;

pub(crate) fn parameter_slider(
    ui: &mut Ui,
    parameter: VoiceParameter,
    value: &mut f64,
    lang: crate::ui::settings::UiLanguage,
) -> ControlResponse {
    let (label,spec)=presentation(parameter,lang);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 51.0), Sense::hover());
    slider_at(ui,ui.make_persistent_id(parameter.key()),rect,label,value,spec,lang)
}

fn presentation(parameter:VoiceParameter,lang:crate::ui::settings::UiLanguage)->(&'static str,Spec<'static>){
    let step=parameter.step();
    let tuning=VoiceParameter::TUNING.contains(&parameter);
    let fine_step=if tuning{step}else{step/10.0};
    let decimals=(-fine_step.log10()).ceil().clamp(0.0,6.0) as usize;
    (match parameter {
            VoiceParameter::Loudness => lang.text("响度", "Loudness", "ラウドネス"),
            VoiceParameter::Tension => lang.text("张力", "Tension", "テンション"),
            VoiceParameter::Breathiness => lang.text("气声", "Breathiness", "ブレス"),
            VoiceParameter::Gender => lang.text("性别", "Gender", "ジェンダー"),
            VoiceParameter::ToneShift => lang.text("声区转换", "Tone shift", "声区シフト"),
            VoiceParameter::PitchShift => lang.text("音高转换", "Pitch shift", "ピッチシフト"),
            VoiceParameter::KeyShift => lang.text("调性转换", "Key shift", "キーシフト"),
        },Spec {
            range: parameter.range(),
            step,
            fine_step,
            decimals,
            unit: match parameter {
                VoiceParameter::ToneShift | VoiceParameter::PitchShift => lang.text("音分", "cents", "セント"),
                VoiceParameter::KeyShift => lang.text("半音", "semitones", "半音"),
                _ => parameter.unit(),
            },
            reset: 0.0,
            accent: GREEN,
            snap_input: tuning,
        })
}

pub(crate) fn parameter_knob(ui:&mut Ui,parameter:VoiceParameter,value:&mut f64,lang:crate::ui::settings::UiLanguage)->ControlResponse{
    let (label,spec)=presentation(parameter,lang);
    let range=spec.range;
    let decimals=spec.decimals;
    let unit=spec.unit;
    let (rect,_)=ui.allocate_exact_size(vec2(ui.available_width(),66.0),Sense::hover());
    let center=pos2(rect.right()-43.0,rect.top()+24.0);
    let number=Rect::from_center_size(pos2(center.x,rect.bottom()-9.0),vec2(84.0,16.0));
    let result=numeric::control(ui,ui.make_persistent_id(parameter.key()),std::slice::from_mut(value),&[true],
        Geometry{pointer:Rect::from_center_size(center,vec2(42.0,42.0)),number,vertical:true,centered:true},spec,lang);
    let p=ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.text(rect.left_center()+vec2(4.0,0.0),Align2::LEFT_CENTER,label,FontId::proportional(12.0),MUTED);
    p.circle(center,18.0,POPUP_KNOB,Stroke::new(0.8,BUTTON_ACTIVE));
    let amount=((*value-range.0)/(range.1-range.0)).clamp(0.0,1.0) as f32;
    let angle=(135.0+270.0*amount).to_radians();
    p.line_segment([center,center+vec2(angle.cos(),angle.sin())*15.0],Stroke::new(2.0,TEXT));
    let points=(0..=48).map(|i|{let a=(135.0+270.0*amount*i as f32/48.0).to_radians();center+vec2(a.cos(),a.sin())*21.0}).collect();
    p.add(Shape::line(points,Stroke::new(2.0,GREEN)));
    if !result.active&&!ui.rect_contains_pointer(number){
        p.text(number.center(),Align2::CENTER_CENTER,format!("{:.*}{}",decimals,*value,unit),FontId::proportional(11.0),MUTED);
    }
    result
}

fn slider_at(
    ui: &mut Ui,
    id: Id,
    rect: Rect,
    label: &str,
    value: &mut f64,
    spec: Spec<'_>,
    lang: crate::ui::settings::UiLanguage,
) -> ControlResponse {
    let bounds = Rect::from_min_max(
        pos2(rect.left() + 9.5, rect.top() + 22.0),
        pos2(rect.right() - 9.5, rect.top() + 42.0),
    );
    let range = spec.range;
    let result = numeric::control(
        ui,
        id,
        std::slice::from_mut(value),
        &[true],
        Geometry {
            pointer: bounds,
            number: Rect::from_min_max(
                pos2(rect.center().x, rect.top()),
                pos2(rect.right(), rect.top() + 20.0),
            ),
            vertical: false,
            centered: false,
        },
        spec,
        lang,
    );
    let amount = ((*value - range.0) / (range.1 - range.0)).clamp(0.0, 1.0) as f32;
    let center = pos2(lerp(bounds.x_range(), amount), rect.top() + 32.0);
    let painter = ui.painter();
    painter.text(
        rect.min + vec2(0.0, 4.0),
        Align2::LEFT_TOP,
        label,
        FontId::proportional(12.0),
        MUTED,
    );
    painter.hline(bounds.x_range(), center.y, Stroke::new(2.0, EDGE));
    painter.hline(bounds.left()..=center.x, center.y, Stroke::new(2.0, MUTED));
    painter.circle(center, 9.5, EDGE, Stroke::NONE);
    painter.circle(center, 8.5, POPUP_KNOB, Stroke::new(0.7, BUTTON_ACTIVE));
    painter.circle_filled(center, 3.0, TEXT);
    result
}
