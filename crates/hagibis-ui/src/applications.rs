use crate::i18n::{Language, tr};
use eframe::egui;
use hagibis_core::application::{
    ActiveApplication, ApplicationChoice, ApplicationIcon, available, is_terminal_identifier,
    load_icon,
};
use hagibis_core::config::ApplicationProfile;

#[derive(Clone, Copy)]
enum PickerTarget {
    NewProfile,
    SelectedProfile,
    LaunchAction,
}

pub struct ApplicationManager {
    catalog: Vec<ApplicationChoice>,
    icons: std::collections::HashMap<String, Option<egui::TextureHandle>>,
    icon_pending: std::collections::HashSet<String>,
    icon_sender: std::sync::mpsc::Sender<(String, Option<ApplicationIcon>)>,
    icon_receiver: std::sync::mpsc::Receiver<(String, Option<ApplicationIcon>)>,
    search: String,
    picker: Option<PickerTarget>,
    launch_editor: Option<String>,
    launch_selection: Option<(String, String)>,
}

impl ApplicationManager {
    pub fn new() -> Self {
        let (icon_sender, icon_receiver) = std::sync::mpsc::channel();
        Self {
            catalog: available(),
            icons: std::collections::HashMap::new(),
            icon_pending: std::collections::HashSet::new(),
            icon_sender,
            icon_receiver,
            search: String::new(),
            picker: None,
            launch_editor: None,
            launch_selection: None,
        }
    }

    pub fn foreground_icon(
        &mut self,
        context: &egui::Context,
        application: &ActiveApplication,
    ) -> Option<egui::TextureHandle> {
        let choice = ApplicationChoice::from(application);
        self.icon(context, &choice)
    }

    pub fn open_launch_picker(&mut self, editor_id: String) {
        self.search.clear();
        self.launch_editor = Some(editor_id);
        self.picker = Some(PickerTarget::LaunchAction);
    }

    pub fn take_launch_selection(&mut self, editor_id: &str) -> Option<String> {
        let target = self
            .launch_selection
            .as_ref()
            .filter(|(id, _)| id == editor_id)
            .map(|(_, target)| target.clone());
        if target.is_some() {
            self.launch_selection = None;
        }
        target
    }

