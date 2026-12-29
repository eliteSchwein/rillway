use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    battery::{self, Battery},
    gpu, hyprland, kde_connect,
};

const NETWORK_INTERFACES: &str = "/sys/class/net";
const OUTPUT: &str = "@DEFAULT_AUDIO_SINK@";
const MICROPHONE: &str = "@DEFAULT_AUDIO_SOURCE@";

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Snapshot {
    /// Whether a wired connection is up, or `None` without a port for one.
    pub(crate) wired: Option<bool>,
    /// Whether a tunnel of a VPN is up.
    pub(crate) vpn: bool,
    pub(crate) wifi: Option<Wifi>,
    pub(crate) bluetooth: Option<Bluetooth>,
    pub(crate) output: Option<Audio>,
    pub(crate) gpus: Vec<gpu::Reading>,
    pub(crate) batteries: Vec<Battery>,
    pub(crate) display_effects: hyprland::DisplayEffects,
    pub(crate) kde_connect: kde_connect::Status,
    pub(crate) kde_connect_completed: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Wifi {
    Off,
    Disconnected,
    Connected { signal: Option<i32> },
}

#[derive(Debug, PartialEq)]
pub(crate) enum Bluetooth {
    Off,
    On { connections: usize },
}

#[derive(Debug, PartialEq)]
pub(crate) struct Audio {
    pub(crate) percent: i32,
    pub(crate) muted: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum Action {
    /// Contains the change in percent, as for the brightness.
    NudgeVolume(i32),
    ToggleMute,
    ToggleMicrophone,
    ToggleScreenSharePrivacy,
    ToggleBlur,
    NudgeBrightness(i32),
    /// Reads everything again.
    Refresh,
    WatchKdeConnect(bool),
    KdeConnect(kde_connect::Command),
}

/// Samples and runs actions on its own thread because system services may respond slowly.
/// The thread ends once the returned sender is dropped or `publish` returns false.
pub(crate) fn start(
    mut publish: impl FnMut(Snapshot) -> bool + Send + 'static,
) -> io::Result<Sender<Action>> {
    let (sender, receiver) = mpsc::channel();
    thread::Builder::new()
        .name("system".into())
        .spawn(move || {
            let mut gpus = gpu::Sampler::default();
            let mut batteries = battery::Sampler::default();
            let mut kde_connect = kde_connect::Sampler::default();
            while publish(sample(&mut gpus, &mut batteries, &mut kde_connect)) {
                let first = match receiver.recv_timeout(Duration::from_secs(1)) {
                    Ok(action) => action,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                };
                for action in std::iter::once(first).chain(receiver.try_iter()) {
                    match action {
                        Action::WatchKdeConnect(watch) => kde_connect.watch(watch),
                        Action::KdeConnect(command) => kde_connect.perform(command),
                        action => {
                            if let Err(error) = perform(action) {
                                eprintln!("rillway: system action failed: {error}");
                            }
                        }
                    }
                }
            }
        })?;
    Ok(sender)
}

fn sample(
    gpus: &mut gpu::Sampler,
    batteries: &mut battery::Sampler,
    kde_connect: &mut kde_connect::Sampler,
) -> Snapshot {
    Snapshot {
        wired: wired(Path::new(NETWORK_INTERFACES)),
        vpn: vpn(Path::new(NETWORK_INTERFACES)),
        wifi: wifi(),
        bluetooth: bluetooth(),
        output: output(),
        gpus: gpus.sample(),
        batteries: batteries.sample(),
        display_effects: hyprland::display_effects(),
        kde_connect: kde_connect.sample(),
        kde_connect_completed: kde_connect.completed,
    }
}

pub(crate) fn perform(action: Action) -> io::Result<()> {
    let step = |change: i32| format!("{}%{}", change.abs(), if change < 0 { '-' } else { '+' });
    let run = |program, arguments: &[&str]| command_output(program, arguments).map(drop);
    match action {
        Action::NudgeVolume(change) => run(
            "wpctl",
            &["set-volume", "--limit", "1.0", OUTPUT, &step(change)],
        ),
        Action::ToggleMute => run("wpctl", &["set-mute", OUTPUT, "toggle"]),
        Action::ToggleMicrophone => run("wpctl", &["set-mute", MICROPHONE, "toggle"]),
        Action::ToggleScreenSharePrivacy => hyprland::toggle_screen_share_privacy(),
        Action::ToggleBlur => hyprland::toggle_blur(),
        // The class keeps it from changing the lights of a keyboard.
        Action::NudgeBrightness(change) => run(
            "brightnessctl",
            &["--class=backlight", "--quiet", "set", &step(change)],
        ),
        Action::Refresh | Action::WatchKdeConnect(_) | Action::KdeConnect(_) => Ok(()),
    }
}

/// USB adapters only have an interface while they are plugged in.
fn wired(interfaces: &Path) -> Option<bool> {
    fs::read_dir(interfaces)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        // Bridges and tunnels have no backing device; type 1 is Ethernet.
        .filter(|interface| {
            interface.join("device").exists()
                && !interface.join("wireless").exists()
                && fs::read_to_string(interface.join("type")).is_ok_and(|kind| kind.trim() == "1")
        })
        .map(|interface| is_up(&interface))
        .reduce(|one, other| one || other)
}

/// Looks at the interfaces, because not every VPN uses NetworkManager.
fn vpn(interfaces: &Path) -> bool {
    let read = |interface: &Path, attribute: &str| {
        fs::read_to_string(interface.join(attribute)).unwrap_or_default()
    };
    fs::read_dir(interfaces)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .any(|interface| {
            is_tunnel(
                &read(&interface, "uevent"),
                &read(&interface, "tun_flags"),
                &read(&interface, "flags"),
            )
        })
}

/// Tunnels report no state of their own, only whether they were turned on.
fn is_tunnel(properties: &str, tunnel_flags: &str, flags: &str) -> bool {
    const UP: u32 = 0x1;
    // The other kind, TAP, mostly belongs to virtual machines.
    const TUN: u32 = 0x1;
    let has = |flags: &str, flag| {
        u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16)
            .is_ok_and(|flags| flags & flag != 0)
    };
    let is_wireguard = properties.lines().any(|line| line == "DEVTYPE=wireguard");
    has(flags, UP) && (is_wireguard || has(tunnel_flags, TUN))
}

fn is_up(interface: &Path) -> bool {
    fs::read_to_string(interface.join("operstate")).is_ok_and(|state| state.trim() == "up")
}

fn wifi() -> Option<Wifi> {
    let mut interfaces: Vec<String> = entry_names(NETWORK_INTERFACES)
        .into_iter()
        .filter(|name| {
            Path::new(NETWORK_INTERFACES)
                .join(name)
                .join("wireless")
                .is_dir()
        })
        .collect();
    interfaces.sort();
    let connected = interfaces
        .iter()
        .find(|name| is_up(&Path::new(NETWORK_INTERFACES).join(name)));
    if let Some(interface) = connected {
        let signal = fs::read_to_string("/proc/net/wireless")
            .ok()
            .and_then(|table| parse_signal(&table, interface));
        return Some(Wifi::Connected { signal });
    }
    if interfaces.is_empty() {
        return None;
    }
    Some(if wifi_blocked() {
        Wifi::Off
    } else {
        Wifi::Disconnected
    })
}

fn wifi_blocked() -> bool {
    let read = |switch: &str, attribute: &str| {
        fs::read_to_string(format!("/sys/class/rfkill/{switch}/{attribute}")).unwrap_or_default()
    };
    let switches: Vec<String> = entry_names("/sys/class/rfkill")
        .into_iter()
        .filter(|switch| read(switch, "type").trim() == "wlan")
        .collect();
    !switches.is_empty()
        && switches
            .iter()
            .all(|switch| read(switch, "soft").trim() == "1" || read(switch, "hard").trim() == "1")
}

fn parse_signal(table: &str, interface: &str) -> Option<i32> {
    // The kernel reports cfg80211 link quality on a scale from 0 to 70.
    const MAX_QUALITY: f32 = 70.0;
    let quality: f32 = table
        .lines()
        .find_map(|line| line.trim_start().strip_prefix(interface)?.strip_prefix(':'))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((100.0 * quality / MAX_QUALITY).round().clamp(0.0, 100.0) as i32)
}

fn bluetooth() -> Option<Bluetooth> {
    let names = entry_names("/sys/class/bluetooth");
    let adapter = names.iter().filter(|name| !name.contains(':')).min()?;
    // An adapter can be powered off without being blocked by rfkill, so ask BlueZ.
    let path = format!("/org/bluez/{adapter}");
    let arguments = [
        "--system",
        "--auto-start=no",
        "--timeout=2",
        "get-property",
        "org.bluez",
        &path,
        "org.bluez.Adapter1",
        "Powered",
    ];
    let powered = command_output("busctl", &arguments).ok()?;
    parse_bluetooth(&powered, connection_count(&names, adapter))
}

/// The kernel lists every open connection next to its adapter, for example `hci0:11`.
fn connection_count(names: &[String], adapter: &str) -> usize {
    names
        .iter()
        .filter(|name| {
            name.strip_prefix(adapter)
                .is_some_and(|suffix| suffix.starts_with(':'))
        })
        .count()
}

fn parse_bluetooth(powered: &str, connections: usize) -> Option<Bluetooth> {
    match powered.trim() {
        "b true" => Some(Bluetooth::On { connections }),
        "b false" => Some(Bluetooth::Off),
        _ => None,
    }
}

fn output() -> Option<Audio> {
    parse_volume(&command_output("wpctl", &["get-volume", OUTPUT]).ok()?)
}

fn parse_volume(output: &str) -> Option<Audio> {
    let mut fields = output.trim().strip_prefix("Volume:")?.split_whitespace();
    let volume: f32 = fields.next()?.parse().ok()?;
    Some(Audio {
        percent: (100.0 * volume).round() as i32,
        muted: fields.next() == Some("[MUTED]"),
    })
}

fn command_output(program: &str, arguments: &[&str]) -> io::Result<String> {
    let output = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| io::Error::new(error.kind(), format!("{program}: {error}")))?;
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::other(format!("{program}: {}", message.trim())));
    }
    String::from_utf8(output.stdout).map_err(io::Error::other)
}

