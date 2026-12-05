use anyhow::Result;
use clap::{Parser, Subcommand};
use hagibis_core::config::{Config, config_path};
use hagibis_core::device::{Controller, HidApi, PRODUCT_ID, VENDOR_ID, matching_devices};
use hagibis_core::protocol::{Report, ZONE_COUNT};
use hagibis_core::runtime::{Driver, RuntimeEvent};
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    List,
    Devices,
    Probe,
    Query {
        command: u8,
        #[arg(long, default_value_t = 6)]
        kind: u8,
    },
    Run {
        #[arg(long)]
        config: Option<std::path::PathBuf>,
    },
    CheckConfig,
    CurrentApp,
    Applications,
    Icon {
        path: std::path::PathBuf,
    },
    SelfCheck,
    Monitor,
    MonitorInput {
        seconds: u64,
    },
    MonitorApps {
        seconds: u64,
    },
    SetKey {
        zone: u8,
        function: u32,
    },
    LedEffect {
        value: Option<u8>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let Some(command) = cli.command else {
        return hagibis_ui::run(Config::load()?);
    };
    if matches!(command, Command::CheckConfig) {
        let config = Config::load()?;
        config.validate()?;
        println!("Valid settings: {}", config_path()?.display());
        return Ok(());
    }
    if matches!(command, Command::Run { .. }) {
        let Command::Run { config } = command else {
            unreachable!()
        };
        let config = match config {
            Some(path) => Config::load_from(&path)?,
            None => Config::load()?,
        };
        return run_driver(config);
    }
    let api = HidApi::new()?;
    match command {
        Command::List => {
            for info in matching_devices(&api) {
                println!(
                    "{:04x}:{:04x} interface={} usage={:04x}:{:04x} path={}",
                    info.vendor_id(),
                    info.product_id(),
                    info.interface_number(),
                    info.usage_page(),
                    info.usage(),
                    info.path().to_string_lossy()
                );
            }
        }
        Command::Devices => {
            for device in hagibis_core::device::connected_devices(&api) {
                println!(
                    "id={} label={} vendor_path={} keyboard_path={} serial={} ambiguous={}",
                    device.id,
                    device.label(),
                    device.path,
                    device.keyboard_path.as_deref().unwrap_or(""),
                    device.serial_number.as_deref().unwrap_or(""),
                    device.ambiguous
                );
            }
        }
        Command::Probe => {
            let controller = Controller::open(&api)?;
            let version = controller.query(Report::version())?;
            println!("version={} raw={version}", version.version_string());
            let profile = controller.query(Report::profile())?;
            println!("profile={} raw={profile}", profile.profile_index());
            for zone in 0..ZONE_COUNT {
                let key = controller.query(Report::key(zone)?)?;
                println!(
                    "zone={zone} function=0x{:08x} raw={key}",
                    key.key_function()
                );
            }
        }
        Command::Query { command, kind } => {
            let controller = Controller::open(&api)?;
            let mut bytes = [0_u8; 64];
            bytes[..4].copy_from_slice(&[1, kind, command, 1]);
            println!("{}", controller.query(Report::new(bytes))?);
        }
        Command::Monitor => {
            let controller = Controller::open(&api)?;
            print_line("Monitoring UC1104 vendor reports; press Ctrl-C to stop.")?;
            loop {
                if let Some(report) = controller.read(250)? {
                    print_line(&report.to_string())?;
                }
            }
        }
        Command::CurrentApp => match hagibis_core::application::current() {
            Some(application) => {
                println!("process_id={}", application.process_id);
                println!("name={}", application.name);
                println!("executable={}", application.executable);
                println!(
                    "bundle_id={}",
                    application.bundle_id.as_deref().unwrap_or("")
                );
            }
            None => println!("No foreground application detected"),
        },
        Command::Applications => {
            for application in hagibis_core::application::available() {
                println!(
                    "name={} identifier={} terminal={} executable={}",
                    application.name,
                    application.identifier,
                    application.terminal,
                    application.executable
                );
            }
        }
        Command::Icon { path } => {
            let icon = hagibis_core::application::load_icon(&path)
                .ok_or_else(|| anyhow::anyhow!("cannot load icon: {}", path.display()))?;
            println!(
                "width={} height={} rgba_bytes={}",
                icon.width,
                icon.height,
                icon.rgba.len()
            );
        }
        Command::MonitorInput { seconds } => monitor_input(&api, seconds)?,
        Command::MonitorApps { seconds } => monitor_applications(seconds)?,
        Command::SetKey { zone, function } => {
            let controller = Controller::open(&api)?;
            let response = controller.query(Report::set_key(zone, function)?)?;
            println!("zone={zone} response={response}");
        }
        Command::LedEffect { value } => {
            let controller = Controller::open(&api)?;
            let request = value.map_or_else(Report::led_effect, Report::set_led_effect);
            let response = controller.query(request)?;
            println!("effect={} raw={response}", response.led_effect_value());
        }
        Command::SelfCheck => self_check()?,
        Command::Run { .. } | Command::CheckConfig => unreachable!(),
    }
    Ok(())
}

