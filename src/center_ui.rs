//! Shows the control center and translates clicks into requests.

use std::sync::mpsc::Sender;

use qrcode::{Color, QrCode};
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};
use zbus::OwnedObjectPath;

use crate::{
    CenterMenu, CenterRow, ControlCenter, RowKind, WifiField,
    bluetooth::{self, Bluetooth},
    center::{AudioDevice, Direction, PowerAction, Request, State},
    hyprland::DisplayEffects,
    launcher::Key,
    models,
    network::{Link, Network, Secret, Security, Tunnel, WifiShare, Wireless},
    pairing::{Answer, Kind, Question},
    system::Action,
};

/// Has room for a long menu. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (460, 728);

pub(crate) fn connect_display_effects(center: &ControlCenter, actions: &Sender<Action>) {
    let requests = actions.clone();
    center.on_toggle_screen_share_privacy(move || {
        let _ = requests.send(Action::ToggleScreenSharePrivacy);
    });
    let requests = actions.clone();
    center.on_toggle_blur(move || {
        let _ = requests.send(Action::ToggleBlur);
    });
}

pub(crate) fn show_display_effects(center: &ControlCenter, effects: DisplayEffects) {
    center.set_has_screen_share_privacy(effects.screen_share_privacy.is_some());
    center.set_screen_share_privacy(effects.screen_share_privacy == Some(true));
    center.set_has_blur(effects.blur.is_some());
    center.set_blur(effects.blur == Some(true));
}
/// The range that WPA allows.
const PASSWORD_LENGTH: std::ops::RangeInclusive<usize> = 8..=63;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Event {
    /// Opens it, or closes it if it is already open.
    ToggleMenu(CenterMenu),
    /// Contains the position in the list.
    ClickRow(usize),
    /// Has to be repeated to have an effect.
    ForgetRow(usize),
    ShareRow(usize),
    CloseWifiShare,
    CopyWifi(WifiField),
    ToggleWifi,
    ToggleBluetooth,
    ToggleVpn,
    ToggleNight,
    SetVolume(Direction, i32),
    ToggleMute(Direction),
    /// Contain the position of a sound device in the list.
    SetRowVolume(usize, i32),
    ToggleRowMute(usize),
    Power(PowerAction),
    /// Uses what was typed, or confirms a code.
    Join,
    CancelPrompt,
}

/// What a click on a row does.
#[derive(Clone, Debug, PartialEq)]
enum Target {
    Nothing,
    Request(Request),
    AskForPassword(Wireless),
    ShareWifi(OwnedObjectPath),
    /// Something that can also be forgotten.
    Saved {
        click: Request,
        forget: Request,
        share: Option<OwnedObjectPath>,
    },
}

#[derive(Default)]
pub(crate) struct CenterView {
    state: State,
    /// `None` until the first state arrived.
    is_ready: bool,
    menu: CenterMenu,
    is_menu_open: bool,
    /// One for each row.
    targets: Vec<Target>,
    /// The network to join and what was typed so far.
    password: Option<(Wireless, Secret)>,
    /// What was typed so far to answer the question about a pairing.
    code: String,
    /// The question that the menu was opened for.
    announced: Option<Question>,
    /// Waits for another click to confirm it. Not the row, which can move.
    forgetting: Option<Request>,
    share_id: u64,
    wifi_share: Option<ShareView>,
}

struct ShareView {
    result: Option<Result<WifiShare, &'static str>>,
    qr: Image,
    status: &'static str,
    copy_status: &'static str,
}

/// Takes the place of the list.
#[derive(Default)]
struct Prompt {
    title: &'static str,
    name: String,
    /// Shown as it is.
    code: String,
    /// The number of hidden characters.
    length: usize,
    hint: &'static str,
    /// Empty if there is nothing to confirm.
    action: &'static str,
    is_complete: bool,
}

impl CenterView {
    pub(crate) fn update(&mut self, state: State) {
        self.state = state;
        self.is_ready = true;
        // Does not turn a password that is being typed into a code, which would be readable.
        if self.announced != self.state.question && self.password.is_none() {
            self.code.clear();
            self.announced.clone_from(&self.state.question);
            if self.announced.is_some() {
                self.wifi_share = None;
                self.menu = CenterMenu::Bluetooth;
                self.is_menu_open = true;
            }
        }
    }

