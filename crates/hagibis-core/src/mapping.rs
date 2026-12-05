use crate::config::{Action, ActiveMapping, Bindings, Direction, SpeedBand};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Key(usize),
    Knob,
}

#[derive(Clone, Copy, Debug)]
pub enum InputEvent {
    Press(Control),
    Release(Control),
    Rotate {
        direction: Direction,
        pressed_zone: bool,
        at: Instant,
    },
}

#[derive(Clone, Debug)]
pub struct Effect {
    pub action: Action,
    pub repetitions: u16,
    pub reason: String,
}

#[derive(Default)]
pub struct Mapper {
    held_keys: u8,
    knob_pressed: bool,
    last_rotation: Option<Instant>,
    profile_id: Option<usize>,
}

impl Mapper {
    pub fn handle(&mut self, event: InputEvent, mapping: ActiveMapping<'_>) -> Option<Effect> {
        if self.profile_id != mapping.profile_id {
            self.reset();
            self.profile_id = mapping.profile_id;
        }
        let mut effect = self.handle_event(event, mapping.bindings)?;
        if let Some(profile) = mapping.profile_name {
            effect.reason = format!("{profile}: {}", effect.reason);
        }
        Some(effect)
    }

    fn handle_event(&mut self, event: InputEvent, config: &Bindings) -> Option<Effect> {
        match event {
            InputEvent::Press(control) => {
                if !self.press_control(control) {
                    return None;
                }
                let action = match control {
                    Control::Key(index) => config.keys.get(index)?.clone(),
                    Control::Knob => config.knob_press.clone(),
                };
                effect(action, 1, control_name(control))
            }
            InputEvent::Release(control) => {
                self.set_control(control, false);
                None
            }
            InputEvent::Rotate {
                direction,
                pressed_zone,
                at,
            } => {
                let band = self.band(at, config);
                self.last_rotation = Some(at);
                let knob_pressed = self.knob_pressed || pressed_zone;
                let mut best: Option<(usize, &crate::config::RotationRule)> = None;
                for rule in &config.rotation_rules {
                    if rule.direction.is_some_and(|value| value != direction)
                        || rule.held_keys != self.held_keys
                        || rule.knob_pressed != knob_pressed
                        || !matches!(rule.band, SpeedBand::Any) && rule.band != band
                    {
                        continue;
                    }
                    let score = usize::from(rule.band != SpeedBand::Any) * 16
                        + usize::from(rule.direction.is_some()) * 8
                        + rule.held_keys.count_ones() as usize;
                    if best.is_none_or(|(best_score, _)| score > best_score) {
                        best = Some((score, rule));
                    }
                }
                if let Some((_, rule)) = best {
                    let repeat = rule.repeat.unwrap_or(config.acceleration.repeat(band));
                    return effect(rule.action.clone(), repeat, &rule.name);
                }
                let action = match (direction, knob_pressed) {
                    (Direction::Clockwise, false) => &config.clockwise,
                    (Direction::CounterClockwise, false) => &config.counter_clockwise,
                    (Direction::Clockwise, true) => config
                        .pressed_clockwise
                        .as_ref()
                        .unwrap_or(&config.clockwise),
                    (Direction::CounterClockwise, true) => config
                        .pressed_counter_clockwise
                        .as_ref()
                        .unwrap_or(&config.counter_clockwise),
                };
                let speed = match band {
                    SpeedBand::Slow => "slow",
                    SpeedBand::Medium => "medium",
                    SpeedBand::Fast => "fast",
                    SpeedBand::Any => "any-speed",
                };
                let direction_name = match direction {
                    Direction::Clockwise => "clockwise",
                    Direction::CounterClockwise => "counterclockwise",
                };
                let reason = if knob_pressed {
                    format!("{speed} pressed {direction_name} rotation")
                } else if band == SpeedBand::Any {
                    "rotation".into()
                } else {
                    format!("{speed} rotation")
                };
                effect(action.clone(), config.acceleration.repeat(band), &reason)
            }
        }
    }

    pub fn reset(&mut self) {
        self.held_keys = 0;
        self.knob_pressed = false;
        self.last_rotation = None;
    }

    fn press_control(&mut self, control: Control) -> bool {
        match control {
            Control::Key(index) if index < 4 => {
                let mask = 1 << index;
                if self.held_keys & mask != 0 {
                    return false;
                }
                self.held_keys |= mask;
                true
            }
            Control::Knob => {
                if self.knob_pressed {
                    return false;
                }
                self.knob_pressed = true;
                true
            }
            _ => false,
        }
    }

    fn set_control(&mut self, control: Control, pressed: bool) {
        match control {
            Control::Key(index) if index < 4 => {
                let mask = 1 << index;
                self.held_keys &= !mask;
            }
            Control::Knob => self.knob_pressed = pressed,
            _ => {}
        }
    }

    fn band(&self, at: Instant, config: &Bindings) -> SpeedBand {
        let Some(last) = self.last_rotation else {
            return SpeedBand::Slow;
        };
        let interval = at.saturating_duration_since(last);
        if interval <= Duration::from_millis(config.acceleration.fast_max_interval_ms) {
            SpeedBand::Fast
        } else if interval <= Duration::from_millis(config.acceleration.medium_max_interval_ms) {
            SpeedBand::Medium
        } else {
            SpeedBand::Slow
        }
    }
}

fn effect(action: Action, repetitions: u16, reason: &str) -> Option<Effect> {
    if matches!(action, Action::None) {
        return None;
    }
    Some(Effect {
        action,
        repetitions,
        reason: reason.into(),
    })
}

fn control_name(control: Control) -> &'static str {
    match control {
        Control::Key(0) => "key 1",
        Control::Key(1) => "key 2",
        Control::Key(2) => "key 3",
        Control::Key(3) => "key 4",
        Control::Knob => "knob press",
        _ => "unknown control",
    }
}
