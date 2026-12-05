mod applications;
mod effects;
mod i18n;

use anyhow::{Result, anyhow};
use applications::ApplicationManager;
use effects::EffectPreviews;
use eframe::egui;
use hagibis_core::application::ActiveApplication;
use hagibis_core::config::{
    Action, Bindings, Config, Direction, MouseButton, RotationRule, SpeedBand, TmuxDirection,
    TmuxOperation, config_path,
};
use hagibis_core::runtime::{Driver, RuntimeEvent};
use i18n::{Language, action_label, tr};
use std::collections::VecDeque;
use std::time::Duration;

fn configure_fonts(context: &egui::Context) {
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simsun.ttc",
        "C:\\Windows\\Fonts\\meiryo.ttc",
        "C:\\Windows\\Fonts\\malgun.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/truetype/arphic/uming.ttc",
    ];
    for path in candidates {
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        let mut definitions = egui::FontDefinitions::default();
        definitions.font_data.insert(
            "system-cjk".into(),
            egui::FontData::from_owned(bytes).into(),
        );
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            if let Some(fonts) = definitions.families.get_mut(&family) {
                fonts.push("system-cjk".into());
            }
        }
        context.set_fonts(definitions);
        break;
    }
}

pub fn run(mut config: Config) -> Result<()> {
    let language = config
        .language
        .as_deref()
        .and_then(Language::from_code)
        .unwrap_or_else(Language::system);
    config.language = Some(language.code().into());
    let (events, receiver) = std::sync::mpsc::channel();
    let driver = Driver::new(config.clone(), events)?;
    let led_effect = driver.read_led_effect().ok();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([900.0, 940.0])
            .with_min_inner_size([700.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "HAGiBiS Knob Tuner",
        options,
        Box::new(move |creation| {
            configure_fonts(&creation.egui_ctx);
            let effect_previews = EffectPreviews::new();
            Ok(Box::new(SettingsApp {
                config,
                language,
                driver,
                receiver,
                running: false,
                logs: VecDeque::new(),
                error: None,
                applications: ApplicationManager::new(),
                effect_previews,
                selected_profile: None,
                selected_control: 0,
                selected_rotation: RotationSelection::default(),
                active_application: None,
                led_effect,
                led_effect_input: led_effect.filter(|effect| *effect <= 8).unwrap_or(0),
            }))
        }),
    )
    .map_err(|error| anyhow!(error.to_string()))
}

struct SettingsApp {
    config: Config,
    language: Language,
    driver: Driver,
    receiver: std::sync::mpsc::Receiver<RuntimeEvent>,
    running: bool,
    logs: VecDeque<String>,
    error: Option<String>,
    applications: ApplicationManager,
    effect_previews: EffectPreviews,
    selected_profile: Option<usize>,
    selected_control: usize,
    selected_rotation: RotationSelection,
    active_application: Option<ActiveApplication>,
    led_effect: Option<u8>,
    led_effect_input: u8,
}

impl SettingsApp {
    fn t(&self, text: &'static str) -> &'static str {
        tr(self.language, text)
    }

    fn poll_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                RuntimeEvent::Active(active) => {
                    self.running = active;
                    let message = if active {
                        self.t("Custom mode started")
                    } else {
                        self.t("Custom mode stopped")
                    };
                    self.push_log(message);
                }
                RuntimeEvent::Action(action) => self.push_log(&action),
                RuntimeEvent::Log(log) => self.push_log(&log),
                RuntimeEvent::Error(error) => {
                    self.error = Some(error.clone());
                    self.push_log(&error);
                }
                RuntimeEvent::RestoreFailed(error) => {
                    self.running = false;
                    self.error = Some(error.clone());
                    self.push_log(self.t("Firmware restoration failed"));
                }
                RuntimeEvent::Application(application) => self.active_application = application,
            }
        }
    }

    fn push_log(&mut self, message: &str) {
        if self.logs.len() == 12 {
            self.logs.pop_front();
        }
        self.logs.push_back(message.into());
    }

    fn save(&mut self) {
        match self
            .config
            .save()
            .and_then(|_| self.driver.update(self.config.clone()))
        {
            Ok(()) => {
                self.error = None;
                self.push_log(self.t("Settings saved and applied"));
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn toggle_running(&mut self) {
        if self.running {
            if let Err(error) = self.driver.stop() {
                self.error = Some(format!("{error:#}"));
            }
            return;
        }
        match self
            .config
            .save()
            .and_then(|_| self.driver.start(self.config.clone()))
        {
            Ok(()) => self.error = None,
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn refresh_led_effect(&mut self) {
        match self.driver.read_led_effect() {
            Ok(effect) => {
                self.led_effect = Some(effect);
                self.led_effect_input = if effect <= 8 { effect } else { 0 };
                self.error = None;
            }
            Err(error) => {
                self.error = Some(
                    self.t("cannot read LED effect: {}")
                        .replace("{}", &error.to_string()),
                );
            }
        }
    }

    fn set_led_effect(&mut self, effect: u8) {
        match self.driver.set_led_effect(effect) {
            Ok(actual) => {
                self.led_effect = Some(actual);
                self.led_effect_input = actual;
                self.error = None;
                let message = if actual == 0 {
                    self.t("LED turned off").to_owned()
                } else {
                    self.t("LED effect {} applied")
                        .replace("{}", &actual.to_string())
                };
                self.push_log(&message);
            }
            Err(error) => {
                self.error = Some(
                    self.t("cannot set LED effect: {}")
                        .replace("{}", &error.to_string()),
                );
            }
        }
    }

    fn application_summary(&self, ui: &mut egui::Ui) {
        if let Some(application) = &self.active_application {
            ui.horizontal_wrapped(|ui| {
                ui.label(self.t("Foreground application:"));
                ui.strong(&application.name);
                if let Some(bundle_id) = &application.bundle_id {
                    ui.small(bundle_id);
                }
                let profile = self
                    .config
                    .profile_for(Some(application))
                    .map(|index| self.config.profiles[index].name.as_str())
                    .unwrap_or_else(|| self.t("Global"));
                ui.label(format!("→ {profile}"));
            });
        } else if cfg!(target_os = "linux") {
            ui.small(self.t("Foreground app unavailable. App profiles require X11/XWayland; native Wayland has no universal foreground-app API."));
        } else {
            ui.small(self.t("Detecting the foreground application…"));
        }
    }
}

impl eframe::App for SettingsApp {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        context.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("header").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.heading("HAGiBiS Knob Tuner");
                ui.separator();
                let (label, color) = if self.running {
                    (self.t("CUSTOM MODE"), egui::Color32::from_rgb(40, 180, 100))
                } else {
                    (self.t("PASS THROUGH"), egui::Color32::GRAY)
                };
                ui.colored_label(color, label);
                if ui
                    .button(self.t(if self.running { "Stop" } else { "Start" }))
                    .clicked()
                {
                    self.toggle_running();
                }
                if ui.button(self.t("Save & apply")).clicked() {
                    self.save();
                }
                let previous = self.language;
                egui::ComboBox::from_id_salt("ui-language")
                    .selected_text(self.language.native_name())
                    .show_ui(ui, |ui| {
                        for language in Language::ALL {
                            ui.selectable_value(
                                &mut self.language,
                                language,
                                language.native_name(),
                            );
                        }
                    });
                if self.language != previous {
                    self.config.language = Some(self.language.code().into());
                }
            });
        });
        egui::Panel::bottom("log").show(ui, |ui| {
            if let Some(error) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
            ui.label(self.t("Recent actions"));
            for log in self.logs.iter().rev().take(5) {
                ui.small(log);
            }
            if let Ok(path) = config_path() {
                ui.small(format!("{} {}", self.t("Settings:"), path.display()));
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.application_summary(ui);
                ui.separator();
                self.applications.profile_selector(
                    ui,
                    &mut self.config.profiles,
                    &mut self.selected_profile,
                    self.language,
                );
                if let Some(index) = self.selected_profile {
                    let application = self.active_application.clone();
                    self.applications.profile_editor(
                        ui,
                        &mut self.config.profiles[index],
                        application.as_ref(),
                        self.language,
                    );
                }
                ui.separator();
                if let Some(index) = self.selected_profile {
                    bindings_editor(
                        ui,
                        &mut self.config.profiles[index].bindings,
                        format!("profile-{index}"),
                        &mut self.selected_control,
                        &mut self.selected_rotation,
                        &mut self.applications,
                        self.language,
                    );
                } else {
                    bindings_editor(
                        ui,
                        &mut self.config.bindings,
                        "global".into(),
                        &mut self.selected_control,
                        &mut self.selected_rotation,
                        &mut self.applications,
                        self.language,
                    );
                }
                ui.separator();
                ui.heading(self.t("LED effects"));
                ui.horizontal_wrapped(|ui| {
                    ui.label(self.t("Current:"));
                    ui.strong(match self.led_effect {
                        Some(effect) => effects::label(self.language, effect),
                        None => self.t("Not read").into(),
                    });
                    if ui.button(self.t("Refresh")).clicked() {
                        self.refresh_led_effect();
                    }
                    if ui.button(self.t("Turn off")).clicked() {
                        self.set_led_effect(0);
                    }
                });
                let previews = &self.effect_previews;
                previews.selector(
                    ui,
                    &mut self.led_effect_input,
                    self.led_effect,
                    self.language,
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!(
                        "{} {}",
                        self.t("Selected:"),
                        effects::label(self.language, self.led_effect_input)
                    ));
                    if ui.button(self.t("Apply selected effect")).clicked() {
                        self.set_led_effect(self.led_effect_input);
                    }
                });
                ui.small(self.t("Live previews use the observed color order and timing. Choose one, then apply it. A green dot marks the effect read back from the device."));
                ui.small(self.t("Hardware alternative: hold the bottom-left key for 3 seconds to toggle the light, or the bottom-right key for 3 seconds to select the next effect."));
            });
        });
        let context = ui.ctx().clone();
        let application = self.active_application.clone();
        self.applications.show_picker(
            &context,
            &mut self.config.profiles,
            &mut self.selected_profile,
            application.as_ref(),
            self.language,
        );
    }
}

