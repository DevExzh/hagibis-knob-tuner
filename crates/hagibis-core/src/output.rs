use crate::config::{Action, MouseButton, TmuxDirection, TmuxOperation};
use crate::mapping::Effect;
use anyhow::{Context, Result, bail, ensure};
use enigo::{Axis, Button, Direction as ClickDirection, Enigo, Key, Keyboard, Mouse};
use std::path::PathBuf;
use std::process::Command;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Emitted,
    Skipped(String),
}

pub fn execute(enigo: &mut Enigo, effect: &Effect) -> Result<Outcome> {
    let mut emitted = false;
    let mut skipped = None;
    for _ in 0..effect.repetitions {
        match execute_once(enigo, &effect.action)
            .with_context(|| format!("cannot emit {}", effect.action.label()))?
        {
            Outcome::Emitted => emitted = true,
            Outcome::Skipped(reason) => skipped = Some(reason),
        }
    }
    if emitted {
        Ok(Outcome::Emitted)
    } else {
        Ok(Outcome::Skipped(
            skipped.unwrap_or_else(|| "action is disabled".into()),
        ))
    }
}

pub fn validate_key(name: &str) -> Result<()> {
    if key_from_name(name).is_none() {
        bail!("unsupported output key: {name}");
    }
    Ok(())
}

