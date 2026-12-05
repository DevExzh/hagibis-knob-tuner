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
    pub keys: [Action; 4],
    pub knob_press: Action,
    pub clockwise: Action,
    pub counter_clockwise: Action,
    pub rotation_rules: Vec<RotationRule>,
    pub acceleration: Acceleration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            format_version: 1,
            keys: std::array::from_fn(|_| Action::None),
            knob_press: Action::PlayPause,
            clockwise: Action::VolumeUp,
            counter_clockwise: Action::VolumeDown,
            rotation_rules: Vec::new(),
            acceleration: Acceleration::default(),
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
        for action in
            self.keys
                .iter()
                .chain([&self.knob_press, &self.clockwise, &self.counter_clockwise])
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
    Scroll {
        horizontal: i32,
        vertical: i32,
    },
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
            Self::Scroll {
                horizontal,
                vertical,
            } => format!("Scroll ({horizontal}, {vertical})"),
        }
    }
}

pub fn config_path() -> Result<PathBuf> {
    let project = ProjectDirs::from("com", "HAGiBiS", "Knob Tuner")
        .context("cannot determine the OS settings directory")?;
    Ok(project.config_dir().join("hagibis.toml"))
}