fn selected_control_name(language: Language, control: usize) -> &'static str {
    let key = match control {
        0 => "Top-left key",
        1 => "Bottom-left key",
        2 => "Bottom-right key",
        3 => "Top-right key",
        _ => "Knob press",
    };
    tr(language, key)
}

fn device_control_selector(ui: &mut egui::Ui, selected: &mut usize, language: Language) {
    let (response, painter) = ui.allocate_painter(egui::Vec2::splat(236.0), egui::Sense::click());
    let rect = response.rect;
    let center = rect.center();
    let gap = egui::Vec2::splat(2.0);
    let key_rects = [
        egui::Rect::from_min_max(rect.min, center - gap),
        egui::Rect::from_min_max(
            egui::pos2(rect.left(), center.y + gap.y),
            egui::pos2(center.x - gap.x, rect.bottom()),
        ),
        egui::Rect::from_min_max(center + gap, rect.max),
        egui::Rect::from_min_max(
            egui::pos2(center.x + gap.x, rect.top()),
            egui::pos2(rect.right(), center.y - gap.y),
        ),
    ];
    let control_at = |point: egui::Pos2| {
        if point.distance(center) <= 64.0 {
            Some(4)
        } else {
            key_rects.iter().position(|rect| rect.contains(point))
        }
    };
    let hovered = response.hover_pos().and_then(control_at);
    if response.clicked()
        && let Some(control) = response.interact_pointer_pos().and_then(control_at)
    {
        *selected = control;
    }
    let accent = egui::Color32::from_rgb(46, 128, 150);
    for (index, key_rect) in key_rects.into_iter().enumerate() {
        let is_selected = *selected == index;
        let fill = if is_selected {
            accent
        } else if hovered == Some(index) {
            egui::Color32::from_gray(76)
        } else {
            egui::Color32::from_gray(54)
        };
        painter.rect_filled(key_rect, 10.0, fill);
        if is_selected {
            painter.rect_stroke(
                key_rect,
                10.0,
                egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 220, 235)),
                egui::StrokeKind::Outside,
            );
        }
        painter.text(
            key_rect.center(),
            egui::Align2::CENTER_CENTER,
            (index + 1).to_string(),
            egui::FontId::proportional(20.0),
            egui::Color32::WHITE,
        );
    }
    painter.circle_filled(center, 80.0, egui::Color32::from_gray(20));
    painter.circle_filled(
        center,
        64.0,
        if *selected == 4 {
            accent
        } else if hovered == Some(4) {
            egui::Color32::from_gray(82)
        } else {
            egui::Color32::from_gray(66)
        },
    );
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        tr(language, "PRESS"),
        egui::FontId::proportional(13.0),
        egui::Color32::WHITE,
    );
    if let Some(control) = hovered {
        response.on_hover_text(selected_control_name(language, control));
    }
}