    /// Closes the menu and forgets a password that was not used.
    pub(crate) fn close(&mut self) {
        self.is_menu_open = false;
        self.password = None;
        self.code.clear();
        self.announced = None;
        self.forgetting = None;
        self.wifi_share = None;
        self.state.problem = None;
    }

    pub(crate) fn handle(&mut self, event: Event) -> Option<Request> {
        let forgetting = self.forgetting.take();
        match event {
            Event::ToggleMenu(menu) => {
                let shows_devices =
                    |view: &Self| view.is_menu_open && view.menu == CenterMenu::Bluetooth;
                let did_show = shows_devices(self);
                self.is_menu_open = !(self.is_menu_open && self.menu == menu);
                self.menu = menu;
                self.password = None;
                self.wifi_share = None;
                let shows = shows_devices(self);
                (shows != did_show).then_some(Request::Discover(shows))
            }
            Event::ClickRow(row) => match self.targets.get(row)?.clone() {
                Target::Nothing | Target::ShareWifi(_) => None,
                Target::Request(request) | Target::Saved { click: request, .. } => Some(request),
                Target::AskForPassword(network) => {
                    self.password = Some((network, Secret::default()));
                    None
                }
            },
            Event::ForgetRow(row) => {
                let Target::Saved { forget, .. } = self.targets.get(row)?.clone() else {
                    return None;
                };
                if forgetting.as_ref() == Some(&forget) {
                    return Some(forget);
                }
                self.forgetting = Some(forget);
                None
            }
            Event::ShareRow(row) => {
                if !self.is_menu_open || self.menu != CenterMenu::Network {
                    return None;
                }
                let profile = match self.targets.get(row)? {
                    Target::Saved {
                        share: Some(profile),
                        ..
                    }
                    | Target::ShareWifi(profile) => profile,
                    _ => return None,
                };
                self.share_id += 1;
                self.wifi_share = Some(ShareView {
                    result: None,
                    qr: Image::default(),
                    status: "Reading the saved Wi-Fi details…",
                    copy_status: "",
                });
                Some(Request::ShareWifi(self.share_id, profile.clone()))
            }
            Event::CloseWifiShare => {
                self.wifi_share = None;
                None
            }
            Event::CopyWifi(_) => None,
            Event::ToggleWifi => {
                self.wifi_share = None;
                let is_on = self.state.network.as_ref()?.wifi?;
                Some(Request::Network(crate::network::Command::SetWifi(!is_on)))
            }
            Event::ToggleBluetooth => {
                let Bluetooth { adapter, is_on, .. } = self.state.bluetooth.as_ref()?;
                let command = bluetooth::Command::SetPower(adapter.clone(), !is_on);
                Some(Request::Bluetooth(command))
            }
            Event::ToggleVpn => {
                let command = self.state.network.as_ref()?.toggle_tunnels()?;
                Some(Request::Network(command))
            }
            Event::ToggleNight => Some(Request::SetNight(!self.state.night?)),
            Event::SetVolume(direction, percent) => {
                let id = self.state.device(direction)?.id.clone();
                Some(Request::SetVolume(direction, id, percent))
            }
            Event::ToggleMute(direction) => {
                let id = self.state.device(direction)?.id.clone();
                Some(Request::ToggleMute(direction, id))
            }
            Event::SetRowVolume(row, percent) => {
                let (direction, id) = self.audio_device(row)?;
                Some(Request::SetVolume(direction, id, percent))
            }
            Event::ToggleRowMute(row) => {
                let (direction, id) = self.audio_device(row)?;
                Some(Request::ToggleMute(direction, id))
            }
            Event::Power(action) => Some(Request::Power(action)),
            Event::Join => self.join(),
            Event::CancelPrompt => {
                let is_pairing = self.question().is_some();
                self.password = None;
                is_pairing.then(|| {
                    self.state.question = None;
                    self.code.clear();
                    Request::CancelPairing
                })
            }
        }
    }

    pub(crate) fn is_sharing_wifi(&self) -> bool {
        self.wifi_share.is_some()
    }

