//! Reads and changes the connections of NetworkManager.

use std::{collections::HashMap, fmt, io, thread, time::Duration};

use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Variant};
use zeroize::Zeroize;

use crate::bus::{Objects, Properties, call, get, objects, set};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const MANAGER: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const SCAN_NOT_ALLOWED: &str = "org.freedesktop.NetworkManager.Device.NotAllowed";
const WIRED: &str = "org.freedesktop.NetworkManager.Device.Wired";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const PROFILE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
const WIFI_SETTINGS: &str = "802-11-wireless";
const WIFI_SECURITY: &str = "802-11-wireless-security";
/// Stands for "none" or "choose one yourself".
const NO_OBJECT: &str = "/";

/// NetworkManager's own limit for a connection is longer than anybody would watch.
const CONNECT_ATTEMPTS: u32 = 100;
const CONNECT_INTERVAL: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Link {
    #[default]
    Off,
    Changing,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Security {
    Open,
    Password,
    /// Needs more than a password, such as a user name.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wired {
    pub(crate) name: String,
    /// In megabits per second.
    pub(crate) speed: u32,
    pub(crate) link: Link,
}

/// A wireless network, which can have several access points.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Wireless {
    pub(crate) name: String,
    /// In percent.
    pub(crate) strength: u8,
    pub(crate) security: Security,
    pub(crate) link: Link,
    device: OwnedObjectPath,
    access_point: OwnedObjectPath,
    /// The saved settings.
    profile: Option<OwnedObjectPath>,
    active: Option<OwnedObjectPath>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tunnel {
    pub(crate) name: String,
    pub(crate) link: Link,
    /// When it was last connected, in seconds.
    used: u64,
    profile: OwnedObjectPath,
    active: Option<OwnedObjectPath>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedWifi {
    pub(crate) name: String,
    pub(crate) profile_name: String,
    pub(crate) profile: OwnedObjectPath,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Network {
    /// Whether it is turned on. `None` without an adapter.
    pub(crate) wifi: Option<bool>,
    wifi_device: Option<OwnedObjectPath>,
    /// When the last search for networks ended. Only good for comparing.
    pub(crate) scanned: Option<i64>,
    pub(crate) wired: Vec<Wired>,
    /// The connected one first, then the saved ones, then by strength.
    pub(crate) wireless: Vec<Wireless>,
    /// Shareable profiles whose access points are absent from the Wi-Fi list.
    pub(crate) saved_wifi: Vec<SavedWifi>,
    pub(crate) tunnels: Vec<Tunnel>,
}

/// A password that does not show up in messages.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Secret(pub(crate) String);

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("***")
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Command {
    SetWifi(bool),
    /// Uses saved settings.
    Connect {
        profile: OwnedObjectPath,
        device: OwnedObjectPath,
        access_point: OwnedObjectPath,
    },
    /// Saves new settings if it succeeds.
    Join {
        device: OwnedObjectPath,
        access_point: OwnedObjectPath,
        password: Option<Secret>,
    },
    Disconnect(Vec<OwnedObjectPath>),
    /// Deletes saved settings, which also disconnects.
    Forget(OwnedObjectPath),
}

impl Wireless {
    pub(crate) fn needs_password(&self) -> bool {
        self.profile.is_none() && self.security == Security::Password
    }

    pub(crate) fn is_saved(&self) -> bool {
        self.profile.is_some()
    }

    pub(crate) fn share_profile(&self) -> Option<&OwnedObjectPath> {
        self.profile
            .as_ref()
            .filter(|_| self.link != Link::Changing && self.security != Security::Other)
    }

    /// Returns `None` if nothing is saved.
    pub(crate) fn forget(&self) -> Option<Command> {
        self.profile.clone().map(Command::Forget)
    }

    /// Connects or disconnects. Returns `None` if that is not possible from here.
    pub(crate) fn toggle(&self, password: Option<Secret>) -> Option<Command> {
        if self.link != Link::Off {
            return self
                .active
                .clone()
                .map(|active| Command::Disconnect(vec![active]));
        }
        let (device, access_point) = (self.device.clone(), self.access_point.clone());
        if let Some(profile) = self.profile.clone() {
            return Some(Command::Connect {
                profile,
                device,
                access_point,
            });
        }
        let is_possible = match self.security {
            Security::Open => true,
            Security::Password => password.is_some(),
            Security::Other => false,
        };
        is_possible.then_some(Command::Join {
            device,
            access_point,
            password,
        })
    }
}

impl Tunnel {
    pub(crate) fn toggle(&self) -> Option<Command> {
        if self.link != Link::Off {
            return self
                .active
                .clone()
                .map(|active| Command::Disconnect(vec![active]));
        }
        let nothing = OwnedObjectPath::try_from(NO_OBJECT).ok()?;
        Some(Command::Connect {
            profile: self.profile.clone(),
            device: nothing.clone(),
            access_point: nothing,
        })
    }
}

impl Network {
    /// Disconnects all VPNs, or connects the one that was used last.
    pub(crate) fn toggle_tunnels(&self) -> Option<Command> {
        let active: Vec<_> = self
            .tunnels
            .iter()
            .filter_map(|tunnel| tunnel.active.clone())
            .collect();
        if active.is_empty() {
            self.tunnels
                .iter()
                .max_by_key(|tunnel| tunnel.used)?
                .toggle()
        } else {
            Some(Command::Disconnect(active))
        }
    }
}

/// What the saved settings are for.
struct Profile {
    path: OwnedObjectPath,
    name: String,
    kind: String,
    /// When it was last connected, in seconds. Zero if never.
    used: u64,
    ssid: Option<Vec<u8>>,
    shareable: bool,
}

type Settings = HashMap<String, Properties>;

#[derive(Debug)]
pub(crate) struct WifiShare {
    pub(crate) name: String,
    pub(crate) security: &'static str,
    pub(crate) hidden: bool,
    pub(crate) password: Option<Secret>,
    pub(crate) problem: Option<&'static str>,
    qr_type: &'static str,
}

impl WifiShare {
    pub(crate) fn qr_payload(&self) -> Option<zeroize::Zeroizing<String>> {
        if self.problem.is_some() {
            return None;
        }
        let mut payload = zeroize::Zeroizing::new(format!("WIFI:T:{};S:", self.qr_type));
        append_qr_field(&mut payload, &self.name);
        if let Some(Secret(password)) = &self.password {
            payload.push_str("P:");
            append_qr_field(&mut payload, password);
        }
        if self.hidden {
            payload.push_str("H:true;");
        }
        payload.push(';');
        Some(payload)
    }
}

fn append_qr_field(payload: &mut String, value: &str) {
    for character in value.chars() {
        if matches!(character, '\\' | ';' | ',' | ':' | '"') {
            payload.push('\\');
        }
        payload.push(character);
    }
    payload.push(';');
}

fn wifi_share_security(properties: Option<&Properties>) -> Option<(&'static str, &'static str)> {
    let Some(properties) = properties else {
        return Some(("Open", "nopass"));
    };
    match get::<String>(properties, "key-mgmt").as_deref() {
        Some("wpa-psk") => Some(("WPA/WPA2 Personal", "WPA")),
        Some("sae") => Some(("WPA3 Personal", "SAE")),
        Some("owe") => Some(("Enhanced Open", "nopass")),
        _ => None,
    }
}

/// Looks up credentials only when the user opens the share view.
pub(crate) fn share(
    connection: &Connection,
    path: &OwnedObjectPath,
) -> Result<WifiShare, &'static str> {
    let settings: Settings = call(connection, SERVICE, path, PROFILE, "GetSettings", &())
        .map_err(|_| "Could not read the saved Wi-Fi profile.")?;
    let wifi = settings
        .get(WIFI_SETTINGS)
        .ok_or("The saved Wi-Fi profile is unavailable.")?;
    let name = get::<Vec<u8>>(wifi, "ssid")
        .and_then(|ssid| String::from_utf8(ssid).ok())
        .filter(|name| !name.is_empty() && !name.contains('\0'))
        .ok_or("This network name cannot be shared as text.")?;
    let (security, qr_type) = wifi_share_security(settings.get(WIFI_SECURITY))
        .ok_or("This Wi-Fi security type cannot be shared here.")?;
    let password = if qr_type == "nopass" {
        None
    } else {
        let secrets: Option<Settings> = call(
            connection,
            SERVICE,
            path,
            PROFILE,
            "GetSecrets",
            &(WIFI_SECURITY,),
        )
        .ok();
        secrets
            .as_ref()
            .and_then(|secrets| get::<String>(secrets.get(WIFI_SECURITY)?, "psk"))
            .filter(|password| !password.is_empty())
            .map(Secret)
    };
    let problem = if qr_type != "nopass" && password.is_none() {
        Some("NetworkManager could not provide the saved password.")
    } else if get::<String>(wifi, "mode")
        .is_some_and(|mode| mode != "infrastructure" && mode != "ap")
    {
        Some("This Wi-Fi mode cannot be shared with a QR code.")
    } else {
        None
    };
    Ok(WifiShare {
        name,
        security,
        hidden: get(wifi, "hidden").unwrap_or(false),
        password,
        problem,
        qr_type,
    })
}

/// Returns `None` if NetworkManager is not running.
pub(crate) fn read(connection: &Connection) -> Option<Network> {
    let objects = objects(connection, SERVICE, "/org/freedesktop").ok()?;
    let profiles: Vec<Profile> = objects
        .iter()
        .filter(|(_, interfaces)| interfaces.contains_key(PROFILE))
        .filter_map(|(path, _)| read_profile(connection, path))
        .collect();
    Some(parse(&objects, &profiles))
}

/// Contains no passwords, which NetworkManager only returns when asked for them.
fn read_profile(connection: &Connection, path: &OwnedObjectPath) -> Option<Profile> {
    let settings: Settings = call(connection, SERVICE, path, PROFILE, "GetSettings", &()).ok()?;
    let general = settings.get("connection")?;
    Some(Profile {
        path: path.clone(),
        name: get(general, "id")?,
        kind: get(general, "type")?,
        used: get(general, "timestamp").unwrap_or(0),
        ssid: settings
            .get(WIFI_SETTINGS)
            .and_then(|wireless| get(wireless, "ssid")),
        shareable: wifi_share_security(settings.get(WIFI_SECURITY)).is_some(),
    })
}

fn parse(objects: &Objects, profiles: &[Profile]) -> Network {
    let interface = |path: &OwnedObjectPath, name: &str| objects.get(path)?.get(name);
    let manager = objects
        .iter()
        .find(|(path, _)| path.as_str() == MANAGER)
        .and_then(|(_, interfaces)| interfaces.get(SERVICE));
    let mut network = Network::default();

    let mut devices: Vec<_> = objects
        .iter()
        .filter_map(|(path, interfaces)| {
            let device = interfaces.get(DEVICE)?;
            Some((
                get::<String>(device, "Interface")?,
                path,
                interfaces,
                device,
            ))
        })
        .collect();
    devices.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path, interfaces, device) in devices {
        let link = match get::<u32>(device, "State") {
            Some(100) => Link::On,
            // From preparing the device to checking the new address.
            Some(40..100) => Link::Changing,
            _ => Link::Off,
        };
        // Virtual devices of containers have the same type but are not managed.
        if let Some(wired) = interfaces.get(WIRED)
            && get::<bool>(device, "Managed") == Some(true)
        {
            network.wired.push(Wired {
                name,
                speed: get(wired, "Speed").unwrap_or(0),
                link,
            });
        } else if let Some(wireless) = interfaces.get(WIRELESS)
            && network.wifi.is_none()
        {
            network.wifi = Some(
                manager
                    .and_then(|manager| get(manager, "WirelessEnabled"))
                    .unwrap_or(false),
            );
            network.wifi_device = Some(path.clone());
            network.scanned = get(wireless, "LastScan");
            let current: Option<Vec<u8>> = get(wireless, "ActiveAccessPoint")
                .and_then(|point| get(interface(&point, ACCESS_POINT)?, "Ssid"));
            let active: Option<OwnedObjectPath> = get(device, "ActiveConnection");
            let active_profile = active.as_ref().and_then(|active| {
                get::<OwnedObjectPath>(interface(active, ACTIVE)?, "Connection")
            });
            let points: Vec<OwnedObjectPath> = get(wireless, "AccessPoints").unwrap_or_default();
            network.wireless = networks(
                points
                    .into_iter()
                    .filter_map(|point| Some((interface(&point, ACCESS_POINT)?, point)))
                    .collect(),
                path,
                profiles,
                current.as_ref(),
                link,
                active.as_ref(),
                active_profile.as_ref(),
            );
        }
    }

    network.saved_wifi = profiles
        .iter()
        .filter(|profile| profile.kind == WIFI_SETTINGS && profile.shareable)
        .filter_map(|profile| {
            let name = std::str::from_utf8(profile.ssid.as_deref()?).ok()?;
            if name.is_empty()
                || name.contains('\0')
                || network
                    .wireless
                    .iter()
                    .any(|row| row.profile.as_ref() == Some(&profile.path))
            {
                return None;
            }
            Some(SavedWifi {
                name: name.into(),
                profile_name: profile.name.clone(),
                profile: profile.path.clone(),
            })
        })
        .collect();
    network.saved_wifi.sort_by(|left, right| {
        (&left.name, &left.profile_name).cmp(&(&right.name, &right.profile_name))
    });

    for profile in profiles {
        if !["vpn", "wireguard"].contains(&profile.kind.as_str()) {
            continue;
        }
        let active = objects.iter().find_map(|(path, interfaces)| {
            let active = interfaces.get(ACTIVE)?;
            let used: OwnedObjectPath = get(active, "Connection")?;
            (used == profile.path).then_some((path, active))
        });
        network.tunnels.push(Tunnel {
            name: profile.name.clone(),
            link: match active.and_then(|(_, active)| get::<u32>(active, "State")) {
                Some(2) => Link::On,
                Some(1 | 3) => Link::Changing,
                _ => Link::Off,
            },
            used: profile.used,
            profile: profile.path.clone(),
            active: active.map(|(path, _)| path.clone()),
        });
    }
    network
        .tunnels
        .sort_by_key(|tunnel| tunnel.name.to_lowercase());
    network
}

fn networks(
    points: Vec<(&Properties, OwnedObjectPath)>,
    device: &OwnedObjectPath,
    profiles: &[Profile],
    current: Option<&Vec<u8>>,
    link: Link,
    active: Option<&OwnedObjectPath>,
    active_profile: Option<&OwnedObjectPath>,
) -> Vec<Wireless> {
    let mut networks: HashMap<Vec<u8>, Wireless> = HashMap::new();
    for (point, path) in points {
        // Hidden networks have an empty name.
        let Some(ssid) = get::<Vec<u8>>(point, "Ssid").filter(|ssid| !ssid.is_empty()) else {
            continue;
        };
        let strength = get(point, "Strength").unwrap_or(0);
        if networks
            .get(&ssid)
            .is_some_and(|known| known.strength >= strength)
        {
            continue;
        }
        let is_current = current == Some(&ssid);
        let network = Wireless {
            name: String::from_utf8_lossy(&ssid).into_owned(),
            strength,
            security: security(point),
            link: if is_current { link } else { Link::Off },
            device: device.clone(),
            access_point: path,
            profile: active_profile.filter(|_| is_current).cloned().or_else(|| {
                profiles
                    .iter()
                    .filter(|profile| profile.ssid.as_ref() == Some(&ssid))
                    .max_by_key(|profile| (profile.used, profile.path.as_str()))
                    .map(|profile| profile.path.clone())
            }),
            active: active.filter(|_| is_current).cloned(),
        };
        networks.insert(ssid, network);
    }
    let mut networks: Vec<Wireless> = networks.into_values().collect();
    networks.sort_by_cached_key(|network| {
        (
            network.link == Link::Off,
            network.profile.is_none(),
            u8::MAX - network.strength,
            network.name.clone(),
        )
    });
    networks
}

fn security(point: &Properties) -> Security {
    const PRIVACY: u32 = 0x1;
    const PRE_SHARED_KEY: u32 = 0x100;
    const ENTERPRISE: u32 = 0x200;
    const SIMULTANEOUS_AUTHENTICATION: u32 = 0x400;
    let flags = |name| get::<u32>(point, name).unwrap_or(0);
    let methods = flags("WpaFlags") | flags("RsnFlags");
    if methods & (PRE_SHARED_KEY | SIMULTANEOUS_AUTHENTICATION) != 0 {
        Security::Password
    } else if methods & ENTERPRISE != 0 || flags("Flags") & PRIVACY != 0 && methods == 0 {
        // The latter is WEP, which is no longer supported by most systems.
        Security::Other
    } else {
        // Including networks that encrypt without a password.
        Security::Open
    }
}

/// Looks for networks. The results arrive over the next seconds.
pub(crate) fn scan(connection: &Connection, network: &Network) {
    if let (Some(true), Some(device)) = (network.wifi, &network.wifi_device) {
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        let result: zbus::Result<()> = call(
            connection,
            SERVICE,
            device,
            WIRELESS,
            "RequestScan",
            &(options,),
        );
        match result {
            Ok(()) => {}
            // It was done a moment ago, which does not matter.
            Err(zbus::Error::MethodError(name, ..)) if name.as_str() == SCAN_NOT_ALLOWED => {}
            Err(error) => eprintln!("rillway: could not look for networks: {error}"),
        }
    }
}

/// Waits until the connection is established.
pub(crate) fn perform(connection: &Connection, command: &Command) -> io::Result<()> {
    let manager = ObjectPath::from_static_str_unchecked(MANAGER);
    match command {
        Command::SetWifi(on) => set(
            connection,
            SERVICE,
            &manager,
            SERVICE,
            "WirelessEnabled",
            *on,
        )
        .map_err(io::Error::other),
        Command::Connect {
            profile,
            device,
            access_point,
        } => {
            let active: OwnedObjectPath = call(
                connection,
                SERVICE,
                &manager,
                SERVICE,
                "ActivateConnection",
                &(profile, device, access_point),
            )
            .map_err(io::Error::other)?;
            wait(connection, &active)
        }
        Command::Join {
            device,
            access_point,
            password,
        } => {
            // NetworkManager completes everything else from the access point.
            let mut settings: HashMap<&str, HashMap<&str, Variant<'_>>> = HashMap::new();
            if let Some(Secret(password)) = password {
                let security = HashMap::from([("psk", Variant::from(password.as_str()))]);
                settings.insert(WIFI_SECURITY, security);
            }
            let (profile, active): (OwnedObjectPath, OwnedObjectPath) = call(
                connection,
                SERVICE,
                &manager,
                SERVICE,
                "AddAndActivateConnection",
                &(settings, device, access_point),
            )
            .map_err(io::Error::other)?;
            wait(connection, &active).map_err(|error| {
                // Otherwise the wrong password would be used again the next time.
                let result: zbus::Result<()> =
                    call(connection, SERVICE, &profile, PROFILE, "Delete", &());
                if let Err(error) = result {
                    eprintln!("rillway: could not remove the settings of a network: {error}");
                }
                if password.is_some() {
                    io::Error::other("no connection, check the password")
                } else {
                    error
                }
            })
        }
        Command::Disconnect(connections) => connections.iter().try_for_each(|active| {
            call(
                connection,
                SERVICE,
                &manager,
                SERVICE,
                "DeactivateConnection",
                &(active,),
            )
            .map_err(io::Error::other)
        }),
        Command::Forget(profile) => {
            call(connection, SERVICE, profile, PROFILE, "Delete", &()).map_err(io::Error::other)
        }
    }
}

fn wait(connection: &Connection, active: &OwnedObjectPath) -> io::Result<()> {
    for _ in 0..CONNECT_ATTEMPTS {
        // The object disappears after a failure.
        let state: Option<u32> = call::<OwnedVariant>(
            connection,
            SERVICE,
            active,
            "org.freedesktop.DBus.Properties",
            "Get",
            &(ACTIVE, "State"),
        )
        .ok()
        .and_then(|state| state.try_into().ok());
        match state {
            Some(0 | 1) => thread::sleep(CONNECT_INTERVAL),
            Some(2) => return Ok(()),
            _ => return Err(io::Error::other("the connection failed")),
        }
    }
    Err(io::Error::other("the connection takes too long"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn path(path: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(path).expect("a valid path")
    }

    pub(crate) fn wireless(name: &str, security: Security, is_saved: bool, link: Link) -> Wireless {
        Wireless {
            name: name.into(),
            strength: 80,
            security,
            link,
            device: path("/wifi"),
            access_point: path("/point"),
            profile: is_saved.then(|| path("/profile")),
            active: (link != Link::Off).then(|| path("/active")),
        }
    }

    pub(crate) fn network(wireless: Vec<Wireless>, tunnels: Vec<Tunnel>) -> Network {
        Network {
            wifi: Some(true),
            wireless,
            tunnels,
            ..Network::default()
        }
    }

    pub(crate) fn share_details() -> WifiShare {
        WifiShare {
            name: r#"Home 123; Café:"west""#.into(),
            security: "WPA/WPA2 Personal",
            hidden: true,
            password: Some(Secret(r#"key0123456789\with,delimiters;"#.into())),
            problem: None,
            qr_type: "WPA",
        }
    }

    #[test]
    fn wifi_share_payload_escapes_text_and_requires_the_saved_password() {
        let mut details = share_details();
        let payload = details.qr_payload().unwrap();
        assert_eq!(
            payload.as_str(),
            r#"WIFI:T:WPA;S:Home 123\; Café\:\"west\";P:key0123456789\\with\,delimiters\;;H:true;;"#
        );
        details.password = None;
        details.problem = Some("Password unavailable");
        assert!(details.qr_payload().is_none());
        details.name = "Lobby".into();
        details.qr_type = "nopass";
        details.hidden = false;
        details.problem = None;
        assert_eq!(
            details.qr_payload().unwrap().as_str(),
            "WIFI:T:nopass;S:Lobby;;"
        );
    }

    pub(crate) fn tunnel(name: &str, used: u64, link: Link) -> Tunnel {
        Tunnel {
            name: name.into(),
            link,
            used,
            profile: path(&format!("/profile/{name}")),
            active: (link != Link::Off).then(|| path(&format!("/active/{name}"))),
        }
    }

    fn properties(values: Vec<(&str, Variant<'static>)>) -> Properties {
        values
            .into_iter()
            .map(|(name, value)| {
                let value = OwnedVariant::try_from(value).expect("no file descriptors");
                (name.to_owned(), value)
            })
            .collect()
    }

    fn point(ssid: &[u8], strength: u8, flags: u32, methods: u32) -> Properties {
        properties(vec![
            ("Ssid", ssid.to_vec().into()),
            ("Strength", strength.into()),
            ("Flags", flags.into()),
            ("WpaFlags", 0_u32.into()),
            ("RsnFlags", methods.into()),
        ])
    }

    fn object(interfaces: Vec<(&str, Properties)>) -> HashMap<String, Properties> {
        interfaces
            .into_iter()
            .map(|(name, properties)| (name.to_owned(), properties))
            .collect()
    }

    fn device(name: &'static str, state: u32, is_managed: bool, active: &str) -> Properties {
        properties(vec![
            ("Interface", name.into()),
            ("State", state.into()),
            ("Managed", is_managed.into()),
            ("ActiveConnection", path(active).into_inner().into()),
        ])
    }

    #[test]
    fn networks_are_merged_and_sorted() {
        let points =
            ["/a1", "/a2", "/b", "/c", "/d", "/hidden"].map(|name| path(name).into_inner());
        let objects: Objects = [
            (
                path(MANAGER),
                object(vec![(
                    SERVICE,
                    properties(vec![("WirelessEnabled", true.into())]),
                )]),
            ),
            (
                path("/wifi"),
                object(vec![
                    (DEVICE, device("wlan0", 100, true, "/active/1")),
                    (
                        WIRELESS,
                        properties(vec![
                            ("AccessPoints", points.to_vec().into()),
                            ("ActiveAccessPoint", path("/a1").into_inner().into()),
                        ]),
                    ),
                ]),
            ),
            (
                path("/lan"),
                object(vec![
                    (DEVICE, device("eth0", 100, true, "/active/2")),
                    (WIRED, properties(vec![("Speed", 1000_u32.into())])),
                ]),
            ),
            (
                path("/container"),
                object(vec![
                    (DEVICE, device("veth0", 100, false, "/")),
                    (WIRED, properties(vec![])),
                ]),
            ),
            (
                path("/active/1"),
                object(vec![(
                    ACTIVE,
                    properties(vec![("Connection", path("/home").into_inner().into())]),
                )]),
            ),
            (
                path("/active/3"),
                object(vec![(
                    ACTIVE,
                    properties(vec![
                        ("Connection", path("/vpn").into_inner().into()),
                        ("State", 1_u32.into()),
                    ]),
                )]),
            ),
            (
                path("/a1"),
                object(vec![(ACCESS_POINT, point(b"Home", 40, 1, 0x100))]),
            ),
            (
                path("/a2"),
                object(vec![(ACCESS_POINT, point(b"Home", 70, 1, 0x100))]),
            ),
            (
                path("/b"),
                object(vec![(ACCESS_POINT, point(b"Cafe", 90, 0, 0))]),
            ),
            (
                path("/c"),
                object(vec![(ACCESS_POINT, point(b"Office", 95, 1, 0x200))]),
            ),
            (
                path("/d"),
                object(vec![(ACCESS_POINT, point(b"Saved", 10, 1, 0x400))]),
            ),
            (
                path("/hidden"),
                object(vec![(ACCESS_POINT, point(b"", 99, 1, 0x100))]),
            ),
        ]
        .into();
        let profile = |name: &str, kind: &str, ssid: Option<&[u8]>, at: &str| Profile {
            path: path(at),
            name: name.into(),
            kind: kind.into(),
            used: 0,
            ssid: ssid.map(<[u8]>::to_vec),
            shareable: true,
        };
        let network = parse(
            &objects,
            &[
                profile("My home", "802-11-wireless", Some(b"Home"), "/home"),
                profile("Old home", "802-11-wireless", Some(b"Home"), "/old_home"),
                profile("Saved", "802-11-wireless", Some(b"Saved"), "/saved"),
                profile("Work", "wireguard", None, "/vpn"),
                profile("Wired", "802-3-ethernet", None, "/wired"),
            ],
        );

        assert_eq!(network.wifi, Some(true));
        let found: Vec<_> = network
            .wireless
            .iter()
            .map(|network| (network.name.as_str(), network.strength, network.link))
            .collect();
        assert_eq!(
            found,
            [
                ("Home", 70, Link::On),
                ("Saved", 10, Link::Off),
                ("Office", 95, Link::Off),
                ("Cafe", 90, Link::Off),
            ]
        );
        let [home, saved, office, cafe] = &network.wireless[..] else {
            panic!("four networks");
        };
        assert_eq!(
            home.toggle(None),
            Some(Command::Disconnect(vec![path("/active/1")]))
        );
        assert_eq!(home.share_profile(), Some(&path("/home")));
        assert_eq!(network.saved_wifi[0].profile, path("/old_home"));
        assert!(matches!(saved.toggle(None), Some(Command::Connect { .. })));
        assert_eq!(office.toggle(None), None);
        assert!(matches!(cafe.toggle(None), Some(Command::Join { .. })));

        let wired: Vec<_> = network
            .wired
            .iter()
            .map(|wired| wired.name.as_str())
            .collect();
        assert_eq!(wired, ["eth0"]);
        assert_eq!(network.tunnels.len(), 1);
        assert_eq!(network.tunnels[0].link, Link::Changing);
    }

    #[test]
    fn tunnels_are_switched_together() {
        let toggle = |tunnels| network(Vec::new(), tunnels).toggle_tunnels();
        assert_eq!(toggle(Vec::new()), None);
        // The one that was used last.
        let command = toggle(vec![
            tunnel("a", 5, Link::Off),
            tunnel("b", 9, Link::Off),
            tunnel("c", 0, Link::Off),
        ]);
        assert!(matches!(
            command,
            Some(Command::Connect { profile, .. }) if profile == path("/profile/b")
        ));
        let command = toggle(vec![
            tunnel("a", 5, Link::On),
            tunnel("b", 9, Link::Off),
            tunnel("c", 0, Link::Changing),
        ]);
        assert_eq!(
            command,
            Some(Command::Disconnect(vec![
                path("/active/a"),
                path("/active/c")
            ]))
        );
    }

    #[test]
    fn new_networks_need_their_password() {
        let network = wireless("Home", Security::Password, false, Link::Off);
        assert!(network.needs_password());
        assert_eq!(network.toggle(None), None);
        let command = network.toggle(Some(Secret("hunter22".into())));
        assert!(matches!(command, Some(Command::Join { .. })));
        assert!(!format!("{command:?}").contains("hunter22"));
        assert!(!wireless("Home", Security::Password, true, Link::Off).needs_password());
    }
}
