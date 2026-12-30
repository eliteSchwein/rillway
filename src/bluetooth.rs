//! Reads and changes the devices of BlueZ, and searches for new ones.

use std::io;

use zbus::{Connection, OwnedObjectPath};

use crate::bus::{Objects, call, get, objects, set};

pub(crate) const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bluetooth {
    pub(crate) is_on: bool,
    pub(crate) adapter: OwnedObjectPath,
    /// The paired ones, of which the connected ones come first.
    pub(crate) devices: Vec<Device>,
    /// Those that are not paired. BlueZ forgets them some time after a search.
    pub(crate) nearby: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Device {
    pub(crate) path: OwnedObjectPath,
    pub(crate) name: String,
    pub(crate) is_connected: bool,
    /// In percent.
    pub(crate) battery: Option<u8>,
    /// Whether the current search has found it.
    pub(crate) has_signal: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    SetPower(OwnedObjectPath, bool),
    Connect(OwnedObjectPath),
    Disconnect(OwnedObjectPath),
    /// Ends the pairing.
    Forget {
        adapter: OwnedObjectPath,
        device: OwnedObjectPath,
    },
}

impl Command {
    pub(crate) fn object(&self) -> &OwnedObjectPath {
        let (Self::SetPower(path, _)
        | Self::Connect(path)
        | Self::Disconnect(path)
        | Self::Forget { device: path, .. }) = self;
        path
    }
}

/// Returns `None` without an adapter.
pub(crate) fn read(connection: &Connection) -> Option<Bluetooth> {
    parse(&objects(connection, SERVICE, "/").ok()?)
}

fn parse(objects: &Objects) -> Option<Bluetooth> {
    let (adapter, properties) = objects
        .iter()
        .filter_map(|(path, interfaces)| Some((path, interfaces.get(ADAPTER)?)))
        .min_by_key(|(path, _)| path.as_str())?;
    let mut devices = Vec::new();
    let mut nearby = Vec::new();
    for (path, interfaces) in objects {
        let Some(device) = interfaces.get(DEVICE) else {
            continue;
        };
        let Some(name) = get(device, "Alias") else {
            continue;
        };
        if get::<OwnedObjectPath>(device, "Adapter").as_ref() != Some(adapter) {
            continue;
        }
        let list = if get(device, "Paired").unwrap_or(false) {
            &mut devices
        // Those without a name are mostly beacons, and nobody could tell them apart.
        } else if device.contains_key("Name") {
            &mut nearby
        } else {
            continue;
        };
        list.push(Device {
            path: path.clone(),
            name,
            is_connected: get(device, "Connected").unwrap_or(false),
            battery: interfaces
                .get(BATTERY)
                .and_then(|battery| get(battery, "Percentage")),
            has_signal: device.contains_key("RSSI"),
        });
    }
    devices.sort_by_cached_key(|device| (!device.is_connected, device.name.to_lowercase()));
    // Not by signal, which would keep moving them.
    nearby.sort_by_cached_key(|device| (device.name.to_lowercase(), device.path.to_string()));
    Some(Bluetooth {
        is_on: get(properties, "Powered").unwrap_or(false),
        adapter: adapter.clone(),
        devices,
        nearby,
    })
}

/// Starts or ends the search for devices. BlueZ also ends it with the connection.
pub(crate) fn discover(
    connection: &Connection,
    adapter: &OwnedObjectPath,
    on: bool,
) -> zbus::Result<()> {
    let method = if on {
        "StartDiscovery"
    } else {
        "StopDiscovery"
    };
    call(connection, SERVICE, adapter, ADAPTER, method, &())
}

/// Connecting takes several seconds if the device is out of reach.
pub(crate) fn perform(connection: &Connection, command: &Command) -> io::Result<()> {
    let result = match command {
        Command::SetPower(adapter, on) => {
            set(connection, SERVICE, adapter, ADAPTER, "Powered", *on)
        }
        Command::Connect(device) => call(connection, SERVICE, device, DEVICE, "Connect", &()),
        Command::Disconnect(device) => call(connection, SERVICE, device, DEVICE, "Disconnect", &()),
        Command::Forget { adapter, device } => call(
            connection,
            SERVICE,
            adapter,
            ADAPTER,
            "RemoveDevice",
            &(device,),
        ),
    };
    result.map_err(|error| match command {
        Command::Connect(_) => io::Error::other("the device does not answer"),
        _ => io::Error::other(error),
    })
}

/// Also connects the device, now and whenever it is there again. BlueZ asks the agent of the
/// connection for codes.
pub(crate) fn pair(connection: &Connection, device: &OwnedObjectPath) -> io::Result<()> {
    call::<()>(connection, SERVICE, device, DEVICE, "Pair", &()).map_err(|error| {
        let name = match &error {
            zbus::Error::MethodError(name, ..) => name.as_str(),
            _ => "",
        };
        match name.strip_prefix("org.bluez.Error.Authentication") {
            Some("Timeout") => io::Error::other("the device was not paired in time"),
            Some("Failed" | "Rejected" | "Canceled") => {
                io::Error::other("the device refused, or the code was wrong")
            }
            _ => io::Error::other(format!("could not pair the device: {error}")),
        }
    })?;
    set(connection, SERVICE, device, DEVICE, "Trusted", true)
        .and_then(|()| call(connection, SERVICE, device, DEVICE, "Connect", &()))
        .map_err(|error| io::Error::other(format!("paired, but could not connect: {error}")))
}

pub(crate) fn cancel_pairing(
    connection: &Connection,
    device: &OwnedObjectPath,
) -> zbus::Result<()> {
    call(connection, SERVICE, device, DEVICE, "CancelPairing", &())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use zbus::{OwnedVariant, Variant};

    use super::*;

    pub(crate) fn device(name: &str, is_connected: bool) -> Device {
        Device {
            path: OwnedObjectPath::try_from(format!("/device/{name}")).expect("a valid path"),
            name: name.into(),
            is_connected,
            battery: None,
            has_signal: false,
        }
    }

    #[test]
    fn paired_and_nearby_devices_are_told_apart() -> Result<(), Box<dyn std::error::Error>> {
        let adapter = OwnedObjectPath::try_from("/hci0")?;
        let mut objects = Objects::new();
        let mut add = |path: &str, interface: &str, values: Vec<(&str, Variant<'static>)>| {
            let mut properties = HashMap::new();
            for (name, value) in values {
                properties.insert(name.to_owned(), OwnedVariant::try_from(value)?);
            }
            objects
                .entry(OwnedObjectPath::try_from(path)?)
                .or_default()
                .insert(interface.to_owned(), properties);
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        assert_eq!(parse(&Objects::new()), None);
        add("/hci0", ADAPTER, vec![("Powered", true.into())])?;
        for (path, name, is_paired, is_connected) in [
            ("/a", "Mouse", true, false),
            ("/b", "Phone", false, false),
            ("/c", "Pad", true, true),
        ] {
            let values = vec![
                ("Adapter", adapter.clone().into_inner().into()),
                ("Alias", name.into()),
                ("Paired", is_paired.into()),
                ("Connected", is_connected.into()),
            ];
            add(path, DEVICE, values)?;
        }
        for (path, name, has_signal) in [
            ("/d", Some("Watch"), true),
            ("/e", Some("Gone"), false),
            ("/f", None, true),
        ] {
            let mut values = vec![
                ("Adapter", adapter.clone().into_inner().into()),
                ("Alias", name.unwrap_or("00-11").into()),
            ];
            values.extend(name.map(|name| ("Name", name.into())));
            values.extend(has_signal.then(|| ("RSSI", (-60_i16).into())));
            add(path, DEVICE, values)?;
        }
        add("/c", BATTERY, vec![("Percentage", 60_u8.into())])?;

        let bluetooth = parse(&objects).ok_or("no adapter")?;
        assert!(bluetooth.is_on);
        let devices: Vec<_> = bluetooth
            .devices
            .iter()
            .map(|device| (device.name.as_str(), device.is_connected, device.battery))
            .collect();
        assert_eq!(devices, [("Pad", true, Some(60)), ("Mouse", false, None)]);
        let nearby: Vec<_> = bluetooth
            .nearby
            .iter()
            .map(|device| (device.name.as_str(), device.has_signal))
            .collect();
        assert_eq!(nearby, [("Gone", false), ("Watch", true)]);
        Ok(())
    }
}
