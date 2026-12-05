use anyhow::{Result, anyhow};
use eframe::egui;
use hagibis_core::application::ActiveApplication;
use hagibis_core::config::{
    Action, ApplicationProfile, Bindings, Config, Direction, RotationRule, SpeedBand,
    TmuxDirection, TmuxOperation, config_path,
};
use hagibis_core::runtime::{Driver, RuntimeEvent};
use std::collections::VecDeque;
use std::time::Duration;

pub fn run(config: Config) -> Result<()> {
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
        Box::new(move |_| {
            Ok(Box::new(SettingsApp {
                config,
                driver,
                receiver,
                running: false,
                logs: VecDeque::new(),
                error: None,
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
    driver: Driver,
    receiver: std::sync::mpsc::Receiver<RuntimeEvent>,
    running: bool,
    logs: VecDeque<String>,
    error: Option<String>,
    selected_profile: Option<usize>,
    selected_control: usize,
    selected_rotation: RotationSelection,
    active_application: Option<ActiveApplication>,
    led_effect: Option<u8>,
    led_effect_input: u8,
}

impl SettingsApp {
    fn poll_events(&mut self) {
        while let Ok(event) = self.receiver.try_recv() {
            match event {
                RuntimeEvent::Active(active) => {
                    self.running = active;
                    self.push_log(if active {
                        "Custom mode started"
                    } else {
                        "Custom mode stopped"
                    });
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
                    self.push_log("Firmware restoration failed");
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
                self.push_log("Settings saved and applied");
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
            Err(error) => self.error = Some(format!("cannot read LED effect: {error:#}")),
        }
    }

    fn set_led_effect(&mut self, effect: u8) {
        match self.driver.set_led_effect(effect) {
            Ok(actual) => {
                self.led_effect = Some(actual);
                self.led_effect_input = actual;
                self.error = None;
                let message = if actual == 0 {
                    "LED turned off".to_owned()
                } else {
                    format!("LED effect {actual} applied")
                };
                self.push_log(&message);
            }
            Err(error) => self.error = Some(format!("cannot set LED effect: {error:#}")),
        }
    }

    fn application_summary(&self, ui: &mut egui::Ui) {
        if let Some(application) = &self.active_application {
            ui.horizontal_wrapped(|ui| {
                ui.label("Foreground application:");
                ui.strong(&application.name);
                if let Some(bundle_id) = &application.bundle_id {
                    ui.small(bundle_id);
                }
                let profile = self
                    .config
                    .profile_for(Some(application))
                    .map(|index| self.config.profiles[index].name.as_str())
                    .unwrap_or("Global");
                ui.label(format!("→ {profile}"));
            });
        } else if cfg!(target_os = "linux") {
            ui.small("Foreground app unavailable. App profiles require X11/XWayland; native Wayland has no universal foreground-app API.");
        } else {
            ui.small("Detecting the foreground application…");
        }
    }

    fn profile_selector(&mut self, ui: &mut egui::Ui) {
        if self
            .selected_profile
            .is_some_and(|index| index >= self.config.profiles.len())
        {
            self.selected_profile = None;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label("Editing:");
            let selected_name = self
                .selected_profile
                .map(|index| self.config.profiles[index].name.clone())
                .unwrap_or_else(|| "Global (all applications)".into());
            egui::ComboBox::from_id_salt("profile-selector")
                .selected_text(selected_name)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.selected_profile, None, "Global");
                    for (index, profile) in self.config.profiles.iter().enumerate() {
                        ui.selectable_value(&mut self.selected_profile, Some(index), &profile.name);
                    }
                });
            if ui.button("Add profile").clicked() {
                let mut profile = ApplicationProfile::default();
                if let Some(application) = &self.active_application {
                    profile.name = format!("{} profile", application.name);
                    profile.applications = vec![application_identifier(application)];
                }
                self.config.profiles.push(profile);
                self.selected_profile = Some(self.config.profiles.len() - 1);
            }
            if ui.button("Ghostty + tmux preset").clicked() {
                self.config
                    .profiles
                    .push(ApplicationProfile::ghostty_tmux());
                self.selected_profile = Some(self.config.profiles.len() - 1);
            }
        });
        if let Some(index) = self.selected_profile {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(index > 0, egui::Button::new("Move up"))
                    .clicked()
                {
                    self.config.profiles.swap(index, index - 1);
                    self.selected_profile = Some(index - 1);
                }
                if ui
                    .add_enabled(
                        index + 1 < self.config.profiles.len(),
                        egui::Button::new("Move down"),
                    )
                    .clicked()
                {
                    self.config.profiles.swap(index, index + 1);
                    self.selected_profile = Some(index + 1);
                }
                if ui.button("Remove profile").clicked() {
                    self.config.profiles.remove(index);
                    self.selected_profile = None;
                }
            });
        }
        ui.small("Profiles are checked from top to bottom. Global bindings apply when none match.");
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
                    ("CUSTOM MODE", egui::Color32::from_rgb(40, 180, 100))
                } else {
                    ("PASS THROUGH", egui::Color32::GRAY)
                };
                ui.colored_label(color, label);
                if ui
                    .button(if self.running { "Stop" } else { "Start" })
                    .clicked()
                {
                    self.toggle_running();
                }
                if ui.button("Save & apply").clicked() {
                    self.save();
                }
            });
        });
        egui::Panel::bottom("log").show(ui, |ui| {
            if let Some(error) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
            ui.label("Recent actions");
            for log in self.logs.iter().rev().take(5) {
                ui.small(log);
            }
            if let Ok(path) = config_path() {
                ui.small(format!("Settings: {}", path.display()));
            }
        });
        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                self.application_summary(ui);
                ui.separator();
                self.profile_selector(ui);
                if let Some(index) = self.selected_profile {
                    let application = self.active_application.clone();
                    profile_editor(
                        ui,
                        &mut self.config.profiles[index],
                        application.as_ref(),
                        index,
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
                    );
                } else {
                    bindings_editor(
                        ui,
                        &mut self.config.bindings,
                        "global".into(),
                        &mut self.selected_control,
                        &mut self.selected_rotation,
                    );
                }
                ui.separator();
                ui.heading("LED");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Current:");
                    ui.strong(match self.led_effect {
                        Some(effect) => led_effect_label(effect),
                        None => "Not read".into(),
                    });
                    if ui.button("Refresh").clicked() {
                        self.refresh_led_effect();
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Turn off").clicked() {
                        self.set_led_effect(0);
                    }
                    egui::ComboBox::from_id_salt("led-effect-selector")
                        .selected_text(led_effect_label(self.led_effect_input))
                        .show_ui(ui, |ui| {
                            for effect in 1..=8 {
                                ui.selectable_value(
                                    &mut self.led_effect_input,
                                    effect,
                                    led_effect_label(effect),
                                );
                            }
                        });
                    if ui.button("Apply effect").clicked() {
                        self.set_led_effect(self.led_effect_input);
                    }
                });
                ui.small("Effects 1–8 are verified RGB modes. Effect 0 and values above 8 turn the light off. Names are descriptive, not official. Changes are read back from the device.");
                ui.small("Hardware alternative: hold the bottom-left key for 3 seconds to toggle the light, or the bottom-right key for 3 seconds to select the next effect.");
            });
        });
    }
}