    pub(crate) fn update_wifi_share(&mut self, id: u64, result: Result<WifiShare, &'static str>) {
        let Some(view) = self.wifi_share.as_mut().filter(|_| id == self.share_id) else {
            return;
        };
        view.status = match &result {
            Ok(details) => {
                let payload = details.qr_payload();
                if let Some(payload) = payload {
                    if let Ok(code) = QrCode::new(payload.as_bytes()) {
                        view.qr = wifi_qr_image(&code);
                        ""
                    } else {
                        "Could not generate the Wi-Fi QR code."
                    }
                } else {
                    details.problem.unwrap_or_default()
                }
            }
            Err(message) => message,
        };
        view.result = Some(result);
    }

    pub(crate) fn wifi_copy_text(&self, field: WifiField) -> Option<Secret> {
        let details = self.wifi_share.as_ref()?.result.as_ref()?.as_ref().ok()?;
        match field {
            WifiField::Name => Some(Secret(details.name.clone())),
            WifiField::Password => details.password.clone(),
            WifiField::Details => {
                let mut text = format!(
                    "Network name: {}\nSecurity: {}",
                    details.name, details.security
                );
                if details.hidden {
                    text.push_str("\nHidden network: Yes");
                }
                if let Some(Secret(password)) = &details.password {
                    text.push_str("\nPassword: ");
                    text.push_str(password);
                }
                Some(Secret(text))
            }
        }
    }

    pub(crate) fn wifi_copy_status(&mut self, copied: bool) {
        if let Some(view) = &mut self.wifi_share {
            view.copy_status = if copied {
                "Copied to clipboard."
            } else {
                "Clipboard is unavailable."
            };
        }
    }

    pub(crate) fn show_wifi_share(&self, center: &ControlCenter) {
        let view = self.wifi_share.as_ref();
        let details = view.and_then(|view| view.result.as_ref()?.as_ref().ok());
        center.set_wifi_share_open(view.is_some());
        center.set_wifi_share_qr(view.map(|view| view.qr.clone()).unwrap_or_default());
        center.set_wifi_share_has_qr(view.is_some_and(|view| view.qr.size().width > 0));
        center.set_wifi_share_name(details.map_or("", |details| details.name.as_str()).into());
        center.set_wifi_share_security(details.map_or("", |details| details.security).into());
        center.set_wifi_share_password(
            details
                .and_then(|details| details.password.as_ref())
                .map_or("", |password| password.0.as_str())
                .into(),
        );
        center.set_wifi_share_hidden(details.is_some_and(|details| details.hidden));
        center.set_wifi_share_status(view.map_or("", |view| view.status).into());
        center.set_wifi_share_copy_status(view.map_or("", |view| view.copy_status).into());
    }

    fn audio_device(&self, row: usize) -> Option<(Direction, String)> {
        let direction = match self.menu {
            CenterMenu::Output => Direction::Output,
            CenterMenu::Microphone => Direction::Input,
            CenterMenu::Network | CenterMenu::Bluetooth | CenterMenu::Vpn => return None,
        };
        let device = self.state.devices(direction).get(row)?;
        Some((direction, device.id.clone()))
    }

    /// The one that is visible.
    fn question(&self) -> Option<&Question> {
        let is_visible = self.is_menu_open && self.menu == CenterMenu::Bluetooth;
        self.state.question.as_ref().filter(|_| is_visible)
    }

    fn join(&mut self) -> Option<Request> {
        if let Some(question) = self.question().cloned() {
            let answer = match question.kind {
                Kind::Compare(_) => Answer::Same,
                Kind::EnterPasskey | Kind::EnterPin if !self.code.is_empty() => {
                    Answer::Code(std::mem::take(&mut self.code))
                }
                Kind::Show(_) | Kind::EnterPasskey | Kind::EnterPin => return None,
            };
            self.state.question = None;
            return Some(Request::Answer(question, answer));
        }
        let (network, password) = self
            .password
            .take_if(|(_, password)| PASSWORD_LENGTH.contains(&password.0.len()))?;
        network.toggle(Some(password)).map(Request::Network)
    }

    pub(crate) fn is_asking(&self) -> bool {
        self.password.is_some() || self.question().is_some()
    }

