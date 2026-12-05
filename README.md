# HAGiBiS Knob Tuner

![HAGiBiS USB Hub with knob](./media/product.jpg)

A cross-platform, open-source driver and settings panel for the HAGiBiS UC1104 USB hub with four keys, a knob, and RGB lighting. Built in Rust with separate core, UI, and CLI crates.

![CI](https://github.com/DevExzh/hagibis-knob-tuner/actions/workflows/ci.yml/badge.svg)

## Features

- Device-shaped editor for all keys, knob press, normal/pressed rotation, chords, and acceleration.
- Per-application profiles with icons and tmux navigation for supported terminal apps.
- Keyboard shortcuts, mouse buttons/wheel, media and brightness controls, app launching, and URLs.
- Per-device bindings and app profiles for multiple hubs, with source-specific input and safe restoration of original firmware assignments.
- Eight LED effects plus ready, activity, and error status indicators.
- English, Simplified/Traditional Chinese, French, Spanish, Japanese, and Portuguese.

## Build and run

Requires stable Rust and the platform build tools. Quit the stock `Hagibis.app` before starting custom mode.

```bash
git clone https://github.com/DevExzh/hagibis-knob-tuner.git
cd hagibis-knob-tuner
cargo build --workspace --release
./target/release/hagibis
```

On Windows, run `target\release\hagibis.exe`. Start **Custom mode** in the panel to activate software mappings; **Save & apply** writes settings without starting it.

Settings are stored in the OS configuration directory for `com.HAGiBiS.Knob-Tuner/hagibis.toml`. Existing configurations are migrated automatically. Original device assignments are restored when custom mode stops cleanly.

### Platform notes

- **macOS:** grant Accessibility and Input Monitoring permissions when prompted.
- **Windows:** brightness control depends on monitor support. Media stop is available; per-device input uses Raw Input.
- **Linux:** evdev access is required. App detection works on X11/XWayland; native Wayland has no universal foreground-application API.
- Serial-less hubs are identified by USB topology, not a factory-unique ID. Moving hubs between ports can require reassignment. Simultaneous multi-device support is implemented, but development hardware validation used one hub.
- LED status uses firmware-generated patterns; arbitrary custom RGB commands are not implemented.

## CLI and diagnostics

```bash
# Inspect connected hubs and firmware assignments
./target/release/hagibis devices
./target/release/hagibis probe

# Validate protocol, mapping, configuration, and per-device behavior
./target/release/hagibis self-check
./target/release/hagibis check-config

# List apps or test an icon
./target/release/hagibis applications
./target/release/hagibis icon /System/Applications/Utilities/Terminal.app
```

Guided physical tests temporarily program the device and restore its original assignments on exit:

```bash
scripts/check-hardware.sh all
scripts/check-hardware.sh terminal-tmux
scripts/check-hardware.sh action-tools
scripts/check-hardware.sh led-status
scripts/check-hardware.sh storage
```

CI runs formatting, Clippy, tests, release builds, and self-checks on macOS, Windows, and Linux. Hardware behavior is verified separately with the guided tests.

## License

Apache-2.0. See [LICENSE](./LICENSE).