fn entry_names(directory: &str) -> Vec<String> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_is_read_for_the_matching_interface() {
        let table = "Inter-| sta-|   Quality\n face | tus | link level noise\n \
                     wlan0: 0000   35.  -75.  -256\n wlan01: 0000   70.  -40.  -256\n";
        assert_eq!(parse_signal(table, "wlan0"), Some(50));
        assert_eq!(parse_signal(table, "wlan01"), Some(100));
        assert_eq!(parse_signal(table, "wlan1"), None);
    }

    #[test]
    fn wired_needs_a_physical_port() -> io::Result<()> {
        let root = std::env::temp_dir().join(format!("rillway-wired-{}", std::process::id()));
        let add = |name: &str, state: &str, directories: &[&str]| -> io::Result<()> {
            let interface = root.join(name);
            fs::create_dir_all(&interface)?;
            for directory in directories {
                fs::create_dir_all(interface.join(directory))?;
            }
            fs::write(interface.join("type"), "1\n")?;
            fs::write(interface.join("operstate"), state)
        };
        assert_eq!(wired(&root), None);
        add("docker0", "up\n", &[])?;
        add("wlan0", "up\n", &["device", "wireless"])?;
        assert_eq!(wired(&root), None);
        add("usb0", "down\n", &["device"])?;
        assert_eq!(wired(&root), Some(false));
        add("eth0", "up\n", &["device"])?;
        assert_eq!(wired(&root), Some(true));
        fs::remove_dir_all(root)
    }

    #[test]
    fn tunnels_are_recognized() {
        let wireguard = "DEVTYPE=wireguard\nINTERFACE=proton0\n";
        assert!(is_tunnel(wireguard, "", "0x91\n"));
        assert!(!is_tunnel(wireguard, "", "0x90\n"));
        assert!(is_tunnel("INTERFACE=tun0\n", "0x1001\n", "0x1091\n"));
        // A virtual machine, a container and the kill switch of a VPN.
        assert!(!is_tunnel("INTERFACE=vnet0\n", "0x1002\n", "0x1003\n"));
        assert!(!is_tunnel("DEVTYPE=bridge\n", "", "0x1003\n"));
        assert!(!is_tunnel("INTERFACE=pvpnksintrf0\n", "", "0x83\n"));
        assert!(!vpn(Path::new("/does/not/exist")));
    }

    #[test]
    fn volume_handles_mute_boost_and_errors() {
        let audio = |percent, muted| Some(Audio { percent, muted });
        assert_eq!(parse_volume("Volume: 0.80\n"), audio(80, false));
        assert_eq!(parse_volume("Volume: 0.29 [MUTED]\n"), audio(29, true));
        assert_eq!(parse_volume("Volume: 1.50\n"), audio(150, false));
        assert_eq!(parse_volume("Translate ID error"), None);
    }

    #[test]
    fn bluetooth_reports_power_and_connections() {
        let names = ["hci0", "hci0:11", "hci0:12", "hci1", "hci1:1"].map(String::from);
        let connections = connection_count(&names, "hci0");
        assert_eq!(
            parse_bluetooth("b true\n", connections),
            Some(Bluetooth::On { connections: 2 })
        );
        assert_eq!(parse_bluetooth("b false\n", 0), Some(Bluetooth::Off));
        assert_eq!(parse_bluetooth("", 0), None);
    }
}
