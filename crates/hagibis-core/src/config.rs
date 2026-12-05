use crate::application::{ActiveApplication, ApplicationChoice, is_terminal_identifier};
use anyhow::{Context, Result, bail, ensure};
use atomicwrites::{AllowOverwrite, AtomicFile};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub format_version: u32,
    pub language: Option<String>,
    #[serde(flatten)]
    pub bindings: Bindings,
    pub profiles: Vec<ApplicationProfile>,
    pub devices: Vec<DeviceProfile>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format_version: 1,
            language: None,
            bindings: Bindings::default(),
            profiles: Vec::new(),
            devices: Vec::new(),
        }
    }
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = config_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        Self::load_from(&path)
    }

    pub fn load_from(path: &std::path::Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("cannot read settings from {}", path.display()))?;
        let config: Self = toml::from_str(&text)
            .with_context(|| format!("cannot parse settings from {}", path.display()))?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        let path = config_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(self).context("cannot serialize settings")?;
        AtomicFile::new(&path, AllowOverwrite)
            .write(|file| file.write_all(text.as_bytes()))
            .with_context(|| format!("cannot save settings to {}", path.display()))
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(self.format_version == 1, "unsupported settings version");
        self.bindings.validate()?;
        for profile in &self.profiles {
            profile.validate()?;
        }
        let mut identifiers = std::collections::HashSet::new();
        for device in &self.devices {
            ensure!(!device.id.trim().is_empty(), "device ID cannot be empty");
            ensure!(
                !device.name.trim().is_empty(),
                "device name cannot be empty"
            );
            ensure!(
                identifiers.insert(device.id.to_lowercase()),
                "duplicate device ID"
            );
            device.bindings.validate()?;
            for profile in &device.profiles {
                profile.validate()?;
            }
        }
        Ok(())
    }

    pub fn configure_device(
        &mut self,
        connected: &crate::device::ConnectedDevice,
    ) -> &mut DeviceProfile {
        let index = self
            .devices
            .iter()
            .position(|device| device.id == connected.id)
            .unwrap_or_else(|| {
                self.devices.push(DeviceProfile {
                    id: connected.id.clone(),
                    name: connected.label(),
                    bindings: self.bindings.clone(),
                    profiles: self.profiles.clone(),
                });
                self.devices.len() - 1
            });
        &mut self.devices[index]
    }

    pub fn mapping(&self, application: Option<&ActiveApplication>) -> ActiveMapping<'_> {
        self.mapping_for(None, application)
    }

    pub fn mapping_for(
        &self,
        device_id: Option<&str>,
        application: Option<&ActiveApplication>,
    ) -> ActiveMapping<'_> {
        let (bindings, profiles) = device_id
            .and_then(|id| self.devices.iter().find(|device| device.id == id))
            .map(|device| (&device.bindings, &device.profiles))
            .unwrap_or((&self.bindings, &self.profiles));
        if let Some(application) = application
            && let Some((index, profile)) = profiles
                .iter()
                .enumerate()
                .find(|(_, profile)| profile.enabled && profile.matches(application))
        {
            return ActiveMapping {
                bindings: &profile.bindings,
                profile_id: Some(index),
                profile_name: Some(&profile.name),
            };
        }
        ActiveMapping {
            bindings,
            profile_id: None,
            profile_name: None,
        }
    }

    pub fn profile_for(&self, application: Option<&ActiveApplication>) -> Option<usize> {
        let application = application?;
        self.profiles
            .iter()
            .position(|profile| profile.enabled && profile.matches(application))
    }
}

#[derive(Clone, Debug)]
pub struct ActiveMapping<'a> {
    pub bindings: &'a Bindings,
    pub profile_id: Option<usize>,
    pub profile_name: Option<&'a str>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceProfile {
    pub id: String,
    pub name: String,
    #[serde(flatten)]
    pub bindings: Bindings,
    pub profiles: Vec<ApplicationProfile>,
}