fn led_effect_label(effect: u8) -> String {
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

fn application_identifier(application: &ActiveApplication) -> String {
    application.bundle_id.clone().unwrap_or_else(|| {
        std::path::Path::new(&application.executable)
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or(&application.name)
            .to_owned()
    })
}

fn profile_editor(
    ui: &mut egui::Ui,
    profile: &mut ApplicationProfile,
    active_application: Option<&ActiveApplication>,
    index: usize,
) {
    ui.group(|ui| {
        ui.horizontal(|ui| {
            ui.label("Profile name");
            ui.text_edit_singleline(&mut profile.name);
            ui.checkbox(&mut profile.enabled, "Enabled");
        });
        ui.label(
            "Match application name, executable, or macOS bundle ID (exact, case-insensitive):",
        );
        let mut remove = None;
        for (match_index, application) in profile.applications.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(application)
                        .id_salt(format!("profile-{index}-match-{match_index}"))
                        .desired_width(330.0),
                );
                if ui.button("Remove").clicked() {
                    remove = Some(match_index);
                }
            });
        }
        if let Some(index) = remove {
            profile.applications.remove(index);
        }
        ui.horizontal(|ui| {
            if ui.button("Add match").clicked() {
                profile.applications.push(String::new());
            }
            if ui
                .add_enabled(
                    active_application.is_some(),
                    egui::Button::new("Use foreground app"),
                )
                .clicked()
                && let Some(application) = active_application
            {
                let identifier = application_identifier(application);
                if !profile.applications.contains(&identifier) {
                    profile.applications.push(identifier);
                }
            }
        });
    });
}

fn selected_control_name(control: usize) -> &'static str {
    match control {
        0 => "Top-left key",
        1 => "Bottom-left key",
        2 => "Bottom-right key",
        3 => "Top-right key",
        _ => "Knob press",
    }
}