#[derive(Clone, Copy)]
struct RotationSelection {
    pressed: bool,
    direction: Direction,
}

impl Default for RotationSelection {
    fn default() -> Self {
        Self {
            pressed: false,
            direction: Direction::Clockwise,
        }
    }
}

fn bindings_editor(
    ui: &mut egui::Ui,
    bindings: &mut Bindings,
    prefix: String,
    selected_control: &mut usize,
    selected_rotation: &mut RotationSelection,
    applications: &mut ApplicationManager,
    language: Language,
) {
    ui.heading(tr(language, "Keys and knob"));
    ui.horizontal(|ui| {
        device_control_selector(ui, selected_control, language);
        ui.add_space(18.0);
        ui.vertical(|ui| {
            *selected_control = (*selected_control).min(4);
            ui.label(
                tr(language, "{} action")
                    .replace("{}", selected_control_name(language, *selected_control)),
            );
            let action = if *selected_control == 4 {
                &mut bindings.knob_press
            } else {
                &mut bindings.keys[*selected_control]
            };
            action_editor(
                ui,
                action,
                format!("{prefix}-control-{selected_control}"),
                applications,
                language,
            );
            ui.small(tr(
                language,
                "Click a device key or the center knob to edit its action.",
            ));
        });
    });
    ui.separator();
    ui.heading(tr(language, "Rotation"));
    rotation_selector(ui, selected_rotation, language);
    ui.group(|ui| {
        ui.label(selected_rotation_name(language, *selected_rotation));
        match (selected_rotation.pressed, selected_rotation.direction) {
            (false, Direction::Clockwise) => {
                action_editor(
                    ui,
                    &mut bindings.clockwise,
                    format!("{prefix}-clockwise"),
                    applications,
                    language,
                );
            }
            (false, Direction::CounterClockwise) => {
                action_editor(
                    ui,
                    &mut bindings.counter_clockwise,
                    format!("{prefix}-counter-clockwise"),
                    applications,
                    language,
                );
            }
            (true, Direction::Clockwise) => pressed_action_editor(
                ui,
                &mut bindings.pressed_clockwise,
                &bindings.clockwise,
                format!("{prefix}-pressed-clockwise"),
                applications,
                language,
            ),
            (true, Direction::CounterClockwise) => pressed_action_editor(
                ui,
                &mut bindings.pressed_counter_clockwise,
                &bindings.counter_clockwise,
                format!("{prefix}-pressed-counter-clockwise"),
                applications,
                language,
            ),
        }
    });
    ui.small(tr(language, "Select an arrow to edit that gesture. Knob-held arrows can use the normal action or a separate override."));
    ui.collapsing(tr(language, "Acceleration"), |ui| {
        let acceleration = &mut bindings.acceleration;
        ui.horizontal(|ui| {
            ui.label(tr(language, "Fast when interval is at most"));
            ui.add(
                egui::DragValue::new(&mut acceleration.fast_max_interval_ms)
                    .range(1..=1999)
                    .suffix(" ms"),
            );
        });
        ui.horizontal(|ui| {
            ui.label(tr(language, "Medium when interval is at most"));
            ui.add(
                egui::DragValue::new(&mut acceleration.medium_max_interval_ms)
                    .range(2..=2000)
                    .suffix(" ms"),
            );
        });
        ui.horizontal(|ui| {
            ui.label(tr(language, "Repeats: slow"));
            ui.add(egui::DragValue::new(&mut acceleration.slow_repeat).range(1..=64));
            ui.label(tr(language, "medium"));
            ui.add(egui::DragValue::new(&mut acceleration.medium_repeat).range(1..=64));
            ui.label(tr(language, "fast"));
            ui.add(egui::DragValue::new(&mut acceleration.fast_repeat).range(1..=64));
        });
        ui.small(tr(language, "A speed-specific rule below can emit a different action instead of only changing repeats."));
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.heading(tr(language, "Chord and speed rules"));
        if ui.button(tr(language, "Add rule")).clicked() {
            bindings.rotation_rules.push(RotationRule::default());
        }
    });
    let mut remove = None;
    for (index, rule) in bindings.rotation_rules.iter_mut().enumerate() {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(tr(language, "Name"));
                ui.text_edit_singleline(&mut rule.name);
                if ui.button(tr(language, "Remove")).clicked() {
                    remove = Some(index);
                }
            });
            ui.horizontal(|ui| {
                direction_editor(
                    ui,
                    &mut rule.direction,
                    format!("{prefix}-direction-{index}"),
                    language,
                );
                speed_band_editor(
                    ui,
                    &mut rule.band,
                    format!("{prefix}-band-{index}"),
                    language,
                );
            });
            ui.horizontal(|ui| {
                ui.label(tr(language, "Held keys"));
                for key in 0..4 {
                    let mask = 1 << key;
                    let mut held = rule.held_keys & mask != 0;
                    if ui
                        .checkbox(
                            &mut held,
                            tr(language, "Key {}").replace("{}", &(key + 1).to_string()),
                        )
                        .changed()
                    {
                        if held {
                            rule.held_keys |= mask;
                        } else {
                            rule.held_keys &= !mask;
                        }
                    }
                }
                ui.checkbox(&mut rule.knob_pressed, tr(language, "Knob held"));
            });
            action_editor(
                ui,
                &mut rule.action,
                format!("{prefix}-rule-action-{index}"),
                applications,
                language,
            );
            let mut override_repeat = rule.repeat.is_some();
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut override_repeat,
                    tr(language, "Override acceleration repeat"),
                );
                if override_repeat {
                    let repeat = rule.repeat.get_or_insert(1);
                    ui.add(egui::DragValue::new(repeat).range(1..=64));
                } else {
                    rule.repeat = None;
                }
            });
        });
    }
    if let Some(index) = remove {
        bindings.rotation_rules.remove(index);
    }
}