fn execute_once(enigo: &mut Enigo, action: &Action) -> Result<Outcome> {
    match action {
        Action::None => Ok(Outcome::Skipped("action is disabled".into())),
        Action::Keystroke {
            key,
            control,
            shift,
            alt,
            meta,
        } => {
            let key = key_from_name(key).expect("validated key");
            let modifiers = [
                (*control, Key::Control),
                (*shift, Key::Shift),
                (*alt, Key::Alt),
                (*meta, Key::Meta),
            ];
            let mut pressed = Vec::new();
            let result = (|| -> Result<()> {
                for (enabled, modifier) in modifiers {
                    if enabled {
                        enigo.key(modifier, ClickDirection::Press)?;
                        pressed.push(modifier);
                    }
                }
                enigo.key(key, ClickDirection::Click)?;
                Ok(())
            })();
            let mut first_error = result.err();
            for modifier in pressed.into_iter().rev() {
                if let Err(error) = enigo.key(modifier, ClickDirection::Release)
                    && first_error.is_none()
                {
                    first_error = Some(error.into());
                }
            }
            first_error.map_or(Ok(Outcome::Emitted), Err)
        }
        Action::VolumeUp => {
            enigo.key(Key::VolumeUp, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::VolumeDown => {
            enigo.key(Key::VolumeDown, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::Mute => {
            enigo.key(Key::VolumeMute, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::PlayPause => {
            enigo.key(Key::MediaPlayPause, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::NextTrack => {
            enigo.key(Key::MediaNextTrack, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::PreviousTrack => {
            enigo.key(Key::MediaPrevTrack, ClickDirection::Click)?;
            Ok(Outcome::Emitted)
        }
        Action::MediaStop => {
            #[cfg(target_os = "macos")]
            {
                Ok(Outcome::Skipped(
                    "macOS has no standard system-wide media-stop key".into(),
                ))
            }
            #[cfg(not(target_os = "macos"))]
            {
                enigo.key(Key::MediaStop, ClickDirection::Click)?;
                Ok(Outcome::Emitted)
            }
        }
        Action::BrightnessUp => {
            change_brightness(enigo, true)?;
            Ok(Outcome::Emitted)
        }
        Action::BrightnessDown => {
            change_brightness(enigo, false)?;
            Ok(Outcome::Emitted)
        }
        Action::MouseClick { button, clicks } => {
            let button = match button {
                MouseButton::Left => Button::Left,
                MouseButton::Right => Button::Right,
                MouseButton::Middle => Button::Middle,
                MouseButton::Back => Button::Back,
                MouseButton::Forward => Button::Forward,
            };
            for _ in 0..*clicks {
                enigo.button(button, ClickDirection::Click)?;
            }
            Ok(Outcome::Emitted)
        }
        Action::LaunchApplication { target } => launch_application(target),
        Action::OpenUrl { url } => open_url(url),
        Action::Scroll {
            horizontal,
            vertical,
        } => {
            if *horizontal != 0 {
                enigo.scroll(*horizontal, Axis::Horizontal)?;
            }
            if *vertical != 0 {
                enigo.scroll(*vertical, Axis::Vertical)?;
            }
            Ok(Outcome::Emitted)
        }
        Action::Tmux {
            operation,
            fallback,
        } => match execute_tmux(*operation)? {
            TmuxOutcome::Executed => Ok(Outcome::Emitted),
            TmuxOutcome::Unavailable(reason) => match fallback {
                Some(fallback) => execute_once(enigo, fallback),
                None => Ok(Outcome::Skipped(reason)),
            },
        },
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn change_brightness(enigo: &mut Enigo, up: bool) -> Result<()> {
    #[cfg(target_os = "macos")]
    let key = if up {
        Key::BrightnessUp
    } else {
        Key::BrightnessDown
    };
    #[cfg(target_os = "linux")]
    let key = Key::Other(if up { 0x1008_ff03 } else { 0x1008_ff02 });
    enigo.key(key, ClickDirection::Click)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn change_brightness(_enigo: &mut Enigo, up: bool) -> Result<()> {
    use windows_sys::Win32::Devices::Display::{GetMonitorBrightness, SetMonitorBrightness};
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

    let monitor = unsafe { MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY) };
    ensure!(!monitor.is_null(), "no active monitor is available");
    let (mut minimum, mut current, mut maximum) = (0, 0, 0);
    let read = unsafe { GetMonitorBrightness(monitor, &mut minimum, &mut current, &mut maximum) };
    ensure!(
        read != 0,
        "the active monitor does not support software brightness control"
    );
    let step = ((maximum - minimum) / 10).max(1);
    let target = if up {
        current.saturating_add(step).min(maximum)
    } else {
        current.saturating_sub(step).max(minimum)
    };
    let written = unsafe { SetMonitorBrightness(monitor, target) };
    ensure!(
        written != 0,
        "the active monitor rejected the brightness change"
    );
    Ok(())
}

fn launch_application(target: &str) -> Result<Outcome> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        if target.contains('/') {
            command.arg(target);
        } else if target.contains('.') {
            command.args(["-b", target]);
        } else {
            command.args(["-a", target]);
        }
        run_opener(&mut command, "launch application")
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("cmd");
        command.args(["/C", "start", "", target]);
        run_opener(&mut command, "launch application")
    }
    #[cfg(target_os = "linux")]
    {
        Command::new(target)
            .spawn()
            .with_context(|| format!("cannot launch application: {target}"))?;
        Ok(Outcome::Emitted)
    }
}

fn open_url(url: &str) -> Result<Outcome> {
    #[cfg(target_os = "macos")]
    let mut command = {
        let mut command = Command::new("open");
        command.arg(url);
        command
    };
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("rundll32");
        command.args(["url.dll,FileProtocolHandler", url]);
        command
    };
    #[cfg(target_os = "linux")]
    let mut command = {
        let mut command = Command::new("xdg-open");
        command.arg(url);
        command
    };
    run_opener(&mut command, "open URL")
}

fn run_opener(command: &mut Command, description: &str) -> Result<Outcome> {
    let output = command
        .output()
        .with_context(|| format!("cannot {description}"))?;
    ensure!(
        output.status.success(),
        "{description} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(Outcome::Emitted)
}

enum TmuxOutcome {
    Executed,
    Unavailable(String),
}

fn execute_tmux(operation: TmuxOperation) -> Result<TmuxOutcome> {
    let program = tmux_program();
    let clients = match Command::new(&program)
        .args([
            "list-clients",
            "-F",
            "#{client_activity}\t#{client_name}\t#{session_id}",
        ])
        .output()
    {
        Ok(output) => output,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(TmuxOutcome::Unavailable(
                "tmux is not installed or is not on PATH".into(),
            ));
        }
        Err(error) => return Err(error).context("cannot run tmux list-clients"),
    };
    if !clients.status.success() {
        return Ok(TmuxOutcome::Unavailable(
            "no attached tmux client is available".into(),
        ));
    }
    let clients = String::from_utf8_lossy(&clients.stdout);
    let client = clients
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(3, '\t');
            let activity = fields.next()?.parse::<u64>().ok()?;
            let name = fields.next()?.to_owned();
            let session = fields.next()?.to_owned();
            if name.is_empty() || session.is_empty() {
                return None;
            }
            Some((activity, name, session))
        })
        .max_by_key(|(activity, _, _)| *activity);
    let Some((_, client, session)) = client else {
        return Ok(TmuxOutcome::Unavailable(
            "no attached tmux client is available".into(),
        ));
    };
    let mut command = Command::new(&program);
    match operation {
        TmuxOperation::SelectPane { direction } => {
            command
                .args(["select-pane", "-t", &client])
                .arg(match direction {
                    TmuxDirection::Left => "-L",
                    TmuxDirection::Down => "-D",
                    TmuxDirection::Right => "-R",
                    TmuxDirection::Up => "-U",
                });
        }
        TmuxOperation::NextWindow => {
            command.args(["next-window", "-t", &session]);
        }
        TmuxOperation::PreviousWindow => {
            command.args(["previous-window", "-t", &session]);
        }
        TmuxOperation::LastWindow => {
            command.args(["last-window", "-t", &session]);
        }
    }
    let description = format!("tmux {}", operation_name(operation));
    let output = command
        .output()
        .with_context(|| format!("cannot run {description}"))?;
    ensure!(
        output.status.success(),
        "{description} failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(TmuxOutcome::Executed)
}

fn operation_name(operation: TmuxOperation) -> &'static str {
    match operation {
        TmuxOperation::SelectPane { .. } => "select-pane",
        TmuxOperation::NextWindow => "next-window",
        TmuxOperation::PreviousWindow => "previous-window",
        TmuxOperation::LastWindow => "last-window",
    }
}

fn tmux_program() -> PathBuf {
    for path in [
        "/opt/homebrew/bin/tmux",
        "/usr/local/bin/tmux",
        "/usr/bin/tmux",
    ] {
        let path = PathBuf::from(path);
        if path.is_file() {
            return path;
        }
    }
    PathBuf::from("tmux")
}

fn key_from_name(name: &str) -> Option<Key> {
    let normalized = name.trim().to_ascii_lowercase();
    if normalized.chars().count() == 1 {
        let character = normalized.chars().next()?;
        if character.is_ascii_alphanumeric() {
            return Some(Key::Unicode(character));
        }
    }
    Some(match normalized.as_str() {
        "enter" | "return" => Key::Return,
        "escape" | "esc" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "delete" => Key::Delete,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "f1" => Key::F1,
        "f2" => Key::F2,
        "f3" => Key::F3,
        "f4" => Key::F4,
        "f5" => Key::F5,
        "f6" => Key::F6,
        "f7" => Key::F7,
        "f8" => Key::F8,
        "f9" => Key::F9,
        "f10" => Key::F10,
        "f11" => Key::F11,
        "f12" => Key::F12,
        "f13" => Key::F13,
        "f14" => Key::F14,
        "f15" => Key::F15,
        "f16" => Key::F16,
        "f17" => Key::F17,
        "f18" => Key::F18,
        "f19" => Key::F19,
        "f20" => Key::F20,
        #[cfg(not(target_os = "macos"))]
        "f21" => Key::F21,
        #[cfg(not(target_os = "macos"))]
        "f22" => Key::F22,
        #[cfg(not(target_os = "macos"))]
        "f23" => Key::F23,
        #[cfg(not(target_os = "macos"))]
        "f24" => Key::F24,
        #[cfg(target_os = "macos")]
        "f21" => Key::Other(91),
        #[cfg(target_os = "macos")]
        "f22" => Key::Other(92),
        #[cfg(target_os = "macos")]
        "f23" => Key::Other(93),
        #[cfg(target_os = "macos")]
        "f24" => Key::Other(94),
        _ => return None,
    })
}
