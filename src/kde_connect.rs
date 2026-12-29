//! Device status from KDE Connect's session D-Bus service.

use std::{
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use slint::ComponentHandle;
use zbus::{Connection, ObjectPath, block_on, connection::Builder};

use crate::{
    KdeAction, KdeConnectRow, KdeConnectWindow, KdePairRow, KdePairState, TopBar,
    bus::{Properties, call, get},
    launcher, models,
    system::Action,
};

const SERVICE: &str = "org.kde.kdeconnect";
const ROOT: &str = "/modules/kdeconnect";
const INTERVAL: Duration = Duration::from_secs(5);
pub(crate) const SIZE: (u32, u32) = (520, 600);

pub(crate) fn available() -> bool {
    launcher::is_installed("kdeconnect-cli")
}

pub(crate) fn connect(
    window: &KdeConnectWindow,
    actions: &Sender<Action>,
    share: impl Fn(String) + 'static,
) {
    window.on_device_action({
        let window = window.as_weak();
        let actions = actions.clone();
        move |kind, id, code| {
            let Some(window) = window.upgrade() else {
                return;
            };
            if window.get_request_active() {
                return;
            }

            window.set_active_action(kind);
            window.set_active_device(id.clone());
            window.set_request_complete(false);
            window.set_request_active(true);
            let action = match kind {
                KdeAction::Refresh | KdeAction::Discover => None,
                KdeAction::Share => {
                    share(id.to_string());
                    return;
                }
                KdeAction::Ring => Some(DeviceAction::Ring),
                KdeAction::Ping => Some(DeviceAction::Ping),
                KdeAction::Clipboard => Some(DeviceAction::Clipboard),
                KdeAction::Browse => Some(DeviceAction::Browse),
                KdeAction::Pair => Some(DeviceAction::Pair),
                KdeAction::Accept => Some(DeviceAction::Accept(code.to_string())),
                KdeAction::Cancel => Some(DeviceAction::Cancel),
            };
            let command = action.map_or(Command::Refresh, |action| {
                Command::Device(id.to_string(), action)
            });
            if actions.send(Action::KdeConnect(command)).is_err() {
                window.set_request_complete(true);
            }
        }
    });
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum Status {
    #[default]
    Waiting,
    Unavailable,
    Devices(Vec<Device>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Device {
    id: String,
    name: String,
    kind: String,
    connected: bool,
    pairing: KdePairState,
    verification: String,
    connection: String,
    battery: Option<Battery>,
    cellular: Option<Cellular>,
    notifications: Option<usize>,
    can_ring: bool,
    can_ping: bool,
    can_clipboard: bool,
    can_browse: bool,
    can_share: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Cellular {
    level: i32,
    network: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum Command {
    Refresh,
    Device(String, DeviceAction),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum DeviceAction {
    Ring,
    Ping,
    Clipboard,
    Browse,
    Share(String),
    Pair,
    Accept(String),
    Cancel,
}

impl DeviceAction {
    fn error_message(&self) -> &'static str {
        match self {
            Self::Ring => "could not ring the device",
            Self::Ping => "could not send ping",
            Self::Clipboard => "could not send the clipboard",
            Self::Browse => "could not open Dolphin",
            Self::Share(_) => "could not share the file",
            Self::Pair => "could not request pairing",
            Self::Accept(_) => "could not accept pairing",
            Self::Cancel => "could not cancel pairing",
        }
    }

    fn perform(&self, bus: &Connection, device: &Device) -> bool {
        if !device.connected {
            return false;
        }
        let id = &device.id;
        match self {
            Self::Ring => {
                device.can_ring && plugin_call::<()>(bus, id, "findmyphone", "ring").is_ok()
            }
            Self::Ping => device.can_ping && plugin_call::<()>(bus, id, "ping", "sendPing").is_ok(),
            Self::Clipboard => {
                device.can_clipboard
                    && plugin_call::<()>(bus, id, "clipboard", "sendClipboard").is_ok()
            }
            Self::Browse => device.can_browse && open_dolphin(id),
            Self::Share(uri) => {
                device.can_share
                    && crate::file_dialog::read_uri(uri).is_some_and(|path| path.is_file())
                    && ObjectPath::try_from(format!("{ROOT}/devices/{id}/share")).is_ok_and(
                        |path| {
                            call::<()>(
                                bus,
                                SERVICE,
                                &path,
                                "org.kde.kdeconnect.device.share",
                                "shareUrl",
                                &(uri,),
                            )
                            .is_ok()
                        },
                    )
            }
            Self::Pair | Self::Accept(_) | Self::Cancel => {
                let path = format!("{ROOT}/devices/{id}");
                let interface = "org.kde.kdeconnect.device";
                let Ok(current) = properties(bus, &path, interface) else {
                    return false;
                };
                let Some(method) = self.pairing_method(&current) else {
                    return false;
                };
                let Ok(path) = ObjectPath::try_from(path) else {
                    return false;
                };
                call::<()>(bus, SERVICE, &path, interface, method, &()).is_ok()
            }
        }
    }

    fn pairing_method(&self, current: &Properties) -> Option<&'static str> {
        match (self, pairing(current)) {
            (Self::Pair, KdePairState::Available) => Some("requestPairing"),
            (Self::Accept(code), KdePairState::Incoming)
                if !code.is_empty()
                    && get::<String>(current, "verificationKey").as_ref() == Some(code) =>
            {
                Some("acceptPairing")
            }
            (Self::Cancel, KdePairState::Incoming | KdePairState::Requested) => {
                Some("cancelPairing")
            }
            _ => None,
        }
    }
}

fn open_dolphin(id: &str) -> bool {
    if !launcher::is_installed("dolphin") {
        return false;
    }
    // Dolphin's KDE Connect KIO worker mounts the device as needed.
    let app = launcher::App {
        command: vec!["dolphin".into(), format!("kdeconnect://{id}/")],
        ..launcher::App::default()
    };
    thread::Builder::new()
        .name("dolphin".into())
        .spawn(move || {
            if let Err(error) = launcher::run(&app) {
                eprintln!("rillway: could not open Dolphin: {error}");
            }
        })
        .is_ok()
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Battery {
    charge: u8,
    charging: bool,
}

#[derive(Default)]
pub(crate) struct Sampler {
    watching: bool,
    read: Option<Instant>,
    connection: Option<Connection>,
    status: Status,
    pub(crate) completed: u64,
}

impl Sampler {
    pub(crate) fn watch(&mut self, watching: bool) {
        if self.watching != watching {
            *self = Self {
                watching,
                completed: self.completed,
                ..Self::default()
            };
        }
    }

    pub(crate) fn sample(&mut self) -> Status {
        if self.watching && self.read.is_none_or(|read| read.elapsed() >= INTERVAL) {
            if self.connection.is_none() && available() {
                self.connection = block_on(
                    Builder::session()
                        .method_timeout(Duration::from_secs(2))
                        .build(),
                )
                .ok();
            }
            self.status = match self.connection.as_ref().and_then(|bus| devices(bus).ok()) {
                Some(devices) => Status::Devices(devices),
                None => {
                    self.connection = None;
                    Status::Unavailable
                }
            };
            self.read = Some(Instant::now());
        }
        self.status.clone()
    }

    pub(crate) fn perform(&mut self, command: Command) {
        let error = match &command {
            Command::Refresh => "could not refresh devices",
            Command::Device(_, action) => action.error_message(),
        };
        let success = self.connection.as_ref().is_some_and(|bus| match command {
            Command::Refresh => call::<()>(
                bus,
                SERVICE,
                &ObjectPath::from_static_str_unchecked(ROOT),
                "org.kde.kdeconnect.daemon",
                "forceOnNetworkChange",
                &(),
            )
            .is_ok(),
            Command::Device(id, action) => self
                .status
                .devices()
                .iter()
                .find(|device| device.id == id)
                .is_some_and(|device| action.perform(bus, device)),
        });
        if !success {
            eprintln!("rillway: KDE Connect {error}");
        }
        self.completed += 1;
        self.read = None;
    }
}

fn devices(bus: &Connection) -> zbus::Result<Vec<Device>> {
    let ids: Vec<String> = call(
        bus,
        SERVICE,
        &ObjectPath::from_static_str_unchecked(ROOT),
        "org.kde.kdeconnect.daemon",
        "devices",
        &(false, false),
    )?;
    let mut devices: Vec<_> = ids.iter().filter_map(|id| read_device(bus, id)).collect();
    devices.sort_by_cached_key(|device| {
        (
            device.pairing != KdePairState::Paired,
            !device.connected,
            device.kind != "phone",
            device.battery.is_none(),
            device.name.to_lowercase(),
        )
    });
    Ok(devices)
}

fn properties(bus: &Connection, path: &str, interface: &str) -> zbus::Result<Properties> {
    call(
        bus,
        SERVICE,
        &ObjectPath::try_from(path)?,
        "org.freedesktop.DBus.Properties",
        "GetAll",
        &(interface,),
    )
}

fn plugin_call<T: serde::de::DeserializeOwned + zbus::Type>(
    bus: &Connection,
    id: &str,
    plugin: &str,
    method: &str,
) -> zbus::Result<T> {
    call(
        bus,
        SERVICE,
        &ObjectPath::try_from(format!("{ROOT}/devices/{id}/{plugin}"))?,
        &format!("org.kde.kdeconnect.device.{plugin}"),
        method,
        &(),
    )
}

fn read_device(bus: &Connection, id: &str) -> Option<Device> {
    let path = format!("{ROOT}/devices/{id}");
    let device = properties(bus, &path, "org.kde.kdeconnect.device").ok()?;
    let connected = get(&device, "isReachable").unwrap_or(false);
    let pairing = pairing(&device);
    let paired = pairing == KdePairState::Paired;
    if !connected && !paired {
        return None;
    }
    let plugin_properties = |plugin: &str| {
        properties(
            bus,
            &format!("{path}/{plugin}"),
            &format!("org.kde.kdeconnect.device.{plugin}"),
        )
        .ok()
    };
    let plugins: Vec<String> = if connected && paired {
        call(
            bus,
            SERVICE,
            &ObjectPath::try_from(path.as_str()).ok()?,
            "org.kde.kdeconnect.device",
            "loadedPlugins",
            &(),
        )
        .unwrap_or_default()
    } else {
        Vec::new()
    };
    let has = |plugin: &str| plugins.iter().any(|name| name == plugin);
    let battery = (connected && paired)
        .then(|| plugin_properties("battery"))
        .flatten()
        .and_then(|data| read_battery(&data));
    let cellular = has("kdeconnect_connectivity_report")
        .then(|| plugin_properties("connectivity_report"))
        .flatten()
        .and_then(|data| read_cellular(&data));
    let notifications = has("kdeconnect_notifications")
        .then(|| {
            plugin_call::<Vec<String>>(bus, id, "notifications", "activeNotifications")
                .ok()
                .map(|ids| ids.len())
        })
        .flatten();
    Some(Device {
        id: id.into(),
        name: get(&device, "name")?,
        kind: get(&device, "type").unwrap_or_default(),
        connected,
        pairing,
        verification: if matches!(pairing, KdePairState::Incoming | KdePairState::Requested) {
            get(&device, "verificationKey").unwrap_or_default()
        } else {
            String::new()
        },
        connection: get(&device, "connectionDescription").unwrap_or_default(),
        battery,
        cellular,
        notifications,
        can_ring: has("kdeconnect_findmyphone"),
        can_ping: has("kdeconnect_ping"),
        can_clipboard: has("kdeconnect_clipboard"),
        can_browse: has("kdeconnect_sftp"),
        can_share: has("kdeconnect_share"),
    })
}

fn pairing(properties: &Properties) -> KdePairState {
    if get(properties, "isPaired") == Some(true) {
        KdePairState::Paired
    } else if get(properties, "isPairRequestedByPeer") == Some(true) {
        KdePairState::Incoming
    } else if get(properties, "isPairRequested") == Some(true) {
        KdePairState::Requested
    } else {
        KdePairState::Available
    }
}

fn read_battery(properties: &Properties) -> Option<Battery> {
    let charge: i32 = get(properties, "charge")?;
    (0..=100).contains(&charge).then(|| Battery {
        charge: charge as u8,
        charging: get(properties, "isCharging").unwrap_or(false),
    })
}

fn read_cellular(properties: &Properties) -> Option<Cellular> {
    let level: i32 = get(properties, "cellularNetworkStrength")?;
    (0..=4).contains(&level).then(|| Cellular {
        level,
        network: get(properties, "cellularNetworkType").unwrap_or_default(),
    })
}

impl Status {
    fn devices(&self) -> &[Device] {
        match self {
            Self::Devices(devices) => devices,
            _ => &[],
        }
    }

    pub(crate) fn show_on_bar(&self, bar: &TopBar) {
        let current = self
            .devices()
            .iter()
            .find(|device| device.connected && device.pairing == KdePairState::Paired);
        let battery = current.and_then(|device| device.battery);
        bar.set_kde_connect_connected(current.is_some());
        bar.set_kde_connect_reading(
            battery
                .map(|battery| format!("{}%", battery.charge))
                .unwrap_or_default()
                .into(),
        );
        bar.set_kde_connect_charging(battery.is_some_and(|battery| battery.charging));
        bar.set_kde_connect_charge(battery.map_or(-1, |battery| i32::from(battery.charge)));
        bar.set_kde_connect_low(
            battery.is_some_and(|battery| battery.charge <= 20 && !battery.charging),
        );
    }

    pub(crate) fn show(&self, window: &KdeConnectWindow) {
        let devices = self.devices();
        let paired = || {
            devices
                .iter()
                .filter(|device| device.pairing == KdePairState::Paired)
        };
        window.set_summary(match self {
            Self::Devices(_) => format!(
                "{} connected  ·  {} paired",
                paired().filter(|device| device.connected).count(),
                paired().count()
            )
            .into(),
            _ => "".into(),
        });
        window.set_empty_message(
            match self {
                Self::Waiting => "Waiting for KDE Connect",
                Self::Unavailable => "KDE Connect service is unavailable",
                Self::Devices(_) => "No paired devices",
            }
            .into(),
        );
        let candidates: Vec<_> = devices
            .iter()
            .filter(|device| device.pairing != KdePairState::Paired)
            .map(|device| KdePairRow {
                id: device.id.as_str().into(),
                name: device.name.as_str().into(),
                state: device.pairing,
                verification: device.verification.as_str().into(),
            })
            .collect();
        window.set_has_pair_request(
            candidates
                .iter()
                .any(|row| row.state == KdePairState::Incoming),
        );
        window.set_candidates(models::update(window.get_candidates(), candidates));
        let rows = paired()
            .map(|device| {
                let kind = match device.kind.as_str() {
                    "phone" => "Phone",
                    "tablet" => "Tablet",
                    "laptop" => "Laptop",
                    "desktop" => "Desktop",
                    "tv" => "TV",
                    _ => "Device",
                };
                let status = if device.connected {
                    "Connected"
                } else {
                    "Offline"
                };
                KdeConnectRow {
                    id: device.id.as_str().into(),
                    name: device.name.as_str().into(),
                    detail: format!("{kind} · {status}").into(),
                    connection: if device.connected {
                        device.connection.as_str().into()
                    } else {
                        "".into()
                    },
                    connected: device.connected,
                    charge: device
                        .battery
                        .map_or(-1, |battery| i32::from(battery.charge)),
                    charging: device.battery.is_some_and(|battery| battery.charging),
                    signal: device
                        .cellular
                        .as_ref()
                        .map_or(-1, |cellular| cellular.level),
                    network: device
                        .cellular
                        .as_ref()
                        .map_or("", |cellular| cellular.network.as_str())
                        .into(),
                    notifications: device
                        .notifications
                        .and_then(|count| i32::try_from(count).ok())
                        .unwrap_or(-1),
                    can_ring: device.can_ring,
                    can_ping: device.can_ping,
                    can_clipboard: device.can_clipboard,
                    can_browse: device.can_browse,
                    can_share: device.can_share,
                }
            })
            .collect();
        window.set_devices(models::update(window.get_devices(), rows));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use zbus::{OwnedVariant, Variant};

    pub(crate) fn phone() -> Device {
        Device {
            id: "phone_id".into(),
            name: "Phone".into(),
            kind: "phone".into(),
            connected: true,
            pairing: KdePairState::Paired,
            verification: String::new(),
            connection: "LAN".into(),
            battery: Some(Battery {
                charge: 42,
                charging: true,
            }),
            cellular: Some(Cellular {
                level: 2,
                network: "LTE".into(),
            }),
            notifications: Some(2),
            can_ring: true,
            can_ping: true,
            can_clipboard: true,
            can_browse: true,
            can_share: true,
        }
    }

    pub(crate) fn nearby() -> Device {
        Device {
            id: "nearby_id".into(),
            name: "Nearby phone".into(),
            pairing: KdePairState::Available,
            battery: None,
            notifications: None,
            can_ring: false,
            can_ping: false,
            can_clipboard: false,
            can_browse: false,
            can_share: false,
            ..phone()
        }
    }

    #[test]
    fn pairing_actions_require_the_current_request_and_code() -> zbus::Result<()> {
        let mut properties = Properties::new();
        let accept = DeviceAction::Accept("123456".into());
        assert_eq!(
            DeviceAction::Pair.pairing_method(&properties),
            Some("requestPairing")
        );
        assert_eq!(accept.pairing_method(&properties), None);
        properties.insert("isPairRequestedByPeer".into(), OwnedVariant::from(true));
        properties.insert(
            "verificationKey".into(),
            OwnedVariant::try_from(Variant::from("123456"))?,
        );
        assert_eq!(accept.pairing_method(&properties), Some("acceptPairing"));
        assert_eq!(
            DeviceAction::Cancel.pairing_method(&properties),
            Some("cancelPairing")
        );
        assert_eq!(DeviceAction::Pair.pairing_method(&properties), None);
        properties.insert(
            "verificationKey".into(),
            OwnedVariant::try_from(Variant::from("654321"))?,
        );
        assert_eq!(accept.pairing_method(&properties), None);
        Ok(())
    }

    #[test]
    fn remote_battery_distinguishes_empty_from_unknown() -> zbus::Result<()> {
        let mut properties = Properties::new();
        assert_eq!(read_battery(&properties), None);
        for (charge, expected) in [(-1, None), (0, Some(0)), (100, Some(100)), (101, None)] {
            properties.insert(
                "charge".into(),
                OwnedVariant::try_from(Variant::from(charge))?,
            );
            assert_eq!(
                read_battery(&properties).map(|battery| battery.charge),
                expected
            );
        }
        Ok(())
    }

    #[test]
    fn cellular_report_distinguishes_no_signal_from_missing_data() -> zbus::Result<()> {
        let mut properties = Properties::new();
        assert_eq!(read_cellular(&properties), None);
        properties.insert(
            "cellularNetworkType".into(),
            OwnedVariant::try_from(Variant::from("LTE"))?,
        );
        for (level, expected) in [(-1, None), (0, Some(0)), (4, Some(4)), (5, None)] {
            properties.insert(
                "cellularNetworkStrength".into(),
                OwnedVariant::try_from(Variant::from(level))?,
            );
            assert_eq!(
                read_cellular(&properties).map(|data| (data.level, data.network)),
                expected.map(|level| (level, "LTE".to_owned()))
            );
        }
        Ok(())
    }
}