fn rotation_selection(index: usize) -> RotationSelection {
    RotationSelection {
        pressed: index >= 2,
        direction: if index.is_multiple_of(2) {
            Direction::Clockwise
        } else {
            Direction::CounterClockwise
        },
    }
}

fn selected_rotation_name(language: Language, selection: RotationSelection) -> &'static str {
    let key = match (selection.pressed, selection.direction) {
        (false, Direction::Clockwise) => "Turn clockwise",
        (false, Direction::CounterClockwise) => "Turn counterclockwise",
        (true, Direction::Clockwise) => "Hold knob + turn clockwise",
        (true, Direction::CounterClockwise) => "Hold knob + turn counterclockwise",
    };
    tr(language, key)
}

fn rotation_selector(ui: &mut egui::Ui, selected: &mut RotationSelection, language: Language) {
    const TILE_WIDTH: f32 = 90.0;
    let (response, painter) = ui.allocate_painter(
        egui::Vec2::new(TILE_WIDTH * 4.0, 136.0),
        egui::Sense::click(),
    );
    let rect = response.rect;
    let tile_rect = |index: usize| {
        egui::Rect::from_min_size(
            rect.min + egui::vec2(index as f32 * TILE_WIDTH + 2.0, 0.0),
            egui::vec2(TILE_WIDTH - 4.0, rect.height()),
        )
    };
    let selection_at = |point: egui::Pos2| {
        if !rect.contains(point) {
            return None;
        }
        let index = ((point.x - rect.left()) / TILE_WIDTH) as usize;
        (index < 4).then_some(index)
    };
    let hovered = response.hover_pos().and_then(selection_at);
    if response.clicked()
        && let Some(index) = response.interact_pointer_pos().and_then(selection_at)
    {
        *selected = rotation_selection(index);
    }
    for index in 0..4 {
        let selection = rotation_selection(index);
        let is_selected =
            selected.pressed == selection.pressed && selected.direction == selection.direction;
        let tile = tile_rect(index);
        let accent = egui::Color32::from_rgb(46, 128, 150);
        let fill = if is_selected {
            accent
        } else if hovered == Some(index) {
            egui::Color32::from_gray(62)
        } else {
            egui::Color32::from_gray(32)
        };
        let foreground = if is_selected {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_gray(190)
        };
        painter.rect_filled(tile, 9.0, fill);
        if is_selected {
            painter.rect_stroke(
                tile,
                9.0,
                egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 220, 235)),
                egui::StrokeKind::Outside,
            );
        }
        rotation_icon(
            &painter,
            egui::pos2(tile.center().x, tile.top() + 43.0),
            selection,
            foreground,
            fill,
        );
        painter.text(
            egui::pos2(tile.center().x, tile.top() + 101.0),
            egui::Align2::CENTER_CENTER,
            tr(
                language,
                match selection.direction {
                    Direction::Clockwise => "Clockwise",
                    Direction::CounterClockwise => "Counterclockwise",
                },
            ),
            egui::FontId::proportional(10.0),
            foreground,
        );
        painter.text(
            egui::pos2(tile.center().x, tile.top() + 120.0),
            egui::Align2::CENTER_CENTER,
            tr(
                language,
                if selection.pressed {
                    "Hold + turn"
                } else {
                    "Turn"
                },
            ),
            egui::FontId::proportional(10.0),
            foreground,
        );
    }
    if let Some(index) = hovered {
        response.on_hover_text(selected_rotation_name(language, rotation_selection(index)));
    }
}