    fn prompt(&self) -> Option<Prompt> {
        if let Some((network, Secret(password))) = &self.password {
            return Some(Prompt {
                title: "PASSWORD FOR",
                name: network.name.clone(),
                length: password.chars().count(),
                hint: "TYPE THE PASSWORD",
                action: "CONNECT",
                is_complete: PASSWORD_LENGTH.contains(&password.len()),
                ..Prompt::default()
            });
        }
        let question = self.question()?;
        let bluetooth = self.state.bluetooth.as_ref()?;
        let mut devices = bluetooth.nearby.iter().chain(&bluetooth.devices);
        let name = devices
            .find(|device| device.path == question.device)
            .map_or("Unknown device", |device| &device.name)
            .to_owned();
        Some(match &question.kind {
            Kind::Compare(code) => Prompt {
                title: "SAME CODE ON THIS DEVICE?",
                name,
                code: code.clone(),
                action: "PAIR",
                is_complete: true,
                ..Prompt::default()
            },
            Kind::Show(code) => Prompt {
                title: "TYPE THIS CODE AND PRESS ENTER ON",
                name,
                code: code.clone(),
                ..Prompt::default()
            },
            Kind::EnterPasskey | Kind::EnterPin => Prompt {
                title: "CODE OF",
                name,
                code: self.code.clone(),
                hint: "TYPE THE CODE",
                action: "PAIR",
                is_complete: !self.code.is_empty(),
                ..Prompt::default()
            },
        })
    }

    /// Edits the password or code.
    pub(crate) fn press(&mut self, key: Key) -> Option<Request> {
        if let Some(kind) = self.question().map(|question| question.kind.clone()) {
            if let Key::Launch = key {
                return self.join();
            }
            if let Kind::EnterPasskey | Kind::EnterPin = kind {
                key.edit(&mut self.code);
                self.code = kind.clean(&self.code);
            }
            return None;
        }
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
        let (rows, targets) = rows(&self.state, self.menu)
            .into_iter()
            .map(|(mut row, target)| {
                if let Target::Saved { forget, share, .. } = &target {
                    row.can_forget = true;
                    row.forgetting = self.forgetting.as_ref() == Some(forget);
                    row.can_share = share.is_some();
                } else if matches!(target, Target::ShareWifi(_)) {
                    row.can_share = true;
                }
                (row, target)
            })
            .unzip::<CenterRow, Target, Vec<_>, Vec<_>>();
        self.targets = targets;
        center.set_rows(models::update(center.get_rows(), rows));
        center.set_menu(self.menu);
        center.set_menu_open(self.is_menu_open);
        center.set_empty_text(
            match self.menu {
                _ if !self.is_ready => "LOADING",
                CenterMenu::Bluetooth
                    if self.state.bluetooth.as_ref().is_some_and(|all| !all.is_on) =>
                {
                    "TURNED OFF"
                }
                CenterMenu::Vpn if self.state.network.is_some() => "NOT SET UP",
                _ => "UNAVAILABLE",
            }
            .into(),
        );
        center.set_problem(self.state.problem.as_deref().unwrap_or_default().into());
        self.show_wifi_share(center);

        let prompt = self.prompt().unwrap_or_default();
        center.set_prompt_title(prompt.title.into());
        center.set_prompt_for(prompt.name.into());
        center.set_prompt_code(prompt.code.into());
        center.set_prompt_length(i32::try_from(prompt.length).unwrap_or(i32::MAX));
        center.set_prompt_hint(prompt.hint.into());
        center.set_prompt_action(prompt.action.into());
        center.set_can_join(prompt.is_complete);

        let network = self.state.network.as_ref();
        let wifi = network.and_then(|network| network.wifi);
        center.set_has_wifi(wifi.is_some());
        center.set_wifi(wifi == Some(true));
        center.set_network_status(network_status(network).into());
        let tunnels = network.map_or(&[][..], |network| &network.tunnels);
        center.set_has_vpn(!tunnels.is_empty());
        center.set_vpn(tunnels.iter().any(|tunnel| tunnel.link != Link::Off));
        center.set_vpn_status(vpn_status(tunnels).into());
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
            center.set_output_name(split_description(&output.description).0.into());
            center.set_output_volume(output.percent);
            center.set_output_muted(output.is_muted);
        }
        center.set_has_input(input.is_some());
        if let Some(input) = input {
            center.set_input_name(split_description(&input.description).0.into());
            center.set_input_volume(input.percent);
            center.set_input_muted(input.is_muted);
        }
    }
}

