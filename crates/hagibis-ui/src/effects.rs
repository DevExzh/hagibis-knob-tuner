use eframe::egui;
use std::f32::consts::TAU;
use std::time::Duration;

pub struct EffectPreviews;

impl EffectPreviews {
    pub fn new() -> Self {
        Self
    }

    pub fn selector(&self, ui: &mut egui::Ui, selected: &mut u8, current: Option<u8>) {
        let time = ui.input(|input| input.time) as f32;
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        egui::Grid::new("led-effect-grid")
            .spacing(egui::Vec2::splat(8.0))
            .show(ui, |ui| {
                for effect in 0..=8 {
                    self.card(ui, effect, selected, current, time);
                    if effect == 4 || effect == 8 {
                        ui.end_row();
                    }
                }
            });
    }

    fn card(
        &self,
        ui: &mut egui::Ui,
        effect: u8,
        selected: &mut u8,
        current: Option<u8>,
        time: f32,
    ) {
        let (response, painter) =
            ui.allocate_painter(egui::vec2(120.0, 148.0), egui::Sense::click());
        if response.clicked() {
            *selected = effect;
        }
        let is_selected = *selected == effect;
        let fill = if is_selected {
            egui::Color32::from_rgb(46, 128, 150)
        } else if response.hovered() {
            egui::Color32::from_gray(62)
        } else {
            egui::Color32::from_gray(32)
        };
        painter.rect_filled(response.rect, 9.0, fill);
        if is_selected {
            painter.rect_stroke(
                response.rect,
                9.0,
                egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 220, 235)),
                egui::StrokeKind::Outside,
            );
        }
        let preview_rect = egui::Rect::from_min_size(
            response.rect.min + egui::vec2(6.0, 6.0),
            egui::Vec2::splat(108.0),
        );
        painter.rect_filled(preview_rect, 7.0, egui::Color32::from_gray(20));
        draw_effect(&painter, preview_rect.center(), 34.0, effect, time);
        let badge_center = preview_rect.left_top() + egui::Vec2::splat(12.0);
        painter.circle_filled(badge_center, 10.0, egui::Color32::from_black_alpha(190));
        painter.text(
            badge_center,
            egui::Align2::CENTER_CENTER,
            effect.to_string(),
            egui::FontId::proportional(11.0),
            egui::Color32::WHITE,
        );
        if current == Some(effect) {
            painter.circle_filled(
                preview_rect.right_top() + egui::vec2(-12.0, 12.0),
                5.0,
                egui::Color32::from_rgb(60, 210, 120),
            );
        }
        let (first, second) = card_label(effect);
        let foreground = if is_selected {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_gray(205)
        };
        painter.text(
            egui::pos2(response.rect.center().x, response.rect.top() + 123.0),
            egui::Align2::CENTER_CENTER,
            first,
            egui::FontId::proportional(11.0),
            foreground,
        );
        painter.text(
            egui::pos2(response.rect.center().x, response.rect.top() + 137.0),
            egui::Align2::CENTER_CENTER,
            second,
            egui::FontId::proportional(11.0),
            foreground,
        );
        response.on_hover_text(label(effect));
    }
}

fn draw_effect(painter: &egui::Painter, center: egui::Pos2, radius: f32, effect: u8, time: f32) {
    painter.circle_filled(center, radius - 6.0, egui::Color32::from_gray(38));
    painter.circle_stroke(
        center,
        radius - 8.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(65)),
    );
    if effect == 0 {
        painter.circle_stroke(
            center,
            radius,
            egui::Stroke::new(5.0, egui::Color32::from_gray(65)),
        );
        painter.line_segment(
            [
                center + egui::vec2(-24.0, 24.0),
                center + egui::vec2(24.0, -24.0),
            ],
            egui::Stroke::new(4.0, egui::Color32::from_gray(150)),
        );
        return;
    }
    const SEGMENTS: usize = 96;
    for segment in 0..SEGMENTS {
        let position = segment as f32 / SEGMENTS as f32;
        let next = (segment + 1) as f32 / SEGMENTS as f32;
        let color = effect_color(effect, position, time);
        let point = |position: f32| {
            let angle = position * TAU;
            center + egui::vec2(angle.cos(), angle.sin()) * radius
        };
        painter.line_segment(
            [point(position), point(next)],
            egui::Stroke::new(5.0, color),
        );
    }
}