fn rotation_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    selection: RotationSelection,
    foreground: egui::Color32,
    background: egui::Color32,
) {
    let start = 40.0_f32.to_radians();
    let sweep = 280.0_f32.to_radians();
    let points: Vec<egui::Pos2> = (0..=40)
        .map(|step| {
            let progress = step as f32 / 40.0;
            let angle = match selection.direction {
                Direction::Clockwise => start + sweep * progress,
                Direction::CounterClockwise => start + sweep * (1.0 - progress),
            };
            center + egui::vec2(angle.cos(), angle.sin()) * 31.0
        })
        .collect();
    let stroke = egui::Stroke::new(2.5, foreground);
    let end = points[points.len() - 1];
    let tangent = (end - points[points.len() - 2]).normalized();
    let normal = egui::vec2(-tangent.y, tangent.x);
    let arrow_base = end - tangent * 9.0;
    painter.line(points, stroke);
    painter.line(
        vec![arrow_base + normal * 5.0, end, arrow_base - normal * 5.0],
        stroke,
    );
    painter.circle_filled(center, 21.0, background);
    painter.circle_filled(
        center,
        18.0,
        if selection.pressed {
            egui::Color32::from_gray(36)
        } else {
            egui::Color32::from_gray(70)
        },
    );
    painter.circle_stroke(center, 18.0, egui::Stroke::new(1.5, foreground));
    if selection.pressed {
        painter.line_segment(
            [
                center + egui::vec2(0.0, -10.0),
                center + egui::vec2(0.0, 7.0),
            ],
            egui::Stroke::new(2.0, foreground),
        );
        painter.line(
            vec![
                center + egui::vec2(-5.0, 2.0),
                center + egui::vec2(0.0, 7.0),
                center + egui::vec2(5.0, 2.0),
            ],
            egui::Stroke::new(2.0, foreground),
        );
    } else {
        painter.line_segment(
            [
                center + egui::vec2(0.0, -13.0),
                center + egui::vec2(0.0, -7.0),
            ],
            egui::Stroke::new(2.0, foreground),
        );
    }
}