fn wifi_qr_image(code: &QrCode) -> Image {
    // Keep the four-module white border required by QR scanners.
    const BORDER: usize = 4;
    let modules = code.width();
    let side = (modules + 2 * BORDER) as u32;
    let mut buffer = SharedPixelBuffer::<Rgb8Pixel>::new(side, side);
    let pixels = buffer.make_mut_slice();
    pixels.fill(Rgb8Pixel {
        r: 255,
        g: 255,
        b: 255,
    });
    for (index, module) in code.to_colors().into_iter().enumerate() {
        if module == Color::Dark {
            let x = index % modules + BORDER;
            let y = index / modules + BORDER;
            pixels[y * side as usize + x] = Rgb8Pixel::default();
        }
    }
    Image::from_rgb8(buffer)
}

fn network_status(network: Option<&Network>) -> String {
    let Some(network) = network else {
        return "NOT AVAILABLE".into();
    };
    let is_wired = network.wired.iter().any(|wired| wired.link == Link::On);
    let wireless = network
        .wireless
        .iter()
        .find(|wireless| wireless.link != Link::Off);
    match (is_wired, wireless) {
        (true, Some(wireless)) => format!("Ethernet, {}", wireless.name),
        (true, None) => "Ethernet".into(),
        (false, Some(wireless)) => wireless.name.clone(),
        (false, None) if network.wifi == Some(false) => "WI-FI OFF".into(),
        (false, None) => "NOT CONNECTED".into(),
    }
}

fn vpn_status(tunnels: &[Tunnel]) -> String {
    let mut used = tunnels.iter().filter(|tunnel| tunnel.link != Link::Off);
    match (used.next(), used.count()) {
        _ if tunnels.is_empty() => "NOT SET UP".into(),
        (None, _) => "OFF".into(),
        (Some(tunnel), 0) => tunnel.name.clone(),
        (Some(_), others) => format!("{} CONNECTED", others + 1),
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

/// With a button that starts a search, or shows that one is going on.
fn search_heading(name: &str, is_searching: bool, request: Request) -> (CenterRow, Target) {
    let name = if is_searching {
        format!("{name}, SEARCHING")
    } else {
        name.to_owned()
    };
    let (row, _) = heading(&name);
    let row = CenterRow {
        value: "SCAN".into(),
        busy: is_searching,
        clickable: !is_searching,
        ..row
    };
    let target = if is_searching {
        Target::Nothing
    } else {
        Target::Request(request)
    };
    (row, target)
}

fn rows(state: &State, menu: CenterMenu) -> Vec<(CenterRow, Target)> {
    match menu {
        CenterMenu::Network => network_rows(state),
        CenterMenu::Bluetooth => bluetooth_rows(state),
        CenterMenu::Vpn => vpn_rows(state.network.as_ref()),
        CenterMenu::Output => audio_rows(Direction::Output, RowKind::Output, &state.outputs),
        CenterMenu::Microphone => audio_rows(Direction::Input, RowKind::Microphone, &state.inputs),
    }
}

fn audio_rows(
    direction: Direction,
    kind: RowKind,
    devices: &[AudioDevice],
) -> Vec<(CenterRow, Target)> {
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
                has_volume: true,
                volume: device.percent,
                muted: device.is_muted,
                ..CenterRow::default()
            };
            let target = if device.is_default {
                Target::Nothing
            } else {
                Target::Request(Request::UseDevice(direction, device.id.clone()))
            };
            (row, target)
        })
        .collect()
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

