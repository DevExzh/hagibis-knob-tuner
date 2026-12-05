use crate::config::Action;
use crate::mapping::Effect;
use anyhow::{Context, Result, bail};
use enigo::{Axis, Direction as ClickDirection, Enigo, Key, Keyboard, Mouse};

pub fn execute(enigo: &mut Enigo, effect: &Effect) -> Result<()> {
    for _ in 0..effect.repetitions {
        execute_once(enigo, &effect.action)
            .with_context(|| format!("cannot emit {}", effect.action.label()))?;
    }
    Ok(())
}

pub fn validate_key(name: &str) -> Result<()> {
    if key_from_name(name).is_none() {
        bail!("unsupported output key: {name}");
    }
    Ok(())
}

fn execute_once(enigo: &mut Enigo, action: &Action) -> Result<()> {
    match action {
        Action::None => Ok(()),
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
            first_error.map_or(Ok(()), Err)
        }
        Action::VolumeUp => Ok(enigo.key(Key::VolumeUp, ClickDirection::Click)?),
        Action::VolumeDown => Ok(enigo.key(Key::VolumeDown, ClickDirection::Click)?),
        Action::Mute => Ok(enigo.key(Key::VolumeMute, ClickDirection::Click)?),
        Action::PlayPause => Ok(enigo.key(Key::MediaPlayPause, ClickDirection::Click)?),
        Action::NextTrack => Ok(enigo.key(Key::MediaNextTrack, ClickDirection::Click)?),
        Action::PreviousTrack => Ok(enigo.key(Key::MediaPrevTrack, ClickDirection::Click)?),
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
            Ok(())
        }
    }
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