fn run_driver(config: Config) -> Result<()> {
    let (events, receiver) = std::sync::mpsc::channel();
    let driver = Driver::new(config.clone(), events)?;
    let running = Arc::new(AtomicBool::new(true));
    ctrlc::set_handler({
        let running = running.clone();
        move || running.store(false, Ordering::Release)
    })?;
    driver.start(config)?;
    print_line("Custom mode running; press Ctrl-C to restore firmware assignments and stop.")?;
    while running.load(Ordering::Acquire) {
        match receiver.recv_timeout(Duration::from_millis(250)) {
            Ok(RuntimeEvent::Active(active)) => {
                print_line(&format!("custom mode: {active}"))?;
                if !active {
                    break;
                }
            }
            Ok(RuntimeEvent::Action(action)) => print_line(&action)?,
            Ok(RuntimeEvent::Log(log)) => print_line(&log)?,
            Ok(RuntimeEvent::Application(Some(application))) => {
                print_line(&format!("foreground application: {}", application.name))?
            }
            Ok(RuntimeEvent::Application(None)) => {}
            Ok(RuntimeEvent::Error(error)) => eprintln!("{error}"),
            Ok(RuntimeEvent::RestoreFailed(error)) => {
                eprintln!("{error}");
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    driver.stop()?;
    Ok(())
}

fn print_line(line: &str) -> Result<()> {
    let mut output = std::io::stdout().lock();
    writeln!(output, "{line}")?;
    output.flush()?;
    Ok(())
}

fn self_check() -> Result<()> {
    use hagibis_core::config::{Action, Direction, MouseButton, RotationRule, SpeedBand};
    use hagibis_core::mapping::{Control, InputEvent, Mapper};

    let mut plaintext = [0_u8; 64];
    plaintext[..4].copy_from_slice(&[1, 4, 0x0b, 1]);
    let report = Report::new(plaintext);
    let ciphertext = "4a c5 c6 12 01 88 4a 2d 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad 38 90 c4 99 a3 60 aa ad";
    let ciphertext: Vec<u8> = ciphertext
        .split_whitespace()
        .map(|byte| u8::from_str_radix(byte, 16))
        .collect::<std::result::Result<_, _>>()?;
    anyhow::ensure!(report.encode().as_slice() == ciphertext.as_slice());
    anyhow::ensure!(Report::decode(&ciphertext)?.as_bytes() == report.as_bytes());
    println!("protocol: captured encryption and decode vectors match");
    anyhow::ensure!(Report::led_effect().access() == 1);
    let led_write = Report::set_led_effect(5);
    anyhow::ensure!(
        led_write.command() == 0x11 && led_write.access() == 4 && led_write.led_effect_value() == 5
    );
    println!("protocol: LED effect read/write frames match the verified layout");

    let mut config = Config {
        language: Some("zh-Hans".into()),
        ..Config::default()
    };
    config.bindings.rotation_rules.push(RotationRule {
        name: "key 1 fast clockwise".into(),
        direction: Some(Direction::Clockwise),
        held_keys: 1,
        knob_pressed: false,
        band: SpeedBand::Fast,
        action: Action::Mute,
        repeat: Some(3),
    });
    config.bindings.pressed_clockwise = Some(Action::NextTrack);
    config.bindings.pressed_counter_clockwise = Some(Action::PreviousTrack);
    config.bindings.knob_press = Action::LaunchApplication {
        target: "com.apple.Terminal".into(),
    };
    config.bindings.keys[1] = Action::OpenUrl {
        url: "https://example.com".into(),
    };
    config.bindings.keys[2] = Action::MouseClick {
        button: MouseButton::Back,
        clicks: 2,
    };
    config.bindings.keys[3] = Action::BrightnessUp;
    config.validate()?;
    anyhow::ensure!(
        Action::OpenUrl {
            url: "file:///tmp/test".into()
        }
        .validate()
        .is_err()
    );
    let mut mapper = Mapper::default();
    let now = Instant::now();
    anyhow::ensure!(
        mapper
            .handle(InputEvent::Press(Control::Key(0)), config.mapping(None))
            .is_none()
    );
    let slow = mapper
        .handle(
            InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: false,
                at: now,
            },
            config.mapping(None),
        )
        .expect("base rotation action");
    anyhow::ensure!(matches!(slow.action, Action::VolumeUp) && slow.repetitions == 1);
    let fast = mapper
        .handle(
            InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: false,
                at: now + Duration::from_millis(40),
            },
            config.mapping(None),
        )
        .expect("chord rotation action");
    anyhow::ensure!(matches!(fast.action, Action::Mute) && fast.repetitions == 3);
    mapper.handle(InputEvent::Release(Control::Key(0)), config.mapping(None));
    let accelerated = mapper
        .handle(
            InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: false,
                at: now + Duration::from_millis(80),
            },
            config.mapping(None),
        )
        .expect("accelerated base action");
    anyhow::ensure!(matches!(accelerated.action, Action::VolumeUp) && accelerated.repetitions == 5);
    println!("mapping: held-key chord and slow/fast behavior match");

    mapper.handle(InputEvent::Press(Control::Knob), config.mapping(None));
    let pressed = mapper
        .handle(
            InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: false,
                at: now + Duration::from_millis(200),
            },
            config.mapping(None),
        )
        .expect("pressed clockwise action");
    anyhow::ensure!(
        matches!(pressed.action, Action::NextTrack)
            && pressed.repetitions == 2
            && pressed.reason == "medium pressed clockwise rotation"
    );
    let pressed_back = mapper
        .handle(
            InputEvent::Rotate {
                direction: Direction::CounterClockwise,
                pressed_zone: true,
                at: now + Duration::from_millis(450),
            },
            config.mapping(None),
        )
        .expect("pressed counterclockwise action");
    anyhow::ensure!(
        matches!(pressed_back.action, Action::PreviousTrack)
            && pressed_back.repetitions == 1
            && pressed_back.reason == "slow pressed counterclockwise rotation"
    );
    mapper.handle(InputEvent::Release(Control::Knob), config.mapping(None));
    let inherited = Mapper::default()
        .handle(
            InputEvent::Rotate {
                direction: Direction::Clockwise,
                pressed_zone: true,
                at: now,
            },
            Config::default().mapping(None),
        )
        .expect("inherited pressed action");
    anyhow::ensure!(matches!(inherited.action, Action::VolumeUp));
    println!("mapping: pressed rotation overrides, acceleration, and inheritance match");

    use hagibis_core::application::{ActiveApplication, ApplicationChoice};
    use hagibis_core::config::{ApplicationProfile, TmuxDirection, TmuxOperation};
    let application_choice = ApplicationChoice::new(
        "iTerm2".into(),
        "/Applications/iTerm.app/Contents/MacOS/iTerm2".into(),
        Some("com.googlecode.iterm2".into()),
    );
    anyhow::ensure!(application_choice.terminal);
    config
        .profiles
        .push(ApplicationProfile::terminal_tmux(&application_choice));
    let serialized = toml::to_string_pretty(&config)?;
    let mut restored: Config = toml::from_str(&serialized)?;
    restored.validate()?;
    anyhow::ensure!(restored.language.as_deref() == Some("zh-Hans"));
    let terminal = ActiveApplication {
        process_id: 123,
        name: "iTerm2".into(),
        executable: "/Applications/iTerm.app/Contents/MacOS/iTerm2".into(),
        bundle_id: Some("com.googlecode.iterm2".into()),
    };
    let mapping = restored.mapping(Some(&terminal));
    anyhow::ensure!(mapping.profile_id == Some(0));
    let routed = mapper
        .handle(InputEvent::Press(Control::Key(0)), mapping)
        .expect("application-specific action");
    anyhow::ensure!(matches!(
        routed.action,
        Action::Tmux {
            operation: TmuxOperation::SelectPane {
                direction: TmuxDirection::Left
            },
            ..
        }
    ));
    anyhow::ensure!(routed.reason.starts_with("iTerm2 + tmux:"));
    let other = ActiveApplication {
        process_id: 456,
        name: "TextEdit".into(),
        executable: "/System/Applications/TextEdit.app/Contents/MacOS/TextEdit".into(),
        bundle_id: Some("com.apple.TextEdit".into()),
    };
    anyhow::ensure!(restored.mapping(Some(&other)).profile_id.is_none());
    let connected = hagibis_core::device::ConnectedDevice {
        id: "usb:test-device".into(),
        path: "session:test-vendor".into(),
        keyboard_path: Some("session:test-keyboard".into()),
        serial_number: None,
        topology: Some("usb:test-device".into()),
        ambiguous: false,
    };
    restored.configure_device(&connected).bindings.clockwise = Action::Mute;
    anyhow::ensure!(matches!(
        restored
            .mapping_for(Some("usb:test-device"), None)
            .bindings
            .clockwise,
        Action::Mute
    ));
    anyhow::ensure!(matches!(
        restored.mapping(None).bindings.clockwise,
        Action::VolumeUp
    ));
    restored.validate()?;
    println!(
        "profiles and language: TOML round-trip, generic terminal routing, per-device mappings, and global fallback match"
    );
    Ok(())
}

