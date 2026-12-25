//! Shows the control center and translates clicks into requests.

use slint::ModelRc;

use crate::{
    CenterRow, CenterTab, ControlCenter, RowKind,
    bluetooth::{self, Bluetooth},
    center::{AudioDevice, Direction, PowerAction, Request, State},
    launcher::Key,
    network::{Link, Network, Secret, Security, Wireless},
};

pub(crate) const SIZE: (u32, u32) = (460, 584);
/// The range that WPA allows.
const PASSWORD_LENGTH: std::ops::RangeInclusive<usize> = 8..=63;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Event {
    ShowTab(CenterTab),
    /// Contains the position in the list.
    ClickRow(usize),
    ToggleWifi,
    ToggleBluetooth,
    ToggleNight,
    SetVolume(Direction, i32),
    ToggleMute(Direction),
    Power(PowerAction),
    Join,
    CancelPassword,
}

/// What a click on a row does.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Nothing,
    Request(Request),
    AskForPassword(Wireless),
}

#[derive(Default)]
pub(crate) struct CenterView {
    state: State,
    /// `None` until the first state arrived.
    is_ready: bool,
    tab: CenterTab,
    /// One for each row.
    targets: Vec<Target>,
    /// The network to join and what was typed so far.
    password: Option<(Wireless, Secret)>,
}

impl CenterView {
    pub(crate) fn update(&mut self, state: State) {
        self.state = state;
        self.is_ready = true;
    }

    /// Forgets a password that was not used.
    pub(crate) fn close(&mut self) {
        self.password = None;
        self.state.problem = None;
    }

    pub(crate) fn handle(&mut self, event: Event) -> Option<Request> {
        match event {
            Event::ShowTab(tab) => {
                self.tab = tab;
                self.password = None;
                None
            }
            Event::ClickRow(row) => match self.targets.get(row)?.clone() {
                Target::Nothing => None,
                Target::Request(request) => Some(request),
                Target::AskForPassword(network) => {
                    self.password = Some((network, Secret::default()));
                    None
                }
            },
            Event::ToggleWifi => {
                let is_on = self.state.network.as_ref()?.wifi?;
                Some(Request::Network(crate::network::Command::SetWifi(!is_on)))
            }
            Event::ToggleBluetooth => {
                let Bluetooth { adapter, is_on, .. } = self.state.bluetooth.as_ref()?;
                let command = bluetooth::Command::SetPower(adapter.clone(), !is_on);
                Some(Request::Bluetooth(command))
            }
            Event::ToggleNight => Some(Request::SetNight(!self.state.night?)),
            Event::SetVolume(direction, percent) => Some(Request::SetVolume(direction, percent)),
            Event::ToggleMute(direction) => Some(Request::ToggleMute(direction)),
            Event::Power(action) => Some(Request::Power(action)),
            Event::Join => self.join(),
            Event::CancelPassword => {
                self.password = None;
                None
            }
        }
    }

    fn join(&mut self) -> Option<Request> {
        let (network, password) = self
            .password
            .take_if(|(_, password)| PASSWORD_LENGTH.contains(&password.0.len()))?;
        network.toggle(Some(password)).map(Request::Network)
    }

    pub(crate) fn is_asking(&self) -> bool {
        self.password.is_some()
    }

    /// Edits the password.
    pub(crate) fn press(&mut self, key: Key) -> Option<Request> {
        let (_, Secret(password)) = self.password.as_mut()?;
        match key {
            Key::Text(text) => password.push_str(&text),
            Key::DeleteCharacter => {
                password.pop();
            }
            Key::DeleteWord | Key::DeleteAll => password.clear(),
            Key::Launch => return self.join(),
            Key::Move(_) | Key::First | Key::Last => {}
        }
        None
    }

