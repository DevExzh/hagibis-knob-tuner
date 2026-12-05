use eframe::egui;
use hagibis_core::application::{
    ActiveApplication, ApplicationChoice, available, is_terminal_identifier,
};
use hagibis_core::config::ApplicationProfile;

#[derive(Clone, Copy)]
enum PickerTarget {
    NewProfile,
    SelectedProfile,
}

pub struct ApplicationManager {
    catalog: Vec<ApplicationChoice>,
    search: String,
    picker: Option<PickerTarget>,
}

impl ApplicationManager {
    pub fn new() -> Self {
        Self {
            catalog: available(),
            search: String::new(),
            picker: None,
        }
    }

    pub fn profile_selector(
        &mut self,
        ui: &mut egui::Ui,
        profiles: &mut Vec<ApplicationProfile>,
        selected_profile: &mut Option<usize>,
    ) {
        if selected_profile.is_some_and(|index| index >= profiles.len()) {
            *selected_profile = None;
        }
        ui.heading("Applications");
        egui::ScrollArea::horizontal()
            .max_height(82.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if application_card(
                        ui,
                        "All apps",
                        "Global rules",
                        "ALL",
                        selected_profile.is_none(),
                        true,
                    )
                    .clicked()
                    {
                        *selected_profile = None;
                    }
                    for (index, profile) in profiles.iter().enumerate() {
                        let initial = profile
                            .name
                            .chars()
                            .next()
                            .map(|initial| initial.to_uppercase().collect::<String>())
                            .unwrap_or_else(|| "A".into());
                        let subtitle = if !profile.enabled {
                            "Disabled"
                        } else if profile.is_terminal() {
                            "Terminal"
                        } else {
                            "Application"
                        };
                        if application_card(
                            ui,
                            &profile.name,
                            subtitle,
                            &initial,
                            *selected_profile == Some(index),
                            profile.enabled,
                        )
                        .clicked()
                        {
                            *selected_profile = Some(index);
                        }
                    }
                    if application_card(ui, "Add application", "New profile", "+", false, true)
                        .clicked()
                    {
                        self.search.clear();
                        self.picker = Some(PickerTarget::NewProfile);
                    }
                });
            });
        if let Some(index) = *selected_profile {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(index > 0, egui::Button::new("Move left"))
                    .clicked()
                {
                    profiles.swap(index, index - 1);
                    *selected_profile = Some(index - 1);
                }
                if ui
                    .add_enabled(index + 1 < profiles.len(), egui::Button::new("Move right"))
                    .clicked()
                {
                    profiles.swap(index, index + 1);
                    *selected_profile = Some(index + 1);
                }
                if ui.button("Remove profile").clicked() {
                    profiles.remove(index);
                    *selected_profile = None;
                }
            });
        }
        ui.small("Choose an application to edit its rules. Profiles are matched from left to right; Global is the fallback.");
    }

    pub fn profile_editor(
        &mut self,
        ui: &mut egui::Ui,
        profile: &mut ApplicationProfile,
        active_application: Option<&ActiveApplication>,
    ) {
        let mut remove = None;
        let mut apply_tmux = false;
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label("Profile name");
                ui.text_edit_singleline(&mut profile.name);
                ui.checkbox(&mut profile.enabled, "Enabled");
            });
            ui.label("Apply these rules to:");
            ui.horizontal_wrapped(|ui| {
                for (match_index, identifier) in profile.applications.iter().enumerate() {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(self.display_name(identifier));
                            if ui
                                .add_enabled(
                                    profile.applications.len() > 1,
                                    egui::Button::new("×").small(),
                                )
                                .on_hover_text("Remove application")
                                .clicked()
                            {
                                remove = Some(match_index);
                            }
                        });
                    });
                }
                if ui.button("Add application").clicked() {
                    self.search.clear();
                    self.picker = Some(PickerTarget::SelectedProfile);
                }
                if ui
                    .add_enabled(
                        active_application.is_some(),
                        egui::Button::new("Use foreground"),
                    )
                    .clicked()
                    && let Some(application) = active_application
                {
                    let choice = ApplicationChoice::from(application);
                    if !profile.applications.contains(&choice.identifier) {
                        profile.applications.push(choice.identifier);
                    }
                    if choice.terminal {
                        profile.terminal = true;
                    }
                }
            });
            ui.horizontal(|ui| {
                if profile
                    .applications
                    .iter()
                    .any(|identifier| is_terminal_identifier(identifier))
                {
                    ui.label("Terminal application detected");
                } else {
                    ui.checkbox(&mut profile.terminal, "Terminal application");
                }
            });
            if profile.is_terminal() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.strong("tmux navigation");
                        ui.small("Keys select panes · rotation switches windows · knob press selects the last window");
                    });
                    if ui.button("Apply tmux preset").clicked() {
                        apply_tmux = true;
                    }
                });
                ui.small("The preset updates basic bindings and repeat counts. Advanced chord, speed, and pressed-rotation rules are preserved.");
            }
        });
        if let Some(index) = remove {
            profile.applications.remove(index);
        }
        if apply_tmux {
            profile.apply_tmux_preset();
        }
    }

    pub fn show_picker(
        &mut self,
        context: &egui::Context,
        profiles: &mut Vec<ApplicationProfile>,
        selected_profile: &mut Option<usize>,
        active_application: Option<&ActiveApplication>,
    ) {
        self.merge_foreground(active_application);
        let Some(target) = self.picker else {
            return;
        };
        let mut open = true;
        let mut selection = None;
        let mut refresh = false;
        egui::Window::new(match target {
            PickerTarget::NewProfile => "Add application profile",
            PickerTarget::SelectedProfile => "Add application to profile",
        })
        .id(egui::Id::unique("application-picker"))
        .collapsible(false)
        .resizable(true)
        .default_size([500.0, 540.0])
        .open(&mut open)
        .show(context, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .desired_width(350.0)
                        .hint_text("Search applications"),
                );
                if ui.button("Refresh").clicked() {
                    refresh = true;
                }
            });
            if let Some(application) = active_application {
                let choice = ApplicationChoice::from(application);
                if ui.button(format!("Use foreground: {}", choice.name)).clicked() {
                    selection = Some((choice, false));
                }
            }
            if cfg!(target_os = "windows") {
                ui.small("Running applications are listed. Use a custom executable name below for another app.");
            } else {
                ui.small("Select an installed application, or enter a custom identifier below.");
            }
            ui.separator();
            let search = self.search.trim().to_lowercase();
            let matches: Vec<&ApplicationChoice> = self
                .catalog
                .iter()
                .filter(|application| {
                    search.is_empty()
                        || application.name.to_lowercase().contains(&search)
                        || application.identifier.to_lowercase().contains(&search)
                        || application.executable.to_lowercase().contains(&search)
                })
                .take(100)
                .collect();
            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if matches.is_empty() {
                        ui.label("No matching applications");
                    }
                    for application in matches {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(&application.name);
                                    if application.terminal {
                                        ui.small("Terminal");
                                    }
                                });
                                ui.small(&application.identifier);
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Add").clicked() {
                                        selection = Some((application.clone(), false));
                                    }
                                    if application.terminal
                                        && ui.button("Add + tmux").clicked()
                                    {
                                        selection = Some((application.clone(), true));
                                    }
                                },
                            );
                        });
                        ui.separator();
                    }
                });
            let custom = self.search.trim().to_owned();
            if !custom.is_empty()
                && ui
                    .button(format!("Add “{custom}” as a custom application"))
                    .clicked()
            {
                let choice = ApplicationChoice::new(custom.clone(), custom, None);
                selection = Some((choice, false));
            }
        });
        if refresh {
            self.catalog = available();
            self.merge_foreground(active_application);
        }
        if !open {
            self.picker = None;
        }
        if let Some((application, tmux)) = selection {
            self.add_application(application, tmux, target, profiles, selected_profile);
        }
    }

    fn add_application(
        &mut self,
        application: ApplicationChoice,
        tmux: bool,
        target: PickerTarget,
        profiles: &mut Vec<ApplicationProfile>,
        selected_profile: &mut Option<usize>,
    ) {
        match target {
            PickerTarget::NewProfile => {
                let profile = if tmux {
                    ApplicationProfile::terminal_tmux(&application)
                } else {
                    ApplicationProfile::for_application(&application)
                };
                profiles.push(profile);
                *selected_profile = Some(profiles.len() - 1);
            }
            PickerTarget::SelectedProfile => {
                let Some(profile) = selected_profile.and_then(|index| profiles.get_mut(index))
                else {
                    self.picker = None;
                    return;
                };
                if !profile.applications.contains(&application.identifier) {
                    profile.applications.push(application.identifier);
                }
                if application.terminal {
                    profile.terminal = true;
                }
                if tmux {
                    profile.apply_tmux_preset();
                }
            }
        }
        self.picker = None;
    }

    fn merge_foreground(&mut self, active_application: Option<&ActiveApplication>) {
        let Some(application) = active_application else {
            return;
        };
        let choice = ApplicationChoice::from(application);
        if !self.catalog.iter().any(|application| {
            application
                .identifier
                .eq_ignore_ascii_case(&choice.identifier)
        }) {
            self.catalog.push(choice);
            self.catalog
                .sort_by_key(|application| application.name.to_lowercase());
        }
    }

    fn display_name(&self, identifier: &str) -> String {
        self.catalog
            .iter()
            .find(|application| application.identifier.eq_ignore_ascii_case(identifier))
            .map(|application| application.name.clone())
            .unwrap_or_else(|| identifier.to_owned())
    }
}