fn monitor_applications(seconds: u64) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut previous = None;
    while Instant::now() < deadline {
        let current = hagibis_core::application::current();
        if current != previous {
            match &current {
                Some(application) => print_line(&format!(
                    "foreground application: {} (pid {}, {})",
                    application.name, application.process_id, application.executable
                ))?,
                None => print_line("foreground application: unavailable")?,
            }
            previous = current;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn monitor_input(api: &HidApi, seconds: u64) -> Result<()> {
    let wanted = [(1, 2, "mouse"), (1, 6, "keyboard"), (12, 1, "consumer")];
    let mut devices = Vec::new();
    for (usage_page, usage, label) in wanted {
        if let Some(info) = api.device_list().find(|info| {
            info.vendor_id() == VENDOR_ID
                && info.product_id() == PRODUCT_ID
                && info.usage_page() == usage_page
                && info.usage() == usage
        }) {
            match info.open_device(api) {
                Ok(device) => devices.push((label, device)),
                Err(error) => eprintln!("cannot open {label}: {error}"),
            }
        }
    }
    let deadline = Instant::now() + Duration::from_secs(seconds);
    std::thread::scope(|scope| {
        for (label, device) in devices {
            scope.spawn(move || {
                let mut buffer = [0_u8; 64];
                while Instant::now() < deadline {
                    match device.read_timeout(&mut buffer, 100) {
                        Ok(count) if count > 0 => {
                            let bytes: Vec<String> = buffer[..count]
                                .iter()
                                .map(|byte| format!("{byte:02x}"))
                                .collect();
                            println!("{label}: {}", bytes.join(" "));
                        }
                        Ok(_) => {}
                        Err(error) => {
                            eprintln!("{label}: {error}");
                            break;
                        }
                    }
                }
            });
        }
    });
    Ok(())
}