    pub(crate) fn show(&mut self, center: &ControlCenter) {
        let (rows, targets) = match self.tab {
            CenterTab::Sound => sound_rows(&self.state),
            CenterTab::Network => network_rows(self.state.network.as_ref()),
            CenterTab::Bluetooth => bluetooth_rows(&self.state),
        }
        .into_iter()
        .unzip::<CenterRow, Target, Vec<_>, Vec<_>>();
        self.targets = targets;
        center.set_rows(ModelRc::from(rows.as_slice()));
        center.set_tab(self.tab);
        center.set_empty_text(
            match self.tab {
                _ if !self.is_ready => "LOADING",
                CenterTab::Bluetooth
                    if self.state.bluetooth.as_ref().is_some_and(|all| !all.is_on) =>
                {
                    "TURNED OFF"
                }
                CenterTab::Bluetooth if self.state.bluetooth.is_some() => "NO PAIRED DEVICES",
                _ => "UNAVAILABLE",
            }
            .into(),
        );
        center.set_problem(self.state.problem.as_deref().unwrap_or_default().into());

        let password = self.password.as_ref();
        center.set_password_for(password.map_or("", |(network, _)| &network.name).into());
        let length = password.map_or(0, |(_, password)| password.0.chars().count());
        center.set_password_length(i32::try_from(length).unwrap_or(i32::MAX));
        center.set_can_join(
            password.is_some_and(|(_, password)| PASSWORD_LENGTH.contains(&password.0.len())),
        );

        let network = self.state.network.as_ref();
        let wifi = network.and_then(|network| network.wifi);
        center.set_has_wifi(wifi.is_some());
        center.set_wifi(wifi == Some(true));
        center.set_wifi_status(wifi_status(network).into());
        let bluetooth = self.state.bluetooth.as_ref();
        center.set_has_bluetooth(bluetooth.is_some());
        center.set_bluetooth(bluetooth.is_some_and(|bluetooth| bluetooth.is_on));
        center.set_bluetooth_status(bluetooth_status(bluetooth).into());
        center.set_has_night(self.state.night.is_some());
        center.set_night(self.state.night == Some(true));

        let (output, input) = (
            self.state.device(Direction::Output),
            self.state.device(Direction::Input),
        );
        center.set_has_output(output.is_some());
        if let Some(output) = output {
            center.set_output_volume(output.percent);
            center.set_output_muted(output.is_muted);
        }
        center.set_has_input(input.is_some());
        if let Some(input) = input {
            center.set_input_volume(input.percent);
            center.set_input_muted(input.is_muted);
        }
    }
}

fn wifi_status(network: Option<&Network>) -> String {
    let Some((network, is_on)) = network.and_then(|network| Some((network, network.wifi?))) else {
        return "NOT AVAILABLE".into();
    };
    let current = network
        .wireless
        .iter()
        .find(|network| network.link != Link::Off);
    match current {
        _ if !is_on => "OFF".into(),
        Some(current) => current.name.clone(),
        None => "NOT CONNECTED".into(),
    }
}

fn bluetooth_status(bluetooth: Option<&Bluetooth>) -> String {
    let Some(bluetooth) = bluetooth else {
        return "NOT AVAILABLE".into();
    };
    let mut connected = bluetooth
        .devices
        .iter()
        .filter(|device| device.is_connected);
    match (connected.next(), connected.count()) {
        _ if !bluetooth.is_on => "OFF".into(),
        (None, _) => "NOT CONNECTED".into(),
        (Some(device), 0) => device.name.clone(),
        (Some(_), others) => format!("{} DEVICES", others + 1),
    }
}

fn heading(name: &str) -> (CenterRow, Target) {
    let row = CenterRow {
        kind: RowKind::Heading,
        name: name.into(),
        ..CenterRow::default()
    };
    (row, Target::Nothing)
}

fn sound_rows(state: &State) -> Vec<(CenterRow, Target)> {
    let rows = |direction, kind, devices: &[AudioDevice]| {
        devices
            .iter()
            .map(|device| {
                let (name, detail) = split_description(&device.description);
                let row = CenterRow {
                    kind,
                    name: name.into(),
                    detail: detail.into(),
                    active: device.is_default,
                    clickable: !device.is_default,
                    ..CenterRow::default()
                };
                let target = if device.is_default {
                    Target::Nothing
                } else {
                    Target::Request(Request::UseDevice(direction, device.id.clone()))
                };
                (row, target)
            })
            .collect::<Vec<_>>()
    };
    let mut all = Vec::new();
    for (title, devices) in [
        (
            "OUTPUT",
            rows(Direction::Output, RowKind::Output, &state.outputs),
        ),
        (
            "MICROPHONE",
            rows(Direction::Input, RowKind::Microphone, &state.inputs),
        ),
    ] {
        if !devices.is_empty() {
            all.push(heading(title));
            all.extend(devices);
        }
    }
    all
}

/// Screens have their own name at the end, after a long one of the graphics card.
fn split_description(description: &str) -> (&str, &str) {
    description
        .strip_suffix(']')
        .and_then(|text| text.rsplit_once(" ["))
        .map_or((description, ""), |(card, screen)| (screen, card))
}