fn network_rows(state: &State) -> Vec<(CenterRow, Target)> {
    let Some(network) = &state.network else {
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
        rows.push(search_heading(
            "WI-FI",
            state.is_scanning || network.wireless.is_empty(),
            Request::Scan,
        ));
    }
    for wireless in &network.wireless {
        let target = if wireless.link == Link::Off && wireless.needs_password() {
            Target::AskForPassword(wireless.clone())
        } else {
            let forget = wireless
                .forget()
                .filter(|_| wireless.link != Link::Changing);
            match (wireless.toggle(None), forget) {
                (Some(click), Some(forget)) => Target::Saved {
                    click: Request::Network(click),
                    forget: Request::Network(forget),
                    share: wireless.share_profile().cloned(),
                },
                (Some(click), None) => Target::Request(Request::Network(click)),
                (None, _) => Target::Nothing,
            }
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
            ..CenterRow::default()
        };
        rows.push((row, target));
    }
    if !network.saved_wifi.is_empty() {
        rows.push(heading("SAVED WI-FI"));
        rows.extend(network.saved_wifi.iter().map(|wifi| {
            let row = CenterRow {
                kind: RowKind::Wifi,
                name: wifi.name.as_str().into(),
                detail: if wifi.name == wifi.profile_name {
                    ""
                } else {
                    wifi.profile_name.as_str()
                }
                .into(),
                ..CenterRow::default()
            };
            (row, Target::ShareWifi(wifi.profile.clone()))
        }));
    }
    rows
}

fn vpn_rows(network: Option<&Network>) -> Vec<(CenterRow, Target)> {
    let tunnels = network.map_or(&[][..], |network| &network.tunnels);
    let mut rows = Vec::new();
    for tunnel in tunnels {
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
            ..CenterRow::default()
        };
        let target = if is_busy {
            Target::Nothing
        } else {
            let forget = bluetooth::Command::Forget {
                adapter: bluetooth.adapter.clone(),
                device: device.path.clone(),
            };
            Target::Saved {
                share: None,
                click: Request::Bluetooth(command),
                forget: Request::Bluetooth(forget),
            }
        };
        rows.push((row, target));
    }
    rows.push(search_heading(
        "NEARBY",
        state.is_discovering,
        Request::Discover(true),
    ));
    for device in &bluetooth.nearby {
        let is_busy = state.busy.contains(&device.path);
        let row = CenterRow {
            kind: RowKind::Bluetooth,
            name: device.name.as_str().into(),
            detail: if is_busy { "PAIRING" } else { "NOT PAIRED" }.into(),
            busy: is_busy,
            clickable: !is_busy,
            ..CenterRow::default()
        };
        let target = if is_busy {
            Target::Nothing
        } else {
            Target::Request(Request::Pair(device.path.clone()))
        };
        rows.push((row, target));
    }
    rows
}