fn pressed_action_editor(
    ui: &mut egui::Ui,
    action: &mut Option<Action>,
    normal: &Action,
    id: String,
    applications: &mut ApplicationManager,
    language: Language,
) {
    let mut customized = action.is_some();
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(
                &mut customized,
                tr(language, "Use a separate pressed action"),
            )
            .changed()
        {
            *action = customized.then(|| normal.clone());
        }
        if !customized {
            ui.label(
                tr(language, "Using normal rotation: {}")
                    .replace("{}", &action_label(language, normal)),
            );
        }
    });
    if let Some(action) = action {
        action_editor(ui, action, id, applications, language);
        ui.small(tr(language, "Choose Disabled to suppress this pressed gesture, or enable an advanced rule below for chords and speed-specific actions."));
    }
}

fn action_editor(
    ui: &mut egui::Ui,
    action: &mut Action,
    id: impl Into<String>,
    applications: &mut ApplicationManager,
    language: Language,
) {
    let id = id.into();
    let t = |text| tr(language, text);
    if let Some(target) = applications.take_launch_selection(&id)
        && let Action::LaunchApplication { target: current } = action
    {
        *current = target;
    }
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt(&id)
            .selected_text(action_label(language, action))
            .show_ui(ui, |ui| {
                let mut option = |ui: &mut egui::Ui, label: &str, value: Action| {
                    if ui.selectable_label(false, label).clicked() {
                        *action = value;
                    }
                };
                ui.strong(t("Keyboard"));
                option(ui, t("Disabled"), Action::None);
                option(ui, t("Keystroke / key combination"), Action::keystroke("A"));
                ui.separator();
                ui.strong(t("Display and media"));
                option(ui, t("Brightness up"), Action::BrightnessUp);
                option(ui, t("Brightness down"), Action::BrightnessDown);
                option(ui, t("Volume up"), Action::VolumeUp);
                option(ui, t("Volume down"), Action::VolumeDown);
                option(ui, t("Mute"), Action::Mute);
                option(ui, t("Play/pause"), Action::PlayPause);
                option(
                    ui,
                    t(if cfg!(target_os = "macos") {
                        "Media stop (Windows/Linux)"
                    } else {
                        "Media stop"
                    }),
                    Action::MediaStop,
                );
                option(ui, t("Next track"), Action::NextTrack);
                option(ui, t("Previous track"), Action::PreviousTrack);
                ui.separator();
                ui.strong(t("Mouse"));
                option(
                    ui,
                    t("Mouse click"),
                    Action::MouseClick {
                        button: MouseButton::Left,
                        clicks: 1,
                    },
                );
                option(
                    ui,
                    t("Mouse wheel / scrolling"),
                    Action::Scroll {
                        horizontal: 0,
                        vertical: 1,
                    },
                );
                ui.separator();
                ui.strong(t("Applications and links"));
                option(
                    ui,
                    t("Launch application"),
                    Action::LaunchApplication {
                        target: String::new(),
                    },
                );
                option(
                    ui,
                    t("Open URL"),
                    Action::OpenUrl {
                        url: "https://".into(),
                    },
                );
                ui.separator();
                option(
                    ui,
                    t("tmux command"),
                    Action::Tmux {
                        operation: TmuxOperation::NextWindow,
                        fallback: None,
                    },
                );
            });
        match action {
            Action::Keystroke {
                key,
                control,
                shift,
                alt,
                meta,
            } => {
                ui.add(
                    egui::TextEdit::singleline(key)
                        .desired_width(65.0)
                        .hint_text(t("Key")),
                );
                ui.checkbox(control, "Ctrl");
                ui.checkbox(shift, "Shift");
                ui.checkbox(alt, "Alt");
                ui.checkbox(
                    meta,
                    if cfg!(target_os = "macos") {
                        "Cmd"
                    } else {
                        "Super"
                    },
                );
            }
            Action::MouseClick { button, clicks } => {
                egui::ComboBox::from_id_salt(format!("{id}-mouse-button"))
                    .selected_text(t(match button {
                        MouseButton::Left => "Left",
                        MouseButton::Right => "Right",
                        MouseButton::Middle => "Middle",
                        MouseButton::Back => "Back",
                        MouseButton::Forward => "Forward",
                    }))
                    .show_ui(ui, |ui| {
                        for (label, value) in [
                            ("Left", MouseButton::Left),
                            ("Right", MouseButton::Right),
                            ("Middle", MouseButton::Middle),
                            ("Back", MouseButton::Back),
                            ("Forward", MouseButton::Forward),
                        ] {
                            ui.selectable_value(button, value, t(label));
                        }
                    });
                ui.add(
                    egui::DragValue::new(clicks)
                        .range(1..=3)
                        .suffix(t(" clicks")),
                );
            }
            Action::LaunchApplication { target } => {
                ui.add(
                    egui::TextEdit::singleline(target)
                        .desired_width(190.0)
                        .hint_text(t("App, bundle ID, or path")),
                );
                if ui.button(t("Choose application")).clicked() {
                    applications.open_launch_picker(id.clone());
                }
            }
            Action::OpenUrl { url } => {
                ui.add(
                    egui::TextEdit::singleline(url)
                        .desired_width(250.0)
                        .hint_text("https://example.com"),
                );
            }
            Action::Scroll {
                horizontal,
                vertical,
            } => {
                ui.label(t("Horizontal"));
                ui.add(egui::DragValue::new(horizontal).range(-120..=120));
                ui.label(t("Vertical"));
                ui.add(egui::DragValue::new(vertical).range(-120..=120));
            }
            Action::Tmux {
                operation,
                fallback,
            } => {
                egui::ComboBox::from_id_salt(format!("{id}-operation"))
                    .selected_text(t(match operation {
                        TmuxOperation::SelectPane { direction } => match direction {
                            TmuxDirection::Left => "Select left pane",
                            TmuxDirection::Down => "Select pane below",
                            TmuxDirection::Right => "Select right pane",
                            TmuxDirection::Up => "Select pane above",
                        },
                        TmuxOperation::NextWindow => "Next window",
                        TmuxOperation::PreviousWindow => "Previous window",
                        TmuxOperation::LastWindow => "Last active window",
                    }))
                    .show_ui(ui, |ui| {
                        for (label, value) in [
                            (
                                "Select left pane",
                                TmuxOperation::SelectPane {
                                    direction: TmuxDirection::Left,
                                },
                            ),
                            (
                                "Select pane below",
                                TmuxOperation::SelectPane {
                                    direction: TmuxDirection::Down,
                                },
                            ),
                            (
                                "Select right pane",
                                TmuxOperation::SelectPane {
                                    direction: TmuxDirection::Right,
                                },
                            ),
                            (
                                "Select pane above",
                                TmuxOperation::SelectPane {
                                    direction: TmuxDirection::Up,
                                },
                            ),
                            ("Next window", TmuxOperation::NextWindow),
                            ("Previous window", TmuxOperation::PreviousWindow),
                            ("Last active window", TmuxOperation::LastWindow),
                        ] {
                            ui.selectable_value(operation, value, t(label));
                        }
                    });
                let mut has_fallback = fallback.is_some();
                if ui
                    .checkbox(&mut has_fallback, t("Fallback without tmux"))
                    .changed()
                {
                    *fallback = has_fallback.then(|| Box::new(Action::None));
                }
                if let Some(fallback) = fallback {
                    action_editor(
                        ui,
                        fallback.as_mut(),
                        format!("{id}-fallback"),
                        applications,
                        language,
                    );
                }
            }
            _ => {}
        }
    });
}