fn link_detail(link: Link) -> &'static str {
    match link {
        Link::On => "CONNECTED",
        Link::Changing => "CONNECTING",
        Link::Off => "",
    }
}

fn network_rows(network: Option<&Network>) -> Vec<(CenterRow, Target)> {
    let Some(network) = network else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if !network.wired.is_empty() {
        rows.push(heading("ETHERNET"));
    }
    for wired in &network.wired {
        let row = CenterRow {
            kind: RowKind::Ethernet,
            name: wired.name.as_str().into(),
            detail: match wired.link {
                Link::Off => "NOT CONNECTED",
                link => link_detail(link),
            }
            .into(),
            value: match wired.speed {
                0 => String::new(),
                speed if speed >= 1000 => format!("{} GBIT", f64::from(speed) / 1000.0),
                speed => format!("{speed} MBIT"),
            }
            .into(),
            active: wired.link == Link::On,
            busy: wired.link == Link::Changing,
            ..CenterRow::default()
        };
        rows.push((row, Target::Nothing));
    }
    if network.wifi == Some(true) {
        rows.push(heading(if network.wireless.is_empty() {
            "WI-FI, SEARCHING"
        } else {
            "WI-FI"
        }));
    }
    for wireless in &network.wireless {
        let target = if wireless.link == Link::Off && wireless.needs_password() {
            Target::AskForPassword(wireless.clone())
        } else {
            wireless.toggle(None).map_or(Target::Nothing, |command| {
                Target::Request(Request::Network(command))
            })
        };
        let row = CenterRow {
            kind: RowKind::Wifi,
            name: wireless.name.as_str().into(),
            detail: match (wireless.link, wireless.security) {
                (Link::On | Link::Changing, _) => link_detail(wireless.link),
                _ if wireless.is_saved() => "SAVED",
                (_, Security::Open) => "OPEN",
                (_, Security::Password) => "NEEDS PASSWORD",
                (_, Security::Other) => "NEEDS MORE THAN A PASSWORD",
            }
            .into(),
            value: format!("{}%", wireless.strength).into(),
            active: wireless.link == Link::On,
            busy: wireless.link == Link::Changing,
            clickable: target != Target::Nothing,
        };
        rows.push((row, target));
    }
    if !network.tunnels.is_empty() {
        rows.push(heading("VPN"));
    }
    for tunnel in &network.tunnels {
        let row = CenterRow {
            kind: RowKind::Vpn,
            name: tunnel.name.as_str().into(),
            detail: link_detail(tunnel.link).into(),
            active: tunnel.link == Link::On,
            busy: tunnel.link == Link::Changing,
            clickable: true,
            ..CenterRow::default()
        };
        let target = tunnel.toggle().map_or(Target::Nothing, |command| {
            Target::Request(Request::Network(command))
        });
        rows.push((row, target));
    }
    rows
}

fn bluetooth_rows(state: &State) -> Vec<(CenterRow, Target)> {
    let Some(bluetooth) = state.bluetooth.as_ref().filter(|bluetooth| bluetooth.is_on) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    if !bluetooth.devices.is_empty() {
        rows.push(heading("PAIRED DEVICES"));
    }
    for device in &bluetooth.devices {
        let is_busy = state.busy.contains(&device.path);
        let command = if device.is_connected {
            bluetooth::Command::Disconnect(device.path.clone())
        } else {
            bluetooth::Command::Connect(device.path.clone())
        };
        let row = CenterRow {
            kind: RowKind::Bluetooth,
            name: device.name.as_str().into(),
            detail: match (is_busy, device.is_connected) {
                (true, true) => "DISCONNECTING",
                (true, false) => "CONNECTING",
                (false, true) => "CONNECTED",
                (false, false) => "",
            }
            .into(),
            value: device
                .battery
                .map(|battery| format!("{battery}%"))
                .unwrap_or_default()
                .into(),
            active: device.is_connected,
            busy: is_busy,
            clickable: !is_busy,
        };
        let target = if is_busy {
            Target::Nothing
        } else {
            Target::Request(Request::Bluetooth(command))
        };
        rows.push((row, target));
    }
    rows
}

#[cfg(test)]
pub(crate) mod tests {
    use zbus::zvariant::OwnedObjectPath;

    use super::*;
    use crate::network::{
        self,
        tests::{network, tunnel, wireless},
    };

