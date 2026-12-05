use crate::config::{Action, Config, Direction, RotationRule, SpeedBand, config_path};
use crate::runtime::{Driver, RuntimeEvent};
use anyhow::{Result, anyhow};
use eframe::egui;
use std::collections::VecDeque;
use std::time::Duration;

pub fn run(config: Config) -> Result<()> {
    let (events, receiver) = std::sync::mpsc::channel();
    let driver = Driver::new(config.clone(), events)?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([860.0, 900.0])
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
}

impl eframe::App for SettingsApp {
    fn update(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_events();
        egui::TopBottomPanel::top("header").show(context, |ui| {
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
        egui::TopBottomPanel::bottom("log").show(context, |ui| {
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
        egui::CentralPanel::default().show(context, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Keys and knob");
                for (index, label) in ["Key 1", "Key 2", "Key 3", "Key 4"].iter().enumerate() {
                    ui.group(|ui| {
                        ui.label(*label);
                        action_editor(ui, &mut self.config.keys[index], format!("key-{index}"));
                    });
                }
                ui.group(|ui| {
                    ui.label("Knob press");
                    action_editor(ui, &mut self.config.knob_press, "knob-press");
                });
                ui.separator();
                ui.heading("Rotation");
                ui.group(|ui| {
                    ui.label("Clockwise");
                    action_editor(ui, &mut self.config.clockwise, "clockwise");
                });
                ui.group(|ui| {
                    ui.label("Counterclockwise");
                    action_editor(ui, &mut self.config.counter_clockwise, "counter-clockwise");
                });
                ui.collapsing("Acceleration", |ui| {
                    let acceleration = &mut self.config.acceleration;
                    ui.horizontal(|ui| {
                        ui.label("Fast when interval is at most");
                        ui.add(egui::DragValue::new(&mut acceleration.fast_max_interval_ms).range(1..=1999).suffix(" ms"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Medium when interval is at most");
                        ui.add(egui::DragValue::new(&mut acceleration.medium_max_interval_ms).range(2..=2000).suffix(" ms"));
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
                        self.config.rotation_rules.push(RotationRule::default());
                    }
                });
                let mut remove = None;
                for (index, rule) in self.config.rotation_rules.iter_mut().enumerate() {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            ui.label("Name");
                            ui.text_edit_singleline(&mut rule.name);
                            if ui.button("Remove").clicked() {
                                remove = Some(index);
                            }
                        });
                        ui.horizontal(|ui| {
                            direction_editor(ui, &mut rule.direction, index);
                            speed_band_editor(ui, &mut rule.band, index);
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
                        action_editor(ui, &mut rule.action, format!("rule-action-{index}"));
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
                    self.config.rotation_rules.remove(index);
                }
                ui.separator();
                ui.heading("LED (hardware controlled)");
                ui.label("Hold the bottom-left key for 3 seconds to turn the light on or off.");
                ui.label("Hold the bottom-right key for 3 seconds to change the RGB lighting mode.");
                ui.small("These gestures work during custom mode. No direct software LED command has been verified.");
            });
        });
        context.request_repaint_after(Duration::from_millis(250));
    }
}

fn action_editor(ui: &mut egui::Ui, action: &mut Action, id: impl std::hash::Hash) {
    ui.horizontal(|ui| {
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
            _ => {}
        }
    });
}

fn direction_editor(ui: &mut egui::Ui, direction: &mut Option<Direction>, index: usize) {
    egui::ComboBox::from_id_salt(format!("rule-direction-{index}"))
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

fn speed_band_editor(ui: &mut egui::Ui, band: &mut SpeedBand, index: usize) {
    egui::ComboBox::from_id_salt(format!("rule-band-{index}"))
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