fn application_card(
    ui: &mut egui::Ui,
    name: &str,
    subtitle: &str,
    icon: &str,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let (response, painter) = ui.allocate_painter(egui::vec2(142.0, 64.0), egui::Sense::click());
    let fill = if selected {
        egui::Color32::from_rgb(46, 128, 150)
    } else if response.hovered() {
        egui::Color32::from_gray(62)
    } else {
        egui::Color32::from_gray(32)
    };
    let foreground = if enabled || selected {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_gray(130)
    };
    painter.rect_filled(response.rect, 9.0, fill);
    if selected {
        painter.rect_stroke(
            response.rect,
            9.0,
            egui::Stroke::new(2.0, egui::Color32::from_rgb(100, 220, 235)),
            egui::StrokeKind::Outside,
        );
    }
    let icon_center = response.rect.left_center() + egui::vec2(27.0, 0.0);
    painter.circle_filled(icon_center, 18.0, egui::Color32::from_black_alpha(70));
    painter.circle_stroke(icon_center, 18.0, egui::Stroke::new(1.0, foreground));
    painter.text(
        icon_center,
        egui::Align2::CENTER_CENTER,
        if icon == "ALL" { "ALL" } else { icon },
        egui::FontId::proportional(if icon == "ALL" { 9.0 } else { 18.0 }),
        foreground,
    );
    let mut shortened: String = name.chars().take(15).collect();
    if name.chars().count() > 15 {
        shortened.push('…');
    }
    painter.text(
        response.rect.left_top() + egui::vec2(53.0, 19.0),
        egui::Align2::LEFT_CENTER,
        shortened,
        egui::FontId::proportional(12.0),
        foreground,
    );
    painter.text(
        response.rect.left_top() + egui::vec2(53.0, 40.0),
        egui::Align2::LEFT_CENTER,
        subtitle,
        egui::FontId::proportional(10.0),
        foreground,
    );
    response.on_hover_text(name)
}