#[cfg(test)]
pub(crate) mod tests {
    use zbus::OwnedObjectPath;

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
                vec![
                    tunnel("Private", 1, Link::Off),
                    tunnel("Work", 2, Link::Off),
                ],
            )),
            bluetooth: Some(Bluetooth {
                is_on: true,
                adapter: OwnedObjectPath::try_from("/hci0").expect("a valid path"),
                devices: vec![
                    bluetooth::tests::device("Pad", true),
                    bluetooth::tests::device("Mouse", false),
                ],
                nearby: Vec::new(),
            }),
            night: Some(false),
            ..State::default()
        }
    }

    fn view(menu: CenterMenu) -> CenterView {
        let mut view = CenterView::default();
        view.update(state());
        view.handle(Event::ToggleMenu(menu));
        view.targets = rows(&view.state, menu)
            .into_iter()
            .map(|(_, target)| target)
            .collect();
        view
    }

    #[test]
    fn only_one_menu_is_open() {
        let mut view = view(CenterMenu::Output);
        assert!(view.is_menu_open);
        view.handle(Event::ToggleMenu(CenterMenu::Network));
        assert!(view.is_menu_open);
        view.handle(Event::ToggleMenu(CenterMenu::Network));
        assert!(!view.is_menu_open);
        view.handle(Event::ToggleMenu(CenterMenu::Network));
        view.close();
        assert!(!view.is_menu_open);
    }

    #[test]
    fn rows_choose_devices() {
        let mut sound = view(CenterMenu::Output);
        // Already in use.
        assert_eq!(sound.handle(Event::ClickRow(0)), None);
        assert_eq!(
            sound.handle(Event::ClickRow(1)),
            Some(Request::UseDevice(Direction::Output, "b".into()))
        );
        assert_eq!(sound.handle(Event::ClickRow(99)), None);
        // Also works for devices that are not in use.
        assert_eq!(
            sound.handle(Event::SetRowVolume(1, 30)),
            Some(Request::SetVolume(Direction::Output, "b".into(), 30))
        );
        assert_eq!(
            sound.handle(Event::ToggleRowMute(0)),
            Some(Request::ToggleMute(Direction::Output, "a".into()))
        );
        assert_eq!(sound.handle(Event::SetRowVolume(2, 30)), None);
        assert_eq!(
            sound.handle(Event::SetVolume(Direction::Input, 20)),
            Some(Request::SetVolume(Direction::Input, "c".into(), 20))
        );
        assert_eq!(
            split_description("HD Audio Stereo (HDMI) [U27G3X]"),
            ("U27G3X", "HD Audio Stereo (HDMI)")
        );

        let mut bluetooth = view(CenterMenu::Bluetooth);
        assert!(matches!(
            bluetooth.handle(Event::ClickRow(0)),
            Some(Request::Bluetooth(bluetooth::Command::Disconnect(_)))
        ));
        assert!(matches!(
            bluetooth.handle(Event::ClickRow(1)),
            Some(Request::Bluetooth(bluetooth::Command::Connect(_)))
        ));
    }

    #[test]
    fn devices_are_only_searched_while_their_menu_is_open() {
        let mut view = CenterView::default();
        let mut toggle = |menu| view.handle(Event::ToggleMenu(menu));
        assert_eq!(toggle(CenterMenu::Network), None);
        assert_eq!(toggle(CenterMenu::Bluetooth), Some(Request::Discover(true)));
        assert_eq!(toggle(CenterMenu::Output), Some(Request::Discover(false)));
        toggle(CenterMenu::Bluetooth);
        assert_eq!(
            toggle(CenterMenu::Bluetooth),
            Some(Request::Discover(false))
        );
    }

    #[test]
    fn searches_are_shown_and_found_devices_can_be_paired() {
        let mut state = state();
        let names = |state: &State, menu| -> Vec<String> {
            let rows = rows(state, menu).into_iter();
            rows.map(|(row, _)| row.name.to_string()).collect()
        };
        assert_eq!(names(&state, CenterMenu::Network)[0], "WI-FI");
        assert_eq!(
            names(&state, CenterMenu::Bluetooth),
            ["Pad", "Mouse", "NEARBY"]
        );
        let target = |state: &State, menu, row: usize| rows(state, menu)[row].1.clone();
        let (scan, discover) = (Request::Scan, Request::Discover(true));
        assert_eq!(
            target(&state, CenterMenu::Network, 0),
            Target::Request(scan)
        );
        assert_eq!(
            target(&state, CenterMenu::Bluetooth, 2),
            Target::Request(discover)
        );
        state.is_scanning = true;
        state.is_discovering = true;
        let watch = bluetooth::tests::device("Watch", false);
        if let Some(bluetooth) = &mut state.bluetooth {
            bluetooth.nearby.push(watch.clone());
        }
        assert_eq!(names(&state, CenterMenu::Network)[0], "WI-FI, SEARCHING");
        assert_eq!(target(&state, CenterMenu::Network, 0), Target::Nothing);
        assert_eq!(
            names(&state, CenterMenu::Bluetooth),
            ["Pad", "Mouse", "NEARBY, SEARCHING", "Watch"]
        );
        let pair = Target::Request(Request::Pair(watch.path.clone()));
        assert_eq!(rows(&state, CenterMenu::Bluetooth)[3].1, pair);
        // Not twice.
        state.busy.push(watch.path);
        let (row, target) = rows(&state, CenterMenu::Bluetooth).remove(3);
        assert_eq!((row.detail.as_str(), target), ("PAIRING", Target::Nothing));
    }

    #[test]
    fn passwords_are_asked_for_and_forgotten() {
        let mut view = view(CenterMenu::Network);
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
                password: Some(Secret(ref password)),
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
    fn forgetting_needs_two_clicks_on_the_same_thing() {
        let mut view = view(CenterMenu::Bluetooth);
        assert_eq!(view.handle(Event::ForgetRow(1)), None);
        // The devices have changed places in the meantime.
        view.targets.swap(0, 1);
        assert_eq!(view.handle(Event::ForgetRow(1)), None);
        view.handle(Event::ToggleNight);
        assert_eq!(view.handle(Event::ForgetRow(1)), None, "something else");
        assert!(matches!(
            view.handle(Event::ForgetRow(1)),
            Some(Request::Bluetooth(bluetooth::Command::Forget { device, .. }))
                if device.as_str() == "/device/Pad"
        ));
        assert_eq!(view.handle(Event::ForgetRow(2)), None, "a heading");

        let mut view = self::view(CenterMenu::Network);
        let is_saved = |target: &Target| matches!(target, Target::Saved { .. });
        let saved: Vec<_> = view.targets.iter().map(is_saved).collect();
        let row = saved.iter().position(|is_saved| *is_saved).expect("one");
        assert_eq!(view.handle(Event::ForgetRow(row)), None);
        assert!(matches!(
            view.handle(Event::ForgetRow(row)),
            Some(Request::Network(network::Command::Forget(_)))
        ));
    }

    pub(crate) fn asking(kind: Kind) -> State {
        let mut state = state();
        let device = bluetooth::tests::device("Watch", false);
        state.question = Some(Question {
            device: device.path.clone(),
            kind,
        });
        if let Some(bluetooth) = &mut state.bluetooth {
            bluetooth.nearby.push(device);
        }
        state
    }

    #[test]
    fn questions_about_a_pairing_open_the_menu_and_are_answered() {
        let mut view = CenterView::default();
        view.update(asking(Kind::Compare("123456".into())));
        assert!(view.is_asking());
        let prompt = view.prompt().expect("a question");
        assert_eq!((&*prompt.name, &*prompt.code), ("Watch", "123456"));
        assert!(matches!(
            view.press(Key::Launch),
            Some(Request::Answer(_, Answer::Same))
        ));
        assert!(!view.is_asking());

        view.update(asking(Kind::EnterPasskey));
        assert_eq!(view.press(Key::Launch), None, "nothing typed");
        view.press(Key::Text("12x3".into()));
        // The state is also published in between.
        view.update(asking(Kind::EnterPasskey));
        let code = Answer::Code("123".into());
        assert!(matches!(
            view.handle(Event::Join),
            Some(Request::Answer(_, answer)) if answer == code
        ));

        view.update(asking(Kind::Show("0000".into())));
        assert_eq!(view.press(Key::Launch), None);
        assert_eq!(
            view.handle(Event::CancelPrompt),
            Some(Request::CancelPairing)
        );
        assert_eq!(view.handle(Event::CancelPrompt), None);
    }

    #[test]
    fn a_question_does_not_interrupt_a_password() {
        let mut view = view(CenterMenu::Network);
        view.handle(Event::ClickRow(2));
        view.press(Key::Text("secret12".into()));
        view.update(asking(Kind::EnterPin));
        assert_eq!(view.prompt().expect("a password").title, "PASSWORD FOR");
        assert!(matches!(
            view.press(Key::Launch),
            Some(Request::Network(network::Command::Join { .. }))
        ));
        view.update(asking(Kind::EnterPin));
        assert_eq!(view.prompt().expect("a question").title, "CODE OF");
    }

    #[test]
    fn switches_change_the_current_state() {
        let mut view = view(CenterMenu::Output);
        assert_eq!(
            view.handle(Event::ToggleWifi),
            Some(Request::Network(network::Command::SetWifi(false)))
        );
        assert_eq!(
            view.handle(Event::ToggleNight),
            Some(Request::SetNight(true))
        );
        assert!(matches!(
            view.handle(Event::ToggleVpn),
            Some(Request::Network(network::Command::Connect { .. }))
        ));
        let mut tunnels = vec![tunnel("a", 0, Link::Off), tunnel("b", 0, Link::On)];
        assert_eq!(vpn_status(&tunnels), "b");
        tunnels[0].link = Link::Changing;
        assert_eq!(vpn_status(&tunnels), "2 CONNECTED");
        assert_eq!(vpn_status(&tunnels[..0]), "NOT SET UP");
        assert_eq!(network_status(view.state.network.as_ref()), "Home");
        assert_eq!(bluetooth_status(view.state.bluetooth.as_ref()), "Pad");
        view.update(State::default());
        for event in [
            Event::ToggleWifi,
            Event::ToggleBluetooth,
            Event::ToggleVpn,
            Event::ToggleNight,
        ] {
            assert_eq!(view.handle(event), None);
        }
    }
}