fn effect_color(effect: u8, position: f32, time: f32) -> egui::Color32 {
    match effect {
        1 => hsv(position - time * 0.12, 0.88, 1.0),
        2 => hsv(position - time * 0.55, 0.95, 1.0),
        3 => {
            let wave = ((position - time * 0.1) * TAU).sin();
            hsv(0.54 + wave * 0.08, 0.88, 0.95)
        }
        4 => orbit(position, time, 0.76, false),
        5 => orbit(position, time, 0.56, true),
        6 => {
            let brightness = 0.18 + 0.82 * breathing(time, 2.2);
            hsv(position - time * 0.06, 0.88, brightness)
        }
        7 => {
            let step = (position * 8.0).floor() / 8.0;
            hsv(step - (time * 1.5).floor() / 8.0, 0.9, 1.0)
        }
        8 => {
            let color = orbit(position, time, 0.76, false);
            let brightness = 0.2 + 0.8 * breathing(time, 2.0);
            let [red, green, blue, _] = color.to_array();
            egui::Color32::from_rgb(
                (f32::from(red) * brightness) as u8,
                (f32::from(green) * brightness) as u8,
                (f32::from(blue) * brightness) as u8,
            )
        }
        _ => egui::Color32::BLACK,
    }
}

fn orbit(position: f32, time: f32, hue: f32, ice: bool) -> egui::Color32 {
    let distance = (position - time * 0.22).rem_euclid(1.0);
    let distance = distance.min(1.0 - distance);
    let glow = (-distance * distance / 0.012).exp();
    let saturation = if ice {
        0.7 - glow * 0.62
    } else {
        0.82 - glow * 0.22
    };
    let brightness = 0.16 + glow * 0.84;
    hsv(hue + position * 0.035, saturation, brightness)
}

fn breathing(time: f32, speed: f32) -> f32 {
    0.5 + 0.5 * (time * speed).sin()
}

fn hsv(hue: f32, saturation: f32, value: f32) -> egui::Color32 {
    let hue = hue.rem_euclid(1.0) * 6.0;
    let sector = hue.floor() as i32;
    let fraction = hue - hue.floor();
    let p = value * (1.0 - saturation);
    let q = value * (1.0 - saturation * fraction);
    let t = value * (1.0 - saturation * (1.0 - fraction));
    let (red, green, blue) = match sector {
        0 => (value, t, p),
        1 => (q, value, p),
        2 => (p, value, t),
        3 => (p, q, value),
        4 => (t, p, value),
        _ => (value, p, q),
    };
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    egui::Color32::from_rgb(channel(red), channel(green), channel(blue))
}

fn card_label(effect: u8) -> (&'static str, &'static str) {
    match effect {
        0 => ("Light", "Off"),
        1 => ("Rainbow", "cycle"),
        2 => ("Fast", "rainbow"),
        3 => ("Ocean", "cycle"),
        4 => ("Violet", "orbit"),
        5 => ("Ice", "orbit"),
        6 => ("Breathing", "rainbow"),
        7 => ("Rainbow", "steps"),
        8 => ("Breathing", "violet orbit"),
        _ => unreachable!(),
    }
}

pub fn label(effect: u8) -> String {
    let name = match effect {
        0 => return "Off".into(),
        1 => "Rainbow cycle",
        2 => "Fast rainbow",
        3 => "Ocean cycle",
        4 => "Violet orbit",
        5 => "Ice orbit",
        6 => "Breathing rainbow",
        7 => "Rainbow steps",
        8 => "Breathing violet orbit",
        _ => return format!("Off (mode {effect})"),
    };
    format!("{effect} · {name}")
}
