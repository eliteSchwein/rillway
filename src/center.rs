//! Reads and changes everything in the control center on its own thread.

use std::{
    collections::{HashMap, HashSet},
    env, io,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;
use zbus::{Connection, OwnedObjectPath};

use crate::{
    bluetooth::{self, Bluetooth},
    bus,
    network::{self, Network},
    pairing::{self, Agent, Answer, Answers, Question},
    streams::{Channel, read_list},
};

/// Only while the control center is open.
const INTERVAL: Duration = Duration::from_millis(500);
const SCAN_INTERVAL: Duration = Duration::from_secs(15);
/// Usually takes about five seconds. Does not claim forever that it is still going on.
const SCAN_TIME: Duration = Duration::from_secs(12);
/// How long to search for Bluetooth devices, unless the user asks again.
const DISCOVERY_TIME: Duration = Duration::from_secs(30);
/// Until the next attempt if BlueZ refused to search.
const DISCOVERY_RETRY: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
/// For devices that have to be woken up first.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(40);

/// Warm light. Turning it off uses the neutral value instead of a reset, so that scripts that
/// compare the temperature notice it.
const NIGHT_TEMPERATURE: u32 = 3500;
const DAY_TEMPERATURE: u32 = 6500;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Direction {
    Output,
    Input,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AudioDevice {
    /// Identifies it.
    pub(crate) id: String,
    pub(crate) description: String,
    pub(crate) percent: i32,
    pub(crate) is_muted: bool,
    pub(crate) is_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    pub(crate) outputs: Vec<AudioDevice>,
    pub(crate) inputs: Vec<AudioDevice>,
    pub(crate) network: Option<Network>,
    pub(crate) bluetooth: Option<Bluetooth>,
    /// Whether the night light is on. `None` without `hyprsunset`.
    pub(crate) night: Option<bool>,
    /// Whether a search for networks is going on.
    pub(crate) is_scanning: bool,
    /// The same for Bluetooth devices.
    pub(crate) is_discovering: bool,
    /// What has to be answered to pair a device.
    pub(crate) question: Option<Question>,
    /// Bluetooth devices that are pairing, connecting or disconnecting.
    pub(crate) busy: Vec<OwnedObjectPath>,
    /// What went wrong last.
    pub(crate) problem: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PowerAction {
    Lock,
    LogOut,
    Suspend,
    Restart,
    ShutDown,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    /// Whether the control center is open.
    Watch(bool),
    /// Looks for networks now instead of some seconds later.
    Scan,
    /// Searches for Bluetooth devices for some time, or stops and forgets them. This can disturb
    /// the sound of headphones, so it is only on while somebody looks at them.
    Discover(bool),
    /// All of these contain the id of the device. The volume is in percent.
    SetVolume(Direction, String, i32),
    ToggleMute(Direction, String),
    UseDevice(Direction, String),
    Network(network::Command),
    ShareWifi(u64, OwnedObjectPath),
    Bluetooth(bluetooth::Command),
    /// Also connects the Bluetooth device.
    Pair(OwnedObjectPath),
    Answer(Question, Answer),
    CancelPairing,
    SetNight(bool),
    Power(PowerAction),
    /// Sent by the service itself. `None` takes the question back.
    Ask(Option<Question>),
    /// Sent by the service itself when something slow has ended.
    Finished(Option<OwnedObjectPath>, Result<(), String>),
}

pub(crate) enum Update {
    State(Box<State>),
    WifiShare(u64, Result<network::WifiShare, &'static str>),
}

#[derive(Deserialize)]
struct PulseDevice {
    name: String,
    description: String,
    mute: bool,
    #[serde(default)]
    volume: HashMap<String, Channel>,
    #[serde(default)]
    properties: HashMap<String, serde_json::Value>,
}

impl State {
    pub(crate) fn devices(&self, direction: Direction) -> &[AudioDevice] {
        match direction {
            Direction::Output => &self.outputs,
            Direction::Input => &self.inputs,
        }
    }

    /// The device in use.
    pub(crate) fn device(&self, direction: Direction) -> Option<&AudioDevice> {
        let mut devices = self.devices(direction).iter();
        devices.find(|device| device.is_default)
    }
}

/// Publishes the state until `publish` returns false.
pub(crate) fn start(
    publish: impl FnMut(Update) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    let service = Service {
        connection: None,
        own_requests: sender.clone(),
        wants_scan: false,
        discover_until: None,
        found: HashSet::new(),
        discovery_failed: None,
        pairing: None,
        state: State::default(),
    };
    thread::Builder::new()
        .name("control-center".into())
        .spawn(move || service.run(&requests, publish))?;
    Ok(sender)
}

struct Pairing {
    device: OwnedObjectPath,
    /// `None` if the user has cancelled it.
    answers: Option<Answers>,
}

struct Service {
    /// To the system bus.
    connection: Option<Connection>,
    own_requests: Sender<Request>,
    wants_scan: bool,
    discover_until: Option<Instant>,
    /// The Bluetooth devices of the last search. BlueZ forgets their signal when it ends.
    found: HashSet<OwnedObjectPath>,
    /// When BlueZ last refused to search.
    discovery_failed: Option<Instant>,
    pairing: Option<Pairing>,
    state: State,
}

impl Service {
    fn run(mut self, requests: &Receiver<Request>, mut publish: impl FnMut(Update) -> bool) {
        let mut is_watched = false;
        // When the last scan was requested, and when the one before it had ended.
        let mut scanned: Option<(Instant, Option<i64>)> = None;
        loop {
            let request = if is_watched {
                requests.recv_timeout(INTERVAL)
            } else {
                requests.recv().map_err(RecvTimeoutError::from)
            };
            let first = match request {
                Ok(request) => Some(request),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            let waiting = first.into_iter().chain(requests.try_iter()).collect();
            for request in skip_outdated(waiting) {
                if let Request::Watch(is_open) = request {
                    is_watched = is_open;
                    self.state.problem = None;
                    if !is_open {
                        self.stop_discovery();
                    }
                } else if let Request::ShareWifi(id, profile) = request {
                    if is_watched {
                        let result = self
                            .connection
                            .as_ref()
                            .ok_or("NetworkManager is unavailable.")
                            .and_then(|bus| network::share(bus, &profile));
                        if !publish(Update::WifiShare(id, result)) {
                            return;
                        }
                    }
                } else {
                    self.handle(request);
                }
            }
            if !is_watched {
                self.discover();
                continue;
            }
            self.read();
            self.discover();
            let is_due = scanned.is_none_or(|(time, _)| time.elapsed() >= SCAN_INTERVAL);
            if (std::mem::take(&mut self.wants_scan) || is_due)
                && let (Some(connection), Some(network)) = (&self.connection, &self.state.network)
            {
                network::scan(connection, network);
                scanned = Some((Instant::now(), network.scanned));
            }
            self.state.is_scanning = self.state.network.as_ref().is_some_and(|network| {
                network.wifi == Some(true)
                    && scanned.is_some_and(|(time, previous)| {
                        time.elapsed() < SCAN_TIME && network.scanned == previous
                    })
            });
            if !publish(Update::State(Box::new(self.state.clone()))) {
                return;
            }
        }
    }

    fn read(&mut self) {
        if self.connection.is_none() {
            // Tried again the next time.
            self.connection = bus::connect(CALL_TIMEOUT).ok();
        }
        let connection = self.connection.as_ref();
        self.state.network = connection.and_then(network::read);
        self.state.bluetooth = connection.and_then(bluetooth::read);
        if let Some(bluetooth) = &mut self.state.bluetooth {
            keep_found(&mut bluetooth.nearby, &mut self.found);
        }
        self.state.outputs = audio_devices("sinks", "get-default-sink");
        self.state.inputs = audio_devices("sources", "get-default-source");
        self.state.night = is_night();
    }

    fn stop_discovery(&mut self) {
        self.discover_until = None;
        self.found.clear();
    }

    /// Starts or ends the search for Bluetooth devices, if that is necessary.
    fn discover(&mut self) {
        let (Some(connection), Some(bluetooth)) = (&self.connection, &self.state.bluetooth) else {
            self.state.is_discovering = false;
            return;
        };
        if !bluetooth.is_on && self.discover_until.is_some() {
            // The time only starts when it is turned on.
            self.discover_until = Some(Instant::now() + DISCOVERY_TIME);
        }
        let is_wanted =
            bluetooth.is_on && self.discover_until.is_some_and(|end| Instant::now() < end);
        let has_failed = self
            .discovery_failed
            .is_some_and(|time| time.elapsed() < DISCOVERY_RETRY);
        if is_wanted == self.state.is_discovering || is_wanted && has_failed {
            return;
        }
        let result = bluetooth::discover(connection, &bluetooth.adapter, is_wanted);
        self.state.is_discovering = is_wanted && result.is_ok();
        self.discovery_failed = None;
        // Ending it fails if turning Bluetooth off already did that.
        if let Err(error) = result
            && is_wanted
        {
            eprintln!("rillway: could not search for Bluetooth devices: {error}");
            self.discovery_failed = Some(Instant::now());
        }
    }

    fn handle(&mut self, request: Request) {
        if !matches!(request, Request::Finished(..)) {
            self.state.problem = None;
        }
        let result = match request {
            Request::Watch(_) | Request::ShareWifi(..) => Ok(()),
            Request::Scan => {
                self.wants_scan = true;
                Ok(())
            }
            Request::Discover(true) => {
                self.discover_until = Some(Instant::now() + DISCOVERY_TIME);
                Ok(())
            }
            Request::Discover(false) => {
                self.stop_discovery();
                Ok(())
            }
            Request::SetVolume(direction, id, percent) => self.set_volume(direction, &id, percent),
            Request::ToggleMute(direction, id) => {
                pactl(&[&format!("set-{}-mute", kind(direction)), &id, "toggle"])
            }
            Request::UseDevice(direction, id) => {
                pactl(&[&format!("set-default-{}", kind(direction)), &id])
            }
            Request::SetNight(is_on) => {
                let temperature = if is_on {
                    NIGHT_TEMPERATURE
                } else {
                    DAY_TEMPERATURE
                };
                output(
                    "hyprctl",
                    &["hyprsunset", "temperature", &temperature.to_string()],
                )
                .map(drop)
            }
            Request::Network(command) => self.run_slowly(None, move || {
                network::perform(&slow_connection()?, &command)
            }),
            Request::Bluetooth(command) => {
                let object = command.object().clone();
                self.state.busy.push(object.clone());
                self.run_slowly(Some(object), move || {
                    bluetooth::perform(&slow_connection()?, &command)
                })
            }
            Request::Pair(device) => self.pair(device),
            Request::Answer(question, answer) => {
                if let Some(answers) = self.pairing.as_ref().and_then(|all| all.answers.as_ref()) {
                    // Fails if the device has given up in the meantime.
                    let _ = answers.try_send((question, answer));
                }
                self.state.question = None;
                Ok(())
            }
            Request::CancelPairing => {
                self.cancel_pairing();
                Ok(())
            }
            Request::Ask(question) => {
                let is_wanted = self.pairing.as_ref().is_some_and(|pairing| {
                    let device = question.as_ref().map(|question| &question.device);
                    pairing.answers.is_some() && device.is_none_or(|it| *it == pairing.device)
                });
                self.state.question = question.filter(|_| is_wanted);
                Ok(())
            }
            Request::Power(action) => power(action),
            Request::Finished(object, result) => {
                self.state.busy.retain(|busy| Some(busy) != object.as_ref());
                let ended = self
                    .pairing
                    .take_if(|pairing| Some(&pairing.device) == object.as_ref());
                if ended.is_some() {
                    self.state.question = None;
                }
                if ended.is_some_and(|pairing| pairing.answers.is_none()) {
                    // The user knows that it failed.
                    Ok(())
                } else {
                    result.map_err(io::Error::other)
                }
            }
        };
        if let Err(error) = result {
            eprintln!("rillway: the control center failed: {error}");
            self.state.problem = Some(error.to_string());
        }
    }

    fn pair(&mut self, device: OwnedObjectPath) -> io::Result<()> {
        if self.pairing.is_some() {
            return Err(io::Error::other("another device is still being paired"));
        }
        let requests = self.own_requests.clone();
        let (agent, answers) = Agent::new(device.clone(), move |question| {
            // Fails if Rillway is being stopped.
            let _ = requests.send(Request::Ask(question));
        });
        self.run_slowly(Some(device.clone()), move || pairing::pair(agent))?;
        self.state.busy.push(device.clone());
        self.pairing = Some(Pairing {
            device,
            answers: Some(answers),
        });
        Ok(())
    }

    fn cancel_pairing(&mut self) {
        self.state.question = None;
        if let Some(pairing) = &mut self.pairing {
            pairing.answers = None;
            if let Some(connection) = &self.connection {
                // Fails if refusing the question already ended it.
                let _ = bluetooth::cancel_pairing(connection, &pairing.device);
            }
        }
    }

    /// Also makes it audible again.
    fn set_volume(&self, direction: Direction, id: &str, percent: i32) -> io::Result<()> {
        let kind = kind(direction);
        let percent = format!("{}%", percent.clamp(0, 100));
        pactl(&[&format!("set-{kind}-volume"), id, &percent])?;
        let mut devices = self.state.devices(direction).iter();
        if devices.any(|device| device.id == id && device.is_muted) {
            pactl(&[&format!("set-{kind}-mute"), id, "0"])?;
        }
        Ok(())
    }

    /// Keeps the rest of the control center usable meanwhile.
    fn run_slowly(
        &self,
        object: Option<OwnedObjectPath>,
        action: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> io::Result<()> {
        let requests = self.own_requests.clone();
        thread::Builder::new()
            .name("connecting".into())
            .spawn(move || {
                let result = action();
                // Fails if Rillway is being stopped.
                let _ = requests.send(Request::Finished(
                    object,
                    result.map_err(|error| error.to_string()),
                ));
            })
            .map(drop)
    }
}

fn slow_connection() -> io::Result<Connection> {
    bus::connect(CONNECT_TIMEOUT).map_err(io::Error::other)
}

/// Leaves out devices that BlueZ only remembers from earlier.
fn keep_found(nearby: &mut Vec<bluetooth::Device>, found: &mut HashSet<OwnedObjectPath>) {
    let seen = nearby.iter().filter(|device| device.has_signal);
    found.extend(seen.map(|device| device.path.clone()));
    nearby.retain(|device| found.contains(&device.path));
}

/// A slider sends more values than can be set in time, of which only the last one matters.
fn skip_outdated(requests: Vec<Request>) -> Vec<Request> {
    let mut kept: Vec<Request> = Vec::with_capacity(requests.len());
    for request in requests {
        if let (
            Some(Request::SetVolume(old_direction, old_id, _)),
            Request::SetVolume(direction, id, _),
        ) = (kept.last(), &request)
            && (old_direction, old_id) == (direction, id)
        {
            kept.pop();
        }
        kept.push(request);
    }
    kept
}

fn kind(direction: Direction) -> &'static str {
    match direction {
        Direction::Output => "sink",
        Direction::Input => "source",
    }
}

fn audio_devices(list: &str, default: &str) -> Vec<AudioDevice> {
    let current = output("pactl", &[default]).unwrap_or_default();
    parse_devices(read_list(list).unwrap_or_default(), current.trim())
}

fn parse_devices(devices: Vec<PulseDevice>, current: &str) -> Vec<AudioDevice> {
    devices
        .into_iter()
        // Every output can also be recorded, which is no microphone.
        .filter(|device| {
            device.properties.get("device.class") != Some(&serde_json::json!("monitor"))
        })
        .map(|device| AudioDevice {
            is_default: device.name == current,
            id: device.name,
            description: device.description,
            percent: device
                .volume
                .values()
                .filter_map(Channel::percent)
                .max()
                .unwrap_or(0),
            is_muted: device.mute,
        })
        .collect()
}

fn is_night() -> Option<bool> {
    let read = |arguments: &[&str]| output("hyprctl", arguments).ok();
    let temperature = read(&["hyprsunset", "temperature"])?.trim().parse().ok()?;
    let is_neutral = read(&["hyprsunset", "identity", "get"])?.trim() == "true";
    Some(!is_neutral && (0..DAY_TEMPERATURE).contains(&temperature))
}

fn power(action: PowerAction) -> io::Result<()> {
    let run = |program, arguments: &[&str]| output(program, arguments).map(drop);
    match action {
        // Whichever lock screen is running reacts to this.
        PowerAction::Lock => run("loginctl", &["lock-session"]),
        PowerAction::LogOut => {
            // Ends the services of the session properly, if it was started that way.
            if run("uwsm", &["check", "is-active"]).is_ok() {
                run("uwsm", &["stop"])
            } else {
                let session = env::var("XDG_SESSION_ID").map_err(io::Error::other)?;
                run("loginctl", &["terminate-session", &session])
            }
        }
        PowerAction::Suspend => run("systemctl", &["suspend"]),
        PowerAction::Restart => run("systemctl", &["reboot"]),
        PowerAction::ShutDown => run("systemctl", &["poweroff"]),
    }
}

fn pactl(arguments: &[&str]) -> io::Result<()> {
    output("pactl", arguments).map(drop)
}

fn output(program: &str, arguments: &[&str]) -> io::Result<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn service() -> (Service, Receiver<Request>) {
        let (sender, requests) = mpsc::channel();
        let service = Service {
            connection: None,
            own_requests: sender,
            wants_scan: false,
            discover_until: None,
            found: HashSet::new(),
            discovery_failed: None,
            pairing: None,
            state: State::default(),
        };
        (service, requests)
    }

    #[test]
    fn questions_about_a_pairing_are_answered_or_cancelled() {
        let (mut service, _requests) = service();
        let device = bluetooth::tests::device("Pad", false).path;
        let question = Question {
            device: device.clone(),
            kind: pairing::Kind::Compare("123456".into()),
        };
        service.handle(Request::Ask(Some(question.clone())));
        assert_eq!(service.state.question, None, "nothing is being paired");

        let (_agent, answers) = Agent::new(device.clone(), |_| {});
        service.pairing = Some(Pairing {
            device: device.clone(),
            answers: Some(answers.clone()),
        });
        service.handle(Request::Ask(Some(question.clone())));
        assert_eq!(service.state.question.as_ref(), Some(&question));
        service.handle(Request::Answer(question.clone(), Answer::Same));
        assert_eq!((service.state.question.as_ref(), answers.len()), (None, 1));

        service.handle(Request::Pair(device.clone()));
        assert!(service.state.problem.is_some(), "one after the other");

        service.handle(Request::Ask(Some(question.clone())));
        service.handle(Request::CancelPairing);
        assert_eq!(service.state.question, None);
        service.handle(Request::Ask(Some(question)));
        assert_eq!(service.state.question, None, "already cancelled");
        let failure = Err("refused".to_owned());
        service.handle(Request::Finished(Some(device), failure.clone()));
        assert!(service.pairing.is_none());
        assert_eq!(service.state.problem, None, "the user did that");
        service.handle(Request::Finished(None, failure));
        assert_eq!(service.state.problem.as_deref(), Some("refused"));
    }

    #[test]
    fn found_devices_stay_after_the_search() {
        let mut found = HashSet::new();
        let old = bluetooth::tests::device("Old", false);
        let mut watch = bluetooth::tests::device("Watch", false);
        watch.has_signal = true;
        let mut nearby = vec![old.clone(), watch.clone()];
        keep_found(&mut nearby, &mut found);
        assert_eq!(nearby, [watch.clone()]);
        watch.has_signal = false;
        let mut nearby = vec![old, watch.clone()];
        keep_found(&mut nearby, &mut found);
        assert_eq!(nearby, [watch]);
    }

    #[test]
    fn audio_devices_leave_out_monitors() -> serde_json::Result<()> {
        let devices = serde_json::from_str(
            r#"[
            {"name": "a", "description": "Speakers", "mute": true,
             "volume": {"l": {"value_percent": "30%"}, "r": {"value_percent": "50%"}},
             "properties": {"device.class": "sound"}},
            {"name": "a.monitor", "description": "Monitor", "mute": false,
             "properties": {"device.class": "monitor"}},
            {"name": "b", "description": "Headset", "mute": false, "properties": {}}
            ]"#,
        )?;
        let devices = parse_devices(devices, "b");
        let found: Vec<_> = devices
            .iter()
            .map(|device| {
                (
                    device.id.as_str(),
                    device.percent,
                    device.is_muted,
                    device.is_default,
                )
            })
            .collect();
        assert_eq!(found, [("a", 50, true, false), ("b", 0, false, true)]);
        Ok(())
    }

    #[test]
    fn only_the_last_position_of_a_slider_is_used() {
        let volume = |percent| Request::SetVolume(Direction::Output, "a".into(), percent);
        let mute = Request::ToggleMute(Direction::Output, "a".into());
        let other = Request::SetVolume(Direction::Output, "b".into(), 5);
        assert_eq!(
            skip_outdated(vec![
                volume(1),
                volume(2),
                mute.clone(),
                volume(3),
                other.clone(),
                volume(4),
                volume(5),
            ]),
            [volume(2), mute, volume(3), other, volume(5)]
        );
    }
}