    pub fn profile_selector(
        &mut self,
        ui: &mut egui::Ui,
        profiles: &mut Vec<ApplicationProfile>,
        selected_profile: &mut Option<usize>,
        language: Language,
    ) {
        let t = |text| tr(language, text);
        self.poll_icons(ui.ctx());
        if selected_profile.is_some_and(|index| index >= profiles.len()) {
            *selected_profile = None;
        }
        ui.heading(t("Applications"));
        egui::ScrollArea::horizontal()
            .max_height(82.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if application_card(
                        ui,
                        t("All apps"),
                        t("Global rules"),
                        None,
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
                            t("Disabled")
                        } else if profile.is_terminal() {
                            t("Terminal")
                        } else {
                            t("Application")
                        };
                        let application = self.application_for_profile(profile).cloned();
                        let icon = application
                            .as_ref()
                            .and_then(|application| self.icon(ui.ctx(), application));
                        if application_card(
                            ui,
                            &profile.name,
                            subtitle,
                            icon.as_ref(),
                            &initial,
                            *selected_profile == Some(index),
                            profile.enabled,
                        )
                        .clicked()
                        {
                            *selected_profile = Some(index);
                        }
                    }
                    if application_card(ui, t("Add"), t("New profile"), None, "+", false, true)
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
                    .add_enabled(index > 0, egui::Button::new(t("Move left")))
                    .clicked()
                {
                    profiles.swap(index, index - 1);
                    *selected_profile = Some(index - 1);
                }
                if ui
                    .add_enabled(
                        index + 1 < profiles.len(),
                        egui::Button::new(t("Move right")),
                    )
                    .clicked()
                {
                    profiles.swap(index, index + 1);
                    *selected_profile = Some(index + 1);
                }
                if ui.button(t("Remove profile")).clicked() {
                    profiles.remove(index);
                    *selected_profile = None;
                }
            });
        }
        ui.small(t("Choose an application to edit its rules. Profiles are matched from left to right; Global is the fallback."));
    }

    pub fn profile_editor(
        &mut self,
        ui: &mut egui::Ui,
        profile: &mut ApplicationProfile,
        active_application: Option<&ActiveApplication>,
        language: Language,
    ) {
        let t = |text| tr(language, text);
        let mut remove = None;
        let mut apply_tmux = false;
        ui.group(|ui| {
            ui.horizontal(|ui| {
                ui.label(t("Profile name"));
                ui.text_edit_singleline(&mut profile.name);
                ui.checkbox(&mut profile.enabled, t("Enabled"));
            });
            ui.label(t("Apply these rules to:"));
            ui.horizontal_wrapped(|ui| {
                for (match_index, identifier) in profile.applications.iter().enumerate() {
                    let application = self.application(identifier).cloned();
                    let icon = application
                        .as_ref()
                        .and_then(|application| self.icon(ui.ctx(), application));
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            if let Some(icon) = icon {
                                ui.add(
                                    egui::Image::new(&icon)
                                        .fit_to_exact_size(egui::Vec2::splat(18.0)),
                                );
                            }
                            ui.label(self.display_name(identifier));
                            if ui
                                .add_enabled(
                                    profile.applications.len() > 1,
                                    egui::Button::new("×").small(),
                                )
                                .on_hover_text(t("Remove application"))
                                .clicked()
                            {
                                remove = Some(match_index);
                            }
                        });
                    });
                }
                if ui.button(t("Add application")).clicked() {
                    self.search.clear();
                    self.picker = Some(PickerTarget::SelectedProfile);
                }
                if ui
                    .add_enabled(
                        active_application.is_some(),
                        egui::Button::new(t("Use foreground")),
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
                    ui.label(t("Terminal application detected"));
                } else {
                    ui.checkbox(&mut profile.terminal, t("Terminal application"));
                }
            });
            if profile.is_terminal() {
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    ui.vertical(|ui| {
                        ui.strong(t("tmux navigation"));
                        ui.small(t("Keys select panes · rotation switches windows · knob press selects the last window"));
                    });
                    if ui.button(t("Apply tmux preset")).clicked() {
                        apply_tmux = true;
                    }
                });
                ui.small(t("The preset updates basic bindings and repeat counts. Advanced chord, speed, and pressed-rotation rules are preserved."));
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
        language: Language,
    ) {
        let t = |text| tr(language, text);
        self.poll_icons(context);
        self.merge_foreground(active_application);
        let Some(target) = self.picker else {
            return;
        };
        let mut open = true;
        let mut selection = None;
        let mut refresh = false;
        egui::Window::new(tr(
            language,
            match target {
                PickerTarget::NewProfile => "Add application profile",
                PickerTarget::SelectedProfile => "Add application to profile",
                PickerTarget::LaunchAction => "Choose application to launch",
            },
        ))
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
                        .hint_text(t("Search applications")),
                );
                if ui.button(t("Refresh")).clicked() {
                    refresh = true;
                }
            });
            if let Some(application) = active_application {
                let choice = ApplicationChoice::from(application);
                if ui
                    .button(t("Use foreground: {}").replace("{}", &choice.name))
                    .clicked()
                {
                    selection = Some((choice, false));
                }
            }
            if cfg!(target_os = "windows") {
                ui.small(t("Running applications are listed. Use a custom executable name below for another app."));
            } else {
                ui.small(t("Select an installed application, or enter a custom identifier below."));
            }
            ui.separator();
            let search = self.search.trim().to_lowercase();
            let matches: Vec<ApplicationChoice> = self
                .catalog
                .iter()
                .filter(|application| {
                    search.is_empty()
                        || application.name.to_lowercase().contains(&search)
                        || application.identifier.to_lowercase().contains(&search)
                        || application.executable.to_lowercase().contains(&search)
                })
                .take(100)
                .cloned()
                .collect();
            if matches.is_empty() {
                ui.label(t("No matching applications"));
            }
            egui::ScrollArea::vertical()
                .max_height(360.0)
                .auto_shrink([false, false])
                .show_rows(ui, 52.0, matches.len(), |ui, range| {
                    for application in &matches[range] {
                        let icon = self.icon(ui.ctx(), application);
                        ui.horizontal(|ui| {
                            if let Some(icon) = icon {
                                ui.add(
                                    egui::Image::new(&icon)
                                        .fit_to_exact_size(egui::Vec2::splat(32.0)),
                                );
                            }
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.strong(&application.name);
                                    if application.terminal {
                                        ui.small(t("Terminal"));
                                    }
                                });
                                ui.small(&application.identifier);
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui
                                        .button(if matches!(target, PickerTarget::LaunchAction) {
                                            t("Select")
                                        } else {
                                            t("Add")
                                        })
                                        .clicked()
                                    {
                                        selection = Some((application.clone(), false));
                                    }
                                    if !matches!(target, PickerTarget::LaunchAction)
                                        && application.terminal
                                        && ui.button(t("Add + tmux")).clicked()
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
                    .button(t("Add “{}” as a custom application").replace("{}", &custom))
                    .clicked()
            {
                let choice = ApplicationChoice::new(custom.clone(), custom, None);
                selection = Some((choice, false));
            }
        });
        if refresh {
            self.catalog = available();
            self.icons.clear();
            self.merge_foreground(active_application);
        }
        if !open {
            self.picker = None;
            self.launch_editor = None;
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
            PickerTarget::LaunchAction => {
                if let Some(editor) = self.launch_editor.take() {
                    self.launch_selection = Some((editor, application.launch_target()));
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

    fn application(&self, identifier: &str) -> Option<&ApplicationChoice> {
        self.catalog
            .iter()
            .find(|application| application.identifier.eq_ignore_ascii_case(identifier))
    }

    fn application_for_profile(&self, profile: &ApplicationProfile) -> Option<&ApplicationChoice> {
        profile
            .applications
            .iter()
            .find_map(|identifier| self.application(identifier))
    }

    fn icon(
        &mut self,
        _context: &egui::Context,
        application: &ApplicationChoice,
    ) -> Option<egui::TextureHandle> {
        let key = application.identifier.to_lowercase();
        if let Some(texture) = self.icons.get(&key) {
            return texture.clone();
        }
        let Some(source) = application.icon_source.clone() else {
            self.icons.insert(key, None);
            return None;
        };
        if self.icon_pending.insert(key.clone()) {
            let sender = self.icon_sender.clone();
            std::thread::spawn(move || {
                let icon = load_icon(&source);
                let _ = sender.send((key, icon));
            });
        }
        None
    }

    fn poll_icons(&mut self, context: &egui::Context) {
        while let Ok((key, icon)) = self.icon_receiver.try_recv() {
            self.icon_pending.remove(&key);
            let texture = icon.map(|icon| {
                let image = egui::ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                );
                context.load_texture(
                    format!("application-icon-{key}"),
                    image,
                    egui::TextureOptions::LINEAR,
                )
            });
            self.icons.insert(key, texture);
        }
    }

    fn display_name(&self, identifier: &str) -> String {
        self.application(identifier)
            .map(|application| application.name.clone())
            .unwrap_or_else(|| identifier.to_owned())
    }
}

fn application_card(
    ui: &mut egui::Ui,
    name: &str,
    subtitle: &str,
    icon: Option<&egui::TextureHandle>,
    fallback: &str,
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
    if let Some(icon) = icon {
        painter.image(
            icon.id(),
            egui::Rect::from_center_size(icon_center, egui::Vec2::splat(32.0)),
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    } else {
        painter.circle_stroke(icon_center, 18.0, egui::Stroke::new(1.0, foreground));
        painter.text(
            icon_center,
            egui::Align2::CENTER_CENTER,
            fallback,
            egui::FontId::proportional(if fallback == "ALL" { 9.0 } else { 18.0 }),
            foreground,
        );
    }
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