fn device_control_selector(ui: &mut egui::Ui, selected: &mut usize) {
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
        "PRESS",
        egui::FontId::proportional(13.0),
        egui::Color32::WHITE,
    );
    if let Some(control) = hovered {
        response.on_hover_text(selected_control_name(control));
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
) {
    ui.heading("Keys and knob");
    ui.horizontal(|ui| {
        device_control_selector(ui, selected_control);
        ui.add_space(18.0);
        ui.vertical(|ui| {
            *selected_control = (*selected_control).min(4);
            ui.label(format!(
                "{} action",
                selected_control_name(*selected_control)
            ));
            let action = if *selected_control == 4 {
                &mut bindings.knob_press
            } else {
                &mut bindings.keys[*selected_control]
            };
            action_editor(ui, action, format!("{prefix}-control-{selected_control}"));
            ui.small("Click a device key or the center knob to edit its action.");
        });
    });
    ui.separator();
    ui.heading("Rotation");
    rotation_selector(ui, selected_rotation);
    ui.group(|ui| {
        ui.label(selected_rotation_name(*selected_rotation));
        match (selected_rotation.pressed, selected_rotation.direction) {
            (false, Direction::Clockwise) => {
                action_editor(ui, &mut bindings.clockwise, format!("{prefix}-clockwise"));
            }
            (false, Direction::CounterClockwise) => {
                action_editor(
                    ui,
                    &mut bindings.counter_clockwise,
                    format!("{prefix}-counter-clockwise"),
                );
            }
            (true, Direction::Clockwise) => pressed_action_editor(
                ui,
                &mut bindings.pressed_clockwise,
                &bindings.clockwise,
                format!("{prefix}-pressed-clockwise"),
            ),
            (true, Direction::CounterClockwise) => pressed_action_editor(
                ui,
                &mut bindings.pressed_counter_clockwise,
                &bindings.counter_clockwise,
                format!("{prefix}-pressed-counter-clockwise"),
            ),
        }
    });
    ui.small("Select an arrow to edit that gesture. Knob-held arrows can use the normal action or a separate override.");
    ui.collapsing("Acceleration", |ui| {
        let acceleration = &mut bindings.acceleration;
        ui.horizontal(|ui| {
            ui.label("Fast when interval is at most");
            ui.add(
                egui::DragValue::new(&mut acceleration.fast_max_interval_ms)
                    .range(1..=1999)
                    .suffix(" ms"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Medium when interval is at most");
            ui.add(
                egui::DragValue::new(&mut acceleration.medium_max_interval_ms)
                    .range(2..=2000)
                    .suffix(" ms"),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Repeats: slow");
            ui.add(egui::DragValue::new(&mut acceleration.slow_repeat).range(1..=64));
            ui.label("medium");
            ui.add(egui::DragValue::new(&mut acceleration.medium_repeat).range(1..=64));
            ui.label("fast");
            ui.add(egui::DragValue::new(&mut acceleration.fast_repeat).range(1..=64));
        });
        ui.small("A speed-specific rule below can emit a different action instead of only changing repeats.");
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.heading("Chord and speed rules");
        if ui.button("Add rule").clicked() {
            bindings.rotation_rules.push(RotationRule::default());
        }
    });
    let mut remove = None;
    for (index, rule) in bindings.rotation_rules.iter_mut().enumerate() {
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.text_edit_singleline(&mut rule.name);
                if ui.button("Remove").clicked() {
                    remove = Some(index);
                }
            });
            ui.horizontal(|ui| {
                direction_editor(
                    ui,
                    &mut rule.direction,
                    format!("{prefix}-direction-{index}"),
                );
                speed_band_editor(ui, &mut rule.band, format!("{prefix}-band-{index}"));
            });
            ui.horizontal(|ui| {
                ui.label("Held keys");
                for key in 0..4 {
                    let mask = 1 << key;
                    let mut held = rule.held_keys & mask != 0;
                    if ui.checkbox(&mut held, format!("Key {}", key + 1)).changed() {
                        if held {
                            rule.held_keys |= mask;
                        } else {
                            rule.held_keys &= !mask;
                        }
                    }
                }
                ui.checkbox(&mut rule.knob_pressed, "Knob held");
            });
            action_editor(
                ui,
                &mut rule.action,
                format!("{prefix}-rule-action-{index}"),
            );
            let mut override_repeat = rule.repeat.is_some();
            ui.horizontal(|ui| {
                ui.checkbox(&mut override_repeat, "Override acceleration repeat");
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

fn selected_rotation_name(selection: RotationSelection) -> &'static str {
    match (selection.pressed, selection.direction) {
        (false, Direction::Clockwise) => "Turn clockwise",
        (false, Direction::CounterClockwise) => "Turn counterclockwise",
        (true, Direction::Clockwise) => "Hold knob + turn clockwise",
        (true, Direction::CounterClockwise) => "Hold knob + turn counterclockwise",
    }
}

fn rotation_selector(ui: &mut egui::Ui, selected: &mut RotationSelection) {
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
            match selection.direction {
                Direction::Clockwise => "Clockwise",
                Direction::CounterClockwise => "Counterclockwise",
            },
            egui::FontId::proportional(11.0),
            foreground,
        );
        painter.text(
            egui::pos2(tile.center().x, tile.top() + 120.0),
            egui::Align2::CENTER_CENTER,
            if selection.pressed {
                "Hold + turn"
            } else {
                "Turn"
            },
            egui::FontId::proportional(11.0),
            foreground,
        );
    }
    if let Some(index) = hovered {
        response.on_hover_text(selected_rotation_name(rotation_selection(index)));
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
) {
    let mut customized = action.is_some();
    ui.horizontal_wrapped(|ui| {
        if ui
            .checkbox(&mut customized, "Use a separate pressed action")
            .changed()
        {
            *action = customized.then(|| normal.clone());
        }
        if !customized {
            ui.label(format!("Using normal rotation: {}", normal.label()));
        }
    });
    if let Some(action) = action {
        action_editor(ui, action, id);
        ui.small("Choose Disabled to suppress this pressed gesture, or enable an advanced rule below for chords and speed-specific actions.");
    }
}

fn action_editor(ui: &mut egui::Ui, action: &mut Action, id: impl Into<String>) {
    let id = id.into();
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt(&id)
            .selected_text(action.label())
            .show_ui(ui, |ui| {
                for (label, value) in [
                    ("Disabled", Action::None),
                    ("Keystroke", Action::keystroke("A")),
                    ("Volume up", Action::VolumeUp),
                    ("Volume down", Action::VolumeDown),
                    ("Mute", Action::Mute),
                    ("Play/pause", Action::PlayPause),
                    ("Next track", Action::NextTrack),
                    ("Previous track", Action::PreviousTrack),
                    (
                        "Scroll",
                        Action::Scroll {
                            horizontal: 0,
                            vertical: 1,
                        },
                    ),
                    (
                        "tmux command",
                        Action::Tmux {
                            operation: TmuxOperation::NextWindow,
                            fallback: None,
                        },
                    ),
                ] {
                    if ui.selectable_label(false, label).clicked() {
                        *action = value;
                    }
                }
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
                        .hint_text("Key"),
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
            Action::Scroll {
                horizontal,
                vertical,
            } => {
                ui.label("Horizontal");
                ui.add(egui::DragValue::new(horizontal).range(-120..=120));
                ui.label("Vertical");
                ui.add(egui::DragValue::new(vertical).range(-120..=120));
            }
            Action::Tmux {
                operation,
                fallback,
            } => {
                egui::ComboBox::from_id_salt(format!("{id}-operation"))
                    .selected_text(match operation {
                        TmuxOperation::SelectPane { direction } => match direction {
                            TmuxDirection::Left => "Select left pane",
                            TmuxDirection::Down => "Select pane below",
                            TmuxDirection::Right => "Select right pane",
                            TmuxDirection::Up => "Select pane above",
                        },
                        TmuxOperation::NextWindow => "Next window",
                        TmuxOperation::PreviousWindow => "Previous window",
                        TmuxOperation::LastWindow => "Last active window",
                    })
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
                            ui.selectable_value(operation, value, label);
                        }
                    });
                let mut has_fallback = fallback.is_some();
                if ui
                    .checkbox(&mut has_fallback, "Fallback without tmux")
                    .changed()
                {
                    *fallback = has_fallback.then(|| Box::new(Action::None));
                }
                if let Some(fallback) = fallback {
                    action_editor(ui, fallback.as_mut(), format!("{id}-fallback"));
                }
            }
            _ => {}
        }
    });
}

fn direction_editor(ui: &mut egui::Ui, direction: &mut Option<Direction>, id: String) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(match direction {
            None => "Both directions",
            Some(Direction::Clockwise) => "Clockwise",
            Some(Direction::CounterClockwise) => "Counterclockwise",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(direction, None, "Both directions");
            ui.selectable_value(direction, Some(Direction::Clockwise), "Clockwise");
            ui.selectable_value(
                direction,
                Some(Direction::CounterClockwise),
                "Counterclockwise",
            );
        });
}

fn speed_band_editor(ui: &mut egui::Ui, band: &mut SpeedBand, id: String) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(match band {
            SpeedBand::Any => "Any speed",
            SpeedBand::Slow => "Slow",
            SpeedBand::Medium => "Medium",
            SpeedBand::Fast => "Fast",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(band, SpeedBand::Any, "Any speed");
            ui.selectable_value(band, SpeedBand::Slow, "Slow");
            ui.selectable_value(band, SpeedBand::Medium, "Medium");
            ui.selectable_value(band, SpeedBand::Fast, "Fast");
        });
}