fn direction_editor(
    ui: &mut egui::Ui,
    direction: &mut Option<Direction>,
    id: String,
    language: Language,
) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(tr(
            language,
            match direction {
                None => "Both directions",
                Some(Direction::Clockwise) => "Clockwise",
                Some(Direction::CounterClockwise) => "Counterclockwise",
            },
        ))
        .show_ui(ui, |ui| {
            ui.selectable_value(direction, None, tr(language, "Both directions"));
            ui.selectable_value(
                direction,
                Some(Direction::Clockwise),
                tr(language, "Clockwise"),
            );
            ui.selectable_value(
                direction,
                Some(Direction::CounterClockwise),
                tr(language, "Counterclockwise"),
            );
        });
}

fn speed_band_editor(ui: &mut egui::Ui, band: &mut SpeedBand, id: String, language: Language) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(tr(
            language,
            match band {
                SpeedBand::Any => "Any speed",
                SpeedBand::Slow => "Slow",
                SpeedBand::Medium => "Medium",
                SpeedBand::Fast => "Fast",
            },
        ))
        .show_ui(ui, |ui| {
            ui.selectable_value(band, SpeedBand::Any, tr(language, "Any speed"));
            ui.selectable_value(band, SpeedBand::Slow, tr(language, "Slow"));
            ui.selectable_value(band, SpeedBand::Medium, tr(language, "Medium"));
            ui.selectable_value(band, SpeedBand::Fast, tr(language, "Fast"));
        });
}