    fn device(id: &str, description: &str, is_default: bool) -> AudioDevice {
        AudioDevice {
            id: id.into(),
            description: description.into(),
            percent: 40,
            is_muted: false,
            is_default,
        }
    }

    pub(crate) fn state() -> State {
        State {
            outputs: vec![
                device("a", "Headphones", true),
                device("b", "HD Audio Stereo (HDMI) [U27G3X]", false),
            ],
            inputs: vec![device("c", "Microphone", true)],
            network: Some(network(
                vec![
                    wireless("Home", Security::Password, true, Link::On),
                    wireless("Neighbour", Security::Password, false, Link::Off),
                    wireless("Office", Security::Other, false, Link::Off),
                ],
                vec![tunnel("Work")],
            )),
            bluetooth: Some(Bluetooth {
                is_on: true,
                adapter: OwnedObjectPath::try_from("/hci0").expect("a valid path"),
                devices: vec![
                    bluetooth::tests::device("Pad", true),
                    bluetooth::tests::device("Mouse", false),
                ],
            }),
            night: Some(false),
            ..State::default()
        }
    }

    fn view(tab: CenterTab) -> CenterView {
        let mut view = CenterView::default();
        view.update(state());
        view.tab = tab;
        view.targets = match tab {
            CenterTab::Sound => sound_rows(&view.state),
            CenterTab::Network => network_rows(view.state.network.as_ref()),
            CenterTab::Bluetooth => bluetooth_rows(&view.state),
        }
        .into_iter()
        .map(|(_, target)| target)
        .collect();
        view
    }

    #[test]
    fn rows_choose_devices() {
        let mut sound = view(CenterTab::Sound);
        // The heading and the device that is already in use.
        assert_eq!(sound.handle(Event::ClickRow(0)), None);
        assert_eq!(sound.handle(Event::ClickRow(1)), None);
        assert_eq!(
            sound.handle(Event::ClickRow(2)),
            Some(Request::UseDevice(Direction::Output, "b".into()))
        );
        assert_eq!(sound.handle(Event::ClickRow(99)), None);
        assert_eq!(
            split_description("HD Audio Stereo (HDMI) [U27G3X]"),
            ("U27G3X", "HD Audio Stereo (HDMI)")
        );

        let mut bluetooth = view(CenterTab::Bluetooth);
        assert!(matches!(
            bluetooth.handle(Event::ClickRow(1)),
            Some(Request::Bluetooth(bluetooth::Command::Disconnect(_)))
        ));
        assert!(matches!(
            bluetooth.handle(Event::ClickRow(2)),
            Some(Request::Bluetooth(bluetooth::Command::Connect(_)))
        ));
    }

    #[test]
    fn passwords_are_asked_for_and_forgotten() {
        let mut view = view(CenterTab::Network);
        assert!(matches!(
            view.handle(Event::ClickRow(1)),
            Some(Request::Network(network::Command::Disconnect(_)))
        ));
        // Needs a user name.
        assert_eq!(view.handle(Event::ClickRow(3)), None);
        assert!(!view.is_asking());

        assert_eq!(view.handle(Event::ClickRow(2)), None);
        assert!(view.is_asking());
        view.press(Key::Text("secret".into()));
        assert_eq!(view.press(Key::Launch), None, "too short");
        view.press(Key::Text("123".into()));
        view.press(Key::DeleteCharacter);
        let request = view.press(Key::Launch);
        assert!(matches!(
            request,
            Some(Request::Network(network::Command::Join {
                password: Some(Secret(password)),
                ..
            })) if password == "secret12"
        ));
        assert!(!view.is_asking());

        view.handle(Event::ClickRow(2));
        view.press(Key::Text("secret12".into()));
        view.close();
        assert_eq!(view.handle(Event::Join), None);
    }

    #[test]
    fn switches_change_the_current_state() {
        let mut view = view(CenterTab::Sound);
        assert_eq!(
            view.handle(Event::ToggleWifi),
            Some(Request::Network(network::Command::SetWifi(false)))
        );
        assert_eq!(
            view.handle(Event::ToggleNight),
            Some(Request::SetNight(true))
        );
        assert_eq!(wifi_status(view.state.network.as_ref()), "Home");
        assert_eq!(bluetooth_status(view.state.bluetooth.as_ref()), "Pad");
        view.update(State::default());
        for event in [
            Event::ToggleWifi,
            Event::ToggleBluetooth,
            Event::ToggleNight,
        ] {
            assert_eq!(view.handle(event), None);
        }
    }
}