impl Default for DeviceProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: "UC1104".into(),
            bindings: Bindings::default(),
            profiles: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Bindings {
    pub keys: [Action; 4],
    pub knob_press: Action,
    pub clockwise: Action,
    pub counter_clockwise: Action,
    pub pressed_clockwise: Option<Action>,
    pub pressed_counter_clockwise: Option<Action>,
    pub rotation_rules: Vec<RotationRule>,
    pub acceleration: Acceleration,
    pub led_status: LedStatusMode,
}

impl Default for Bindings {
    fn default() -> Self {
        Self {
            keys: std::array::from_fn(|_| Action::None),
            knob_press: Action::PlayPause,
            clockwise: Action::VolumeUp,
            counter_clockwise: Action::VolumeDown,
            pressed_clockwise: None,
            pressed_counter_clockwise: None,
            rotation_rules: Vec::new(),
            acceleration: Acceleration::default(),
            led_status: LedStatusMode::Disabled,
        }
    }
}

impl Bindings {
    pub fn validate(&self) -> Result<()> {
        for action in self
            .keys
            .iter()
            .chain([&self.knob_press, &self.clockwise, &self.counter_clockwise])
            .chain(&self.pressed_clockwise)
            .chain(&self.pressed_counter_clockwise)
        {
            action.validate()?;
        }
        self.acceleration.validate()?;
        for rule in &self.rotation_rules {
            ensure!(rule.held_keys <= 0x0f, "rule has unknown device keys");
            ensure!(
                rule.repeat.is_none_or(|value| (1..=64).contains(&value)),
                "rule repeat must be between 1 and 64"
            );
            rule.action.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ApplicationProfile {
    pub name: String,
    pub enabled: bool,
    pub applications: Vec<String>,
    pub terminal: bool,
    #[serde(flatten)]
    pub bindings: Bindings,
}

impl Default for ApplicationProfile {
    fn default() -> Self {
        Self {
            name: "New application".into(),
            enabled: true,
            applications: vec!["Application name".into()],
            terminal: false,
            bindings: Bindings::default(),
        }
    }
}

impl ApplicationProfile {
    pub fn for_application(application: &ApplicationChoice) -> Self {
        Self {
            name: application.name.clone(),
            enabled: true,
            applications: vec![application.identifier.clone()],
            terminal: application.terminal,
            bindings: Bindings::default(),
        }
    }

    pub fn terminal_tmux(application: &ApplicationChoice) -> Self {
        let mut profile = Self::for_application(application);
        profile.apply_tmux_preset();
        profile.name = format!("{} + tmux", application.name);
        profile
    }

    pub fn apply_tmux_preset(&mut self) {
        let pane = |direction| Action::Tmux {
            operation: TmuxOperation::SelectPane { direction },
            fallback: None,
        };
        self.terminal = true;
        self.bindings.keys = [
            pane(TmuxDirection::Left),
            pane(TmuxDirection::Down),
            pane(TmuxDirection::Right),
            pane(TmuxDirection::Up),
        ];
        self.bindings.knob_press = Action::Tmux {
            operation: TmuxOperation::LastWindow,
            fallback: None,
        };
        self.bindings.clockwise = Action::Tmux {
            operation: TmuxOperation::NextWindow,
            fallback: None,
        };
        self.bindings.counter_clockwise = Action::Tmux {
            operation: TmuxOperation::PreviousWindow,
            fallback: None,
        };
        self.bindings.acceleration.slow_repeat = 1;
        self.bindings.acceleration.medium_repeat = 1;
        self.bindings.acceleration.fast_repeat = 1;
    }

    pub fn is_terminal(&self) -> bool {
        self.terminal
            || self
                .applications
                .iter()
                .any(|identifier| is_terminal_identifier(identifier))
    }

    pub fn matches(&self, application: &ActiveApplication) -> bool {
        let mut identifiers = vec![
            normalize(&application.name),
            normalize(&application.executable),
        ];
        if let Some(bundle_id) = &application.bundle_id {
            identifiers.push(normalize(bundle_id));
        }
        let path = std::path::Path::new(&application.executable);
        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            identifiers.push(normalize(name));
        }
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
            identifiers.push(normalize(stem));
        }
        self.applications.iter().any(|wanted| {
            let wanted = normalize(wanted);
            identifiers.iter().any(|identifier| {
                identifier == &wanted
                    || identifier
                        .strip_suffix(".exe")
                        .is_some_and(|identifier| identifier == wanted)
            })
        })
    }

    fn validate(&self) -> Result<()> {
        ensure!(!self.name.trim().is_empty(), "profile name cannot be empty");
        ensure!(
            !self.applications.is_empty(),
            "profile '{}' needs at least one application match",
            self.name
        );
        for application in &self.applications {
            ensure!(
                !application.trim().is_empty(),
                "profile '{}' has an empty application match",
                self.name
            );
        }
        self.bindings.validate()
    }
}

fn normalize(value: &str) -> String {
    value.trim().to_lowercase()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct RotationRule {
    pub name: String,
    pub direction: Option<Direction>,
    pub held_keys: u8,
    pub knob_pressed: bool,
    pub band: SpeedBand,
    pub action: Action,
    pub repeat: Option<u16>,
}

impl Default for RotationRule {
    fn default() -> Self {
        Self {
            name: "New rule".into(),
            direction: None,
            held_keys: 0,
            knob_pressed: false,
            band: SpeedBand::Any,
            action: Action::None,
            repeat: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Direction {
    #[default]
    Clockwise,
    CounterClockwise,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum LedStatusMode {
    #[default]
    Disabled,
    CustomMode,
    Activity,
    CustomModeAndActivity,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum SpeedBand {
    #[default]
    Any,
    Slow,
    Medium,
    Fast,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Acceleration {
    pub medium_max_interval_ms: u64,
    pub fast_max_interval_ms: u64,
    pub slow_repeat: u16,
    pub medium_repeat: u16,
    pub fast_repeat: u16,
}

impl Default for Acceleration {
    fn default() -> Self {
        Self {
            medium_max_interval_ms: 180,
            fast_max_interval_ms: 70,
            slow_repeat: 1,
            medium_repeat: 2,
            fast_repeat: 5,
        }
    }
}

impl Acceleration {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.fast_max_interval_ms > 0,
            "fast threshold must be positive"
        );
        ensure!(
            self.fast_max_interval_ms < self.medium_max_interval_ms,
            "fast threshold must be shorter than medium threshold"
        );
        ensure!(
            self.medium_max_interval_ms <= 2_000,
            "medium threshold must not exceed 2000 ms"
        );
        for repeat in [self.slow_repeat, self.medium_repeat, self.fast_repeat] {
            ensure!(
                (1..=64).contains(&repeat),
                "repeat must be between 1 and 64"
            );
        }
        Ok(())
    }

    pub fn repeat(&self, band: SpeedBand) -> u16 {
        match band {
            SpeedBand::Medium => self.medium_repeat,
            SpeedBand::Fast => self.fast_repeat,
            SpeedBand::Any | SpeedBand::Slow => self.slow_repeat,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub enum Action {
    #[default]
    None,
    Keystroke {
        key: String,
        control: bool,
        shift: bool,
        alt: bool,
        meta: bool,
    },
    VolumeUp,
    VolumeDown,
    Mute,
    PlayPause,
    NextTrack,
    PreviousTrack,
    MediaStop,
    BrightnessUp,
    BrightnessDown,
    MouseClick {
        button: MouseButton,
        clicks: u8,
    },
    Scroll {
        horizontal: i32,
        vertical: i32,
    },
    LaunchApplication {
        target: String,
    },
    OpenUrl {
        url: String,
    },
    Tmux {
        operation: TmuxOperation,
        #[serde(default)]
        fallback: Option<Box<Action>>,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum MouseButton {
    #[default]
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum TmuxOperation {
    SelectPane {
        direction: TmuxDirection,
    },
    #[default]
    NextWindow,
    PreviousWindow,
    LastWindow,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum TmuxDirection {
    #[default]
    Left,
    Down,
    Right,
    Up,
}

impl Action {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Keystroke { key, .. } => {
                crate::output::validate_key(key)?;
                if matches!(
                    key.trim().to_ascii_lowercase().as_str(),
                    "f13" | "f14" | "f15" | "f16" | "f17" | "f18" | "f19" | "f20" | "f21"
                ) {
                    bail!("F13-F21 are reserved for physical-device triggers");
                }
                Ok(())
            }
            Self::Scroll {
                horizontal,
                vertical,
            } => {
                if !(-120..=120).contains(horizontal) || !(-120..=120).contains(vertical) {
                    bail!("scroll distance must be between -120 and 120");
                }
                Ok(())
            }
            Self::MouseClick { clicks, .. } => {
                ensure!(
                    (1..=3).contains(clicks),
                    "mouse clicks must be between 1 and 3"
                );
                Ok(())
            }
            Self::LaunchApplication { target } => {
                ensure!(
                    !target.trim().is_empty(),
                    "application target cannot be empty"
                );
                Ok(())
            }
            Self::OpenUrl { url } => {
                let valid = ["http://", "https://"].iter().any(|scheme| {
                    url.strip_prefix(scheme)
                        .is_some_and(|address| !address.is_empty())
                }) && !url.chars().any(char::is_whitespace);
                ensure!(valid, "URL must be a valid http:// or https:// address");
                Ok(())
            }
            Self::Tmux { fallback, .. } => {
                if let Some(fallback) = fallback {
                    fallback.validate()?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn keystroke(key: &str) -> Self {
        Self::Keystroke {
            key: key.into(),
            control: false,
            shift: false,
            alt: false,
            meta: false,
        }
    }

    pub fn label(&self) -> String {
        match self {
            Self::None => "Disabled".into(),
            Self::Keystroke {
                key,
                control,
                shift,
                alt,
                meta,
            } => {
                let mut parts = Vec::new();
                if *control {
                    parts.push("Ctrl".to_string());
                }
                if *shift {
                    parts.push("Shift".to_string());
                }
                if *alt {
                    parts.push("Alt".to_string());
                }
                if *meta {
                    parts.push(
                        if cfg!(target_os = "macos") {
                            "Cmd"
                        } else {
                            "Super"
                        }
                        .into(),
                    );
                }
                parts.push(key.clone());
                parts.join("+")
            }
            Self::VolumeUp => "Volume up".into(),
            Self::VolumeDown => "Volume down".into(),
            Self::Mute => "Mute".into(),
            Self::PlayPause => "Play/pause".into(),
            Self::NextTrack => "Next track".into(),
            Self::PreviousTrack => "Previous track".into(),
            Self::MediaStop => "Media stop".into(),
            Self::BrightnessUp => "Brightness up".into(),
            Self::BrightnessDown => "Brightness down".into(),
            Self::MouseClick { button, clicks } => {
                let button = match button {
                    MouseButton::Left => "left",
                    MouseButton::Right => "right",
                    MouseButton::Middle => "middle",
                    MouseButton::Back => "back",
                    MouseButton::Forward => "forward",
                };
                format!("Mouse {button} click ×{clicks}")
            }
            Self::Scroll {
                horizontal,
                vertical,
            } => format!("Scroll ({horizontal}, {vertical})"),
            Self::LaunchApplication { target } => format!("Launch: {target}"),
            Self::OpenUrl { url } => format!("Open URL: {url}"),
            Self::Tmux { operation, .. } => match operation {
                TmuxOperation::SelectPane { direction } => format!(
                    "tmux: {} pane",
                    match direction {
                        TmuxDirection::Left => "left",
                        TmuxDirection::Down => "down",
                        TmuxDirection::Right => "right",
                        TmuxDirection::Up => "up",
                    }
                ),
                TmuxOperation::NextWindow => "tmux: next window".into(),
                TmuxOperation::PreviousWindow => "tmux: previous window".into(),
                TmuxOperation::LastWindow => "tmux: last window".into(),
            },
        }
    }
}

pub fn config_path() -> Result<PathBuf> {
    let project = ProjectDirs::from("com", "HAGiBiS", "Knob Tuner")
        .context("cannot determine the OS settings directory")?;
    Ok(project.config_dir().join("hagibis.toml"))
}
