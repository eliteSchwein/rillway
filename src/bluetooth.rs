//! Reads and changes the paired devices of BlueZ.

use std::io;

use zbus::{blocking::Connection, zvariant::OwnedObjectPath};

use crate::bus::{Objects, call, get, objects, set};

const SERVICE: &str = "org.bluez";
const ADAPTER: &str = "org.bluez.Adapter1";
const DEVICE: &str = "org.bluez.Device1";
const BATTERY: &str = "org.bluez.Battery1";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Bluetooth {
    pub(crate) is_on: bool,
    pub(crate) adapter: OwnedObjectPath,
    /// The connected ones first.
    pub(crate) devices: Vec<Device>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Device {
    pub(crate) path: OwnedObjectPath,
    pub(crate) name: String,
    pub(crate) is_connected: bool,
    /// In percent.
    pub(crate) battery: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    SetPower(OwnedObjectPath, bool),
    Connect(OwnedObjectPath),
    Disconnect(OwnedObjectPath),
}

impl Command {
    pub(crate) fn object(&self) -> &OwnedObjectPath {
        let (Self::SetPower(path, _) | Self::Connect(path) | Self::Disconnect(path)) = self;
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
    let mut devices: Vec<Device> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let device = interfaces.get(DEVICE)?;
            // BlueZ also remembers devices that were only seen.
            let is_paired = get(device, "Paired").unwrap_or(false);
            (is_paired && get::<OwnedObjectPath>(device, "Adapter").as_ref() == Some(adapter))
                .then_some(())?;
            Some(Device {
                path: path.clone(),
                name: get(device, "Alias")?,
                is_connected: get(device, "Connected").unwrap_or(false),
                battery: interfaces
                    .get(BATTERY)
                    .and_then(|battery| get(battery, "Percentage")),
            })
        })
        .collect();
    devices.sort_by_cached_key(|device| (!device.is_connected, device.name.to_lowercase()));
    Some(Bluetooth {
        is_on: get(properties, "Powered").unwrap_or(false),
        adapter: adapter.clone(),
        devices,
    })
}

/// Connecting takes several seconds if the device is out of reach.
pub(crate) fn perform(connection: &Connection, command: &Command) -> io::Result<()> {
    let result = match command {
        Command::SetPower(adapter, on) => {
            set(connection, SERVICE, adapter, ADAPTER, "Powered", *on)
        }
        Command::Connect(device) => call(connection, SERVICE, device, DEVICE, "Connect", &()),
        Command::Disconnect(device) => call(connection, SERVICE, device, DEVICE, "Disconnect", &()),
    };
    result.map_err(|error| match command {
        Command::Connect(_) => io::Error::other("the device does not answer"),
        _ => io::Error::other(error),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use zbus::zvariant::{OwnedValue, Value};

    use super::*;

    pub(crate) fn device(name: &str, is_connected: bool) -> Device {
        Device {
            path: OwnedObjectPath::try_from(format!("/device/{name}")).expect("a valid path"),
            name: name.into(),
            is_connected,
            battery: None,
        }
    }

    #[test]
    fn only_paired_devices_are_listed() -> Result<(), Box<dyn std::error::Error>> {
        let adapter = OwnedObjectPath::try_from("/hci0")?;
        let mut objects = Objects::new();
        let mut add = |path: &str, interface: &str, values: Vec<(&str, Value<'static>)>| {
            let mut properties = HashMap::new();
            for (name, value) in values {
                properties.insert(name.to_owned(), OwnedValue::try_from(value)?);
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
        add("/c", BATTERY, vec![("Percentage", 60_u8.into())])?;

        let bluetooth = parse(&objects).ok_or("no adapter")?;
        assert!(bluetooth.is_on);
        let devices: Vec<_> = bluetooth
            .devices
            .iter()
            .map(|device| (device.name.as_str(), device.is_connected, device.battery))
            .collect();
        assert_eq!(devices, [("Pad", true, Some(60)), ("Mouse", false, None)]);
        Ok(())
    }
}
