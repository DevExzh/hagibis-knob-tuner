use crate::i18n::{Language, tr};
use eframe::egui;
use std::f32::consts::TAU;
use std::time::Duration;

pub struct EffectPreviews;

impl EffectPreviews {
    pub fn new() -> Self {
        Self
    }

    pub fn selector(
        &self,
        ui: &mut egui::Ui,
        selected: &mut u8,
        current: Option<u8>,
        language: Language,
    ) {
        let time = ui.input(|input| input.time) as f32;
        ui.ctx().request_repaint_after(Duration::from_millis(33));
        egui::Grid::new("led-effect-grid")
            .spacing(egui::Vec2::splat(8.0))
            .show(ui, |ui| {
                for effect in 0..=8 {
                    self.card(ui, effect, selected, current, time, language);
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
        language: Language,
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
        let (first, second) = card_label(language, effect);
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
        response.on_hover_text(label(language, effect));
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
            let angle = position * TAU - TAU / 4.0;
            center + egui::vec2(angle.cos(), angle.sin()) * radius
        };
        painter.line_segment(
            [point(position), point(next)],
            egui::Stroke::new(5.0, color),
        );
    }
}

const RED: egui::Color32 = egui::Color32::from_rgb(255, 40, 40);
const YELLOW: egui::Color32 = egui::Color32::from_rgb(255, 220, 40);
const GREEN: egui::Color32 = egui::Color32::from_rgb(55, 220, 85);
const CYAN: egui::Color32 = egui::Color32::from_rgb(40, 220, 220);
const BLUE: egui::Color32 = egui::Color32::from_rgb(45, 100, 255);
const PURPLE: egui::Color32 = egui::Color32::from_rgb(155, 55, 205);
const WHITE: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const INACTIVE: egui::Color32 = egui::Color32::from_gray(28);

const CYCLE_COLORS: [egui::Color32; 7] = [RED, BLUE, GREEN, PURPLE, CYAN, YELLOW, WHITE];
const SMOOTH_COLORS: [egui::Color32; 6] = [RED, YELLOW, GREEN, CYAN, BLUE, PURPLE];
const ORBIT_COLORS: [egui::Color32; 8] = [
    egui::Color32::from_rgb(45, 100, 255),
    egui::Color32::from_rgb(128, 60, 180),
    egui::Color32::from_rgb(148, 70, 211),
    egui::Color32::from_rgb(255, 150, 195),
    egui::Color32::from_rgb(150, 235, 150),
    egui::Color32::from_rgb(70, 220, 225),
    egui::Color32::from_rgb(200, 160, 240),
    egui::Color32::from_rgb(150, 235, 150),
];

fn effect_color(effect: u8, position: f32, time: f32) -> egui::Color32 {
    match effect {
        1 => stepped_color(time, 3.0),
        2 => smooth_color(time, 1.0),
        3 => smooth_color(time, 3.0),
        4 => orbit_color(position, time, 1.0),
        5 => orbit_color(position, time, 0.5),
        6 => {
            let index = (time / 1.0).floor() as usize % CYCLE_COLORS.len();
            if time.rem_euclid(1.0) < 0.5 {
                CYCLE_COLORS[index]
            } else {
                INACTIVE
            }
        }
        7 => {
            let index = (time / 1.0).floor() as usize % CYCLE_COLORS.len();
            let phase = time.rem_euclid(1.0);
            let brightness = if phase < 0.5 {
                phase * 2.0
            } else {
                (1.0 - phase) * 2.0
            };
            dim(CYCLE_COLORS[index], brightness)
        }
        8 => {
            let index = (time / 6.0).floor() as usize % CYCLE_COLORS.len();
            let phase = time.rem_euclid(6.0);
            let brightness = if phase < 0.5 {
                phase * 2.0
            } else if phase > 5.5 {
                (6.0 - phase) * 2.0
            } else {
                1.0
            };
            dim(CYCLE_COLORS[index], brightness)
        }
        _ => INACTIVE,
    }
}

fn stepped_color(time: f32, duration: f32) -> egui::Color32 {
    let index = (time / duration).floor() as usize % CYCLE_COLORS.len();
    CYCLE_COLORS[index]
}

fn smooth_color(time: f32, duration: f32) -> egui::Color32 {
    let step = time / duration;
    let index = (step.floor() as usize) % SMOOTH_COLORS.len();
    let next = (index + 1) % SMOOTH_COLORS.len();
    mix(SMOOTH_COLORS[index], SMOOTH_COLORS[next], step.fract())
}

fn orbit_color(position: f32, time: f32, duration: f32) -> egui::Color32 {
    let step = (time / duration).floor() as usize % ORBIT_COLORS.len();
    let position_step = (position * ORBIT_COLORS.len() as f32).floor() as usize;
    ORBIT_COLORS[(position_step + ORBIT_COLORS.len() - step) % ORBIT_COLORS.len()]
}

fn mix(from: egui::Color32, to: egui::Color32, fraction: f32) -> egui::Color32 {
    let from = from.to_array();
    let to = to.to_array();
    let channel = |index: usize| {
        (f32::from(from[index]) * (1.0 - fraction) + f32::from(to[index]) * fraction).round() as u8
    };
    egui::Color32::from_rgb(channel(0), channel(1), channel(2))
}

fn dim(color: egui::Color32, brightness: f32) -> egui::Color32 {
    let [red, green, blue, _] = color.to_array();
    let channel = |value: u8| (f32::from(value) * brightness).round() as u8;
    egui::Color32::from_rgb(channel(red), channel(green), channel(blue))
}

fn card_label(language: Language, effect: u8) -> (&'static str, &'static str) {
    let (first, second) = match effect {
        0 => ("Light", "Off"),
        1 => ("Color steps", "3s / color"),
        2 => ("Smooth cycle", "1s transition"),
        3 => ("Slow smooth", "3s transition"),
        4 => ("Clockwise orbit", "1s / step"),
        5 => ("Fast orbit", "0.5s / step"),
        6 => ("Blinking cycle", "0.5s on/off"),
        7 => ("Breathing cycle", "0.5s fades"),
        8 => ("Slow breathing", "6s / color"),
        _ => unreachable!(),
    };
    (tr(language, first), tr(language, second))
}

pub fn label(language: Language, effect: u8) -> String {
    let name = match effect {
        0 => return tr(language, "Off").into(),
        1 => "Color steps (3s per color)",
        2 => "Smooth color cycle (1s transitions)",
        3 => "Slow smooth color cycle (3s transitions)",
        4 => "Clockwise color orbit (1s steps)",
        5 => "Fast clockwise color orbit (0.5s steps)",
        6 => "Blinking color cycle (0.5s on / 0.5s off)",
        7 => "Breathing color cycle (0.5s fades)",
        8 => "Slow breathing color cycle (6s per color)",
        _ => return tr(language, "Off (mode {})").replace("{}", &effect.to_string()),
    };
    format!("{effect} · {}", tr(language, name))
}
