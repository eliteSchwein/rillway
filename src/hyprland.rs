use std::{
    cmp::Reverse,
    env,
    io::{self, BufRead, BufReader, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
    time::Duration,
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::apps::AppIcons;

/// Every monitor owns a block of this many workspaces: 1 to 10, 11 to 20, and so on.
const DESKTOPS_PER_MONITOR: i32 = 10;
/// These are always shown; the others only while they are in use.
const PERMANENT_DESKTOPS: i32 = 5;
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

// Read the rule already loaded by the config. Requiring the module here could register its rules.
const PRIVACY_RULE: &str = r#"
    local rules = package.loaded["configs.rules"]
    local privacy = type(rules) == "table" and rules.screensharePrivacy or nil
"#;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct DisplayEffects {
    pub(crate) screen_share_privacy: Option<bool>,
    pub(crate) blur: Option<bool>,
}

pub(crate) fn display_effects() -> DisplayEffects {
    let Ok(directory) = running() else {
        return DisplayEffects::default();
    };
    let expression = format!(
        r#"repl (function()
            {PRIVACY_RULE}
            local blur = hl.get_config("decoration.blur.enabled")
            return tostring(privacy and privacy:is_enabled()) .. " " .. tostring(blur)
        end)()"#,
    );
    request(&directory, &expression).map_or_else(
        |_| DisplayEffects::default(),
        |reply| parse_display_effects(&String::from_utf8_lossy(&reply)),
    )
}

fn parse_display_effects(reply: &str) -> DisplayEffects {
    let mut values = reply.split_whitespace();
    let (Some(privacy), Some(blur), None) = (values.next(), values.next(), values.next()) else {
        return DisplayEffects::default();
    };
    DisplayEffects {
        screen_share_privacy: privacy.parse().ok(),
        blur: blur.parse().ok(),
    }
}

pub(crate) fn toggle_screen_share_privacy() -> io::Result<()> {
    evaluate(&format!(
        r#"{PRIVACY_RULE}
        assert(privacy, "the screen-share privacy rule is unavailable")
        privacy:set_enabled(not privacy:is_enabled())"#
    ))
}

pub(crate) fn toggle_blur() -> io::Result<()> {
    evaluate(
        r#"local blur = hl.get_config("decoration.blur.enabled")
        assert(type(blur) == "boolean", "the background blur setting is unavailable")
        hl.config({ decoration = { blur = { enabled = not blur } } })"#,
    )
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    monitors: Vec<Monitor>,
    workspaces: Vec<Workspace>,
    window: Option<Window>,
    clients: Vec<Client>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    id: i32,
    name: String,
    x: f32,
    y: f32,
    /// In physical pixels and before it is rotated, unlike the position.
    width: f32,
    height: f32,
    scale: f32,
    transform: i32,
    active_workspace: WorkspaceId,
    #[serde(default)]
    focused: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct WorkspaceId {
    id: i32,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Workspace {
    id: i32,
    windows: u32,
}

/// The window with the keyboard focus.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Window {
    address: String,
    monitor: i32,
    title: String,
    class: String,
    #[serde(skip)]
    icon: Option<PathBuf>,
}

/// Any open window.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Client {
    address: String,
    class: String,
    workspace: WorkspaceId,
    at: (f32, f32),
    size: (f32, f32),
    /// Whether it is behind another window of its group.
    hidden: bool,
    /// Zero for the window that had the focus last.
    #[serde(rename = "focusHistoryID")]
    focus_order: i32,
    #[serde(skip)]
    icon: Option<PathBuf>,
}

/// What a bar shows about the focused window.
#[derive(Debug, PartialEq)]
pub(crate) struct WindowInfo<'a> {
    pub(crate) name: &'a str,
    pub(crate) class: &'a str,
    pub(crate) icon: Option<&'a Path>,
}

/// Hyprland answers with an empty object when no window has the focus.
#[derive(Deserialize)]
#[serde(untagged)]
enum ActiveWindow {
    Focused(Window),
    None {},
}

/// Where the pointer is, in logical pixels across all monitors.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub(crate) struct PointerPosition {
    x: f32,
    y: f32,
}

/// A window and its place on the monitor in logical pixels.
#[derive(Debug, PartialEq)]
pub(crate) struct PlacedWindow<'a> {
    pub(crate) address: &'a str,
    pub(crate) class: &'a str,
    pub(crate) icon: Option<&'a Path>,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Desktop {
    /// Counts from 1 on every monitor.
    pub(crate) number: i32,
    pub(crate) workspace: i32,
    pub(crate) active: bool,
    pub(crate) occupied: bool,
}

impl Desktop {
    /// The workspace of another desktop on the same monitor.
    pub(crate) fn sibling(&self, number: i32) -> i32 {
        self.workspace - self.number + number
    }
}

impl State {
    fn monitor(&self, name: &str) -> Option<&Monitor> {
        self.monitors.iter().find(|monitor| monitor.name == name)
    }

    pub(crate) fn desktops(&self, monitor: &str) -> Vec<Desktop> {
        // Named workspaces have negative numbers and do not belong to a block.
        let Some(active) = self
            .monitor(monitor)
            .map(|monitor| monitor.active_workspace.id)
            .filter(|&id| id > 0)
        else {
            return Vec::new();
        };
        let first = (active - 1) / DESKTOPS_PER_MONITOR * DESKTOPS_PER_MONITOR;
        (1..=DESKTOPS_PER_MONITOR)
            .map(|number| {
                let workspace = first + number;
                Desktop {
                    number,
                    workspace,
                    active: workspace == active,
                    occupied: self
                        .workspaces
                        .iter()
                        .any(|other| other.id == workspace && other.windows > 0),
                }
            })
            .filter(|desktop| {
                desktop.number <= PERMANENT_DESKTOPS || desktop.active || desktop.occupied
            })
            .collect()
    }

    /// The focused window if it is on this monitor and has a name.
    pub(crate) fn focused_window(&self, monitor: &str) -> Option<WindowInfo<'_>> {
        let window = self.window.as_ref()?;
        if window.monitor != self.monitor(monitor)?.id {
            return None;
        }
        // Some applications put line breaks into their titles.
        let name = [&window.title, &window.class]
            .into_iter()
            .find_map(|name| name.lines().map(str::trim).find(|line| !line.is_empty()))?;
        Some(WindowInfo {
            name,
            class: &window.class,
            icon: window.icon.as_deref(),
        })
    }

    /// The names of all monitors from left to right, which is also the order of their workspaces.
    pub(crate) fn monitor_names(&self) -> Vec<&str> {
        let mut monitors: Vec<&Monitor> = self.monitors.iter().collect();
        monitors.sort_by(|a, b| a.x.total_cmp(&b.x));
        monitors
            .into_iter()
            .map(|monitor| monitor.name.as_str())
            .collect()
    }

    /// The monitor with the keyboard focus.
    pub(crate) fn focused_monitor(&self) -> Option<&str> {
        let monitor = self.monitors.iter().find(|monitor| monitor.focused)?;
        Some(&monitor.name)
    }

    /// In logical pixels.
    pub(crate) fn monitor_size(&self, monitor: &str) -> Option<(f32, f32)> {
        let monitor = self.monitor(monitor)?;
        let (width, height) = (
            monitor.width / monitor.scale,
            monitor.height / monitor.scale,
        );
        // Odd transforms are the ones that turn it by a quarter.
        let size = if monitor.transform % 2 == 0 {
            (width, height)
        } else {
            (height, width)
        };
        (size.0 > 0.0 && size.1 > 0.0).then_some(size)
    }

    /// The monitor at a position, and the position on it.
    pub(crate) fn locate(&self, position: PointerPosition) -> Option<(&str, (f32, f32))> {
        self.monitors.iter().find_map(|monitor| {
            let (width, height) = self.monitor_size(&monitor.name)?;
            let (x, y) = (position.x - monitor.x, position.y - monitor.y);
            ((0.0..width).contains(&x) && (0.0..height).contains(&y))
                .then_some((monitor.name.as_str(), (x, y)))
        })
    }

    /// The windows of a workspace, the last used one at the end.
    pub(crate) fn windows_on(&self, monitor: &str, workspace: i32) -> Vec<PlacedWindow<'_>> {
        let Some(monitor) = self.monitor(monitor) else {
            return Vec::new();
        };
        let mut clients: Vec<&Client> = self
            .clients
            .iter()
            .filter(|client| client.workspace.id == workspace && !client.hidden)
            .collect();
        clients.sort_by_key(|client| Reverse(client.focus_order));
        clients
            .into_iter()
            .map(|client| PlacedWindow {
                address: &client.address,
                class: &client.class,
                icon: client.icon.as_deref(),
                x: client.at.0 - monitor.x,
                y: client.at.1 - monitor.y,
                width: client.size.0,
                height: client.size.1,
            })
            .collect()
    }

    pub(crate) fn is_active(&self, workspace: i32) -> bool {
        self.monitors
            .iter()
            .any(|monitor| monitor.active_workspace.id == workspace)
    }

    pub(crate) fn active_workspace(&self, monitor: &str) -> Option<i32> {
        Some(self.monitor(monitor)?.active_workspace.id)
    }

    /// Counts from 1 on every monitor.
    pub(crate) fn desktop_number(workspace: i32) -> i32 {
        (workspace - 1).rem_euclid(DESKTOPS_PER_MONITOR) + 1
    }

    /// Whether an event such as `workspacev2>>3,3` can change the state.
    fn is_affected_by(&self, event: &str) -> bool {
        let (name, data) = event.split_once(">>").unwrap_or((event, ""));
        match name.trim_end_matches("v2") {
            // Terminals can change their titles many times a second.
            "windowtitle" => self.window.as_ref().is_some_and(|window| {
                let address = data.split(',').next().unwrap_or_default();
                window.address.trim_start_matches("0x") == address
            }),
            "workspace" | "focusedmon" | "activewindow" | "openwindow" | "closewindow"
            | "movewindow" | "createworkspace" | "destroyworkspace" | "moveworkspace"
            | "monitoradded" | "monitorremoved" | "configreloaded" => true,
            _ => false,
        }
    }
}

/// Publishes the state on every change until `publish` returns false. The returned sender
/// switches to the workspaces it receives. Returns `None` outside of Hyprland.
pub(crate) fn start(
    publish: impl FnMut(State) -> bool + Send + 'static,
) -> io::Result<Option<Sender<i32>>> {
    let Some(directory) = socket_directory() else {
        return Ok(None);
    };

    let (sender, workspaces) = mpsc::channel();
    let commands = directory.clone();
    thread::Builder::new()
        .name("desktops".into())
        .spawn(move || {
            for workspace in workspaces {
                if let Err(error) = switch_to(&commands, workspace) {
                    eprintln!("rillway: could not switch to workspace {workspace}: {error}");
                }
            }
        })?;
    thread::Builder::new()
        .name("hyprland".into())
        .spawn(move || {
            if let Err(error) = watch(&directory, publish) {
                eprintln!("rillway: the desktop switcher has stopped: {error}");
            }
        })?;
    Ok(Some(sender))
}

fn watch(directory: &Path, mut publish: impl FnMut(State) -> bool) -> io::Result<()> {
    // Connected first so that no change after the first reading is missed.
    let mut events = BufReader::new(UnixStream::connect(directory.join(".socket2.sock"))?);
    let mut icons = AppIcons::new();
    let mut state = State::default();
    let mut is_outdated = true;
    let mut event = Vec::new();
    loop {
        // One action causes several events, which usually arrive together.
        if is_outdated && !events.buffer().contains(&b'\n') {
            is_outdated = false;
            match read_state(directory, &mut icons) {
                Ok(new) if new != state => {
                    if !publish(new.clone()) {
                        return Ok(());
                    }
                    state = new;
                }
                Ok(_) => {}
                Err(error) => eprintln!("rillway: could not read the desktops: {error}"),
            }
        }
        event.clear();
        if events.read_until(b'\n', &mut event)? == 0 {
            return Ok(());
        }
        is_outdated |= state.is_affected_by(String::from_utf8_lossy(&event).trim_end());
    }
}

/// Reads the state once. Returns `None` if Hyprland is not running.
pub(crate) fn read() -> Option<State> {
    read_state(&socket_directory()?, &mut AppIcons::new())
        .inspect_err(|error| eprintln!("rillway: could not read the desktops: {error}"))
        .ok()
}

fn read_state(directory: &Path, icons: &mut AppIcons) -> io::Result<State> {
    let mut clients: Vec<Client> = query(directory, "clients")?;
    for client in &mut clients {
        client.icon = icons.find(&client.class);
    }
    let window = match query(directory, "activewindow")? {
        ActiveWindow::Focused(mut window) => {
            window.icon = icons.find(&window.class);
            Some(window)
        }
        ActiveWindow::None {} => None,
    };
    icons.retain(|class| clients.iter().any(|client| client.class == class));
    Ok(State {
        monitors: query(directory, "monitors")?,
        workspaces: query(directory, "workspaces")?,
        window,
        clients,
    })
}

/// Returns `None` if Hyprland is not running.
fn socket_directory() -> Option<PathBuf> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")?;
    let instance = env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(
        [runtime.as_os_str(), "hypr".as_ref(), &instance]
            .iter()
            .collect(),
    )
}

#[derive(Deserialize)]
struct Privacy {
    no_screen_share: bool,
}

/// Whether the user's rules allow pictures of a window. Hyprland would otherwise deliver a
/// black one with an error message. Asked every time because no event reports a change.
pub(crate) fn may_capture(window: &str) -> bool {
    socket_directory().is_some_and(|directory| is_shareable(&directory, window))
}

/// Windows count as private if Hyprland gives no clear answer.
fn is_shareable(directory: &Path, window: &str) -> bool {
    query::<Privacy>(
        directory,
        &format!("getprop address:{window} no_screen_share"),
    )
    .is_ok_and(|privacy| !privacy.no_screen_share)
}

fn query<T: DeserializeOwned>(directory: &Path, subject: &str) -> io::Result<T> {
    Ok(serde_json::from_slice(&request(
        directory,
        &format!("j/{subject}"),
    )?)?)
}

/// The class of the window with the keyboard. Windows of the shell do not count.
pub(crate) fn focused_class() -> Option<String> {
    match query(&socket_directory()?, "activewindow").ok()? {
        ActiveWindow::Focused(window) => Some(window.class),
        ActiveWindow::None {} => None,
    }
}

/// Asks once for something in JSON.
pub(crate) fn ask<T: DeserializeOwned>(subject: &str) -> io::Result<T> {
    query(&running()?, subject)
}

/// Asked every time because no event reports that the pointer has moved.
pub(crate) fn pointer_position() -> io::Result<PointerPosition> {
    ask("cursorpos")
}

/// Runs Lua code. What it changes in the configuration only lasts until the next `reload`.
pub(crate) fn evaluate(code: &str) -> io::Result<()> {
    command(&running()?, &format!("eval {code}"))
}

pub(crate) fn reload() -> io::Result<()> {
    command(&running()?, "reload")
}

/// The mistakes in the configuration, as of the last time it was loaded.
pub(crate) fn config_errors() -> io::Result<Vec<String>> {
    ask("configerrors")
}

pub(crate) fn is_running() -> bool {
    socket_directory().is_some()
}

fn running() -> io::Result<PathBuf> {
    socket_directory()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Hyprland is not running"))
}

fn switch_to(directory: &Path, workspace: i32) -> io::Result<()> {
    command(
        directory,
        &format!("dispatch hl.dsp.focus({{ workspace = \"{workspace}\" }})"),
    )
}

fn command(directory: &Path, command: &str) -> io::Result<()> {
    let reply = request(directory, command)?;
    match String::from_utf8_lossy(&reply).trim() {
        "ok" => Ok(()),
        error => Err(io::Error::other(error.to_owned())),
    }
}

fn request(directory: &Path, command: &str) -> io::Result<Vec<u8>> {
    let mut socket = UnixStream::connect(directory.join(".socket.sock"))?;
    socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
    socket.write_all(command.as_bytes())?;
    socket.shutdown(Shutdown::Write)?;
    let mut reply = Vec::new();
    socket.read_to_end(&mut reply)?;
    Ok(reply)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{fs, os::unix::net::UnixListener};

    use super::*;

    #[test]
    fn display_effects_distinguish_off_from_unavailable() {
        assert_eq!(
            parse_display_effects("true false\n"),
            DisplayEffects {
                screen_share_privacy: Some(true),
                blur: Some(false)
            }
        );
        assert_eq!(
            parse_display_effects("nil true"),
            DisplayEffects {
                screen_share_privacy: None,
                blur: Some(true)
            }
        );
        assert_eq!(
            parse_display_effects("Lua error: unavailable"),
            DisplayEffects::default()
        );
    }

    const MONITORS: &str = r#"[
        {"id": 0, "x": 0, "y": 0, "width": 3840, "height": 2160, "scale": 1.0, "transform": 0, "name": "DP-3", "activeWorkspace": {"id": 1, "name": "1"}},
        {"id": 2, "x": 3840, "y": 0, "width": 3840, "height": 2160, "scale": 1.0, "transform": 0, "name": "DP-5", "activeWorkspace": {"id": 13, "name": "13"}},
        {"id": 3, "x": 7680, "y": 0, "width": 3840, "height": 2160, "scale": 2.0, "transform": 1, "name": "HDMI-A-3", "activeWorkspace": {"id": 38, "name": "38"}},
        {"id": 4, "x": 9000, "y": 0, "width": 3840, "height": 2160, "scale": 1.0, "transform": 0, "name": "DP-9", "activeWorkspace": {"id": -1337, "name": "notes"}}
    ]"#;
    const WORKSPACES: &str = r#"[
        {"id": 1, "windows": 0}, {"id": 12, "windows": 2}, {"id": 20, "windows": 1}
    ]"#;
    const WINDOW: &str =
        r#"{"address": "0x55bb", "monitor": 2, "title": "notes\nmore", "class": "editor"}"#;

    const CLIENTS: &str = r#"[
        {"address": "0x1", "class": "a", "workspace": {"id": 12}, "focusHistoryID": 4,
         "at": [3840, 0], "size": [1920, 2160], "hidden": false},
        {"address": "0x2", "class": "b", "workspace": {"id": 12}, "focusHistoryID": 1,
         "at": [5760, 80], "size": [1920, 2080], "hidden": false},
        {"address": "0x3", "class": "b", "workspace": {"id": 12}, "focusHistoryID": 2,
         "at": [5760, 80], "size": [1920, 2080], "hidden": true},
        {"address": "0x55bb", "class": "editor", "workspace": {"id": 13}, "focusHistoryID": 0,
         "at": [3840, 0], "size": [3840, 2160], "hidden": false}
    ]"#;

    pub(crate) fn state() -> State {
        State {
            monitors: serde_json::from_str(MONITORS).unwrap(),
            workspaces: serde_json::from_str(WORKSPACES).unwrap(),
            window: serde_json::from_str(WINDOW).unwrap(),
            clients: serde_json::from_str(CLIENTS).unwrap(),
        }
    }

    #[test]
    fn monitors_show_five_desktops_and_others_in_use() {
        let state = state();
        let numbers = |monitor| -> Vec<i32> {
            let desktops = state.desktops(monitor);
            desktops.iter().map(|desktop| desktop.number).collect()
        };
        assert_eq!(numbers("DP-3"), [1, 2, 3, 4, 5]);
        // Occupied, and active without windows.
        assert_eq!(numbers("DP-5"), [1, 2, 3, 4, 5, 10]);
        assert_eq!(numbers("HDMI-A-3"), [1, 2, 3, 4, 5, 8]);
        assert!(numbers("DP-9").is_empty());
        assert!(numbers("unknown").is_empty());

        let desktops = state.desktops("DP-5");
        assert_eq!(
            desktops[1],
            Desktop {
                number: 2,
                workspace: 12,
                active: false,
                occupied: true
            }
        );
        assert!(desktops[2].active && !desktops[2].occupied);
    }

    #[test]
    fn focused_window_is_only_shown_on_its_monitor() {
        let mut state = state();
        let name = |state: &State| {
            let window = state.focused_window("DP-5");
            window.map(|window| window.name.to_owned())
        };
        assert_eq!(name(&state).as_deref(), Some("notes"));
        assert_eq!(state.focused_window("DP-3"), None);

        if let Some(window) = &mut state.window {
            window.title.clear();
        }
        assert_eq!(name(&state).as_deref(), Some("editor"));
        state.window = None;
        assert_eq!(state.focused_window("DP-5"), None);
    }

    #[test]
    fn windows_are_placed_on_their_monitor() {
        let state = state();
        let addresses: Vec<_> = state
            .windows_on("DP-5", 12)
            .iter()
            .map(|window| window.address)
            .collect();
        assert_eq!(addresses, ["0x1", "0x2"]);
        let top = &state.windows_on("DP-5", 12)[1];
        assert_eq!(
            (top.x, top.y, top.width, top.height),
            (1920.0, 80.0, 1920.0, 2080.0)
        );
        assert!(state.windows_on("DP-5", 11).is_empty());
        assert!(state.is_active(13) && !state.is_active(12));
        assert_eq!([1, 10, 11, 25].map(State::desktop_number), [1, 10, 1, 5]);

        assert_eq!(state.monitor_size("DP-5"), Some((3840.0, 2160.0)));
        // Scaled and rotated.
        assert_eq!(state.monitor_size("HDMI-A-3"), Some((1080.0, 1920.0)));
    }

    #[test]
    fn pointer_is_located_on_its_monitor() -> serde_json::Result<()> {
        let state = state();
        let position: PointerPosition = serde_json::from_str(r#"{"x": 4477, "y": 479}"#)?;
        assert_eq!(state.locate(position), Some(("DP-5", (637.0, 479.0))));
        let locate = |x, y| state.locate(PointerPosition { x, y });
        assert_eq!(locate(3839.0, 0.0), Some(("DP-3", (3839.0, 0.0))));
        // Scaled and rotated.
        assert_eq!(locate(7700.0, 1900.0), Some(("HDMI-A-3", (20.0, 1900.0))));
        assert_eq!(locate(8800.0, 100.0), None);
        assert_eq!(locate(-1.0, 100.0), None);
        Ok(())
    }

    #[test]
    fn only_titles_of_the_focused_window_matter() {
        let state = state();
        assert!(state.is_affected_by("workspacev2>>3,3"));
        assert!(state.is_affected_by("windowtitlev2>>55bb,new title"));
        assert!(!state.is_affected_by("windowtitlev2>>55cc,new title"));
        assert!(!state.is_affected_by("openlayer>>rillway"));
    }

    #[test]
    fn watches_and_switches_over_the_sockets() -> io::Result<()> {
        let directory = env::temp_dir().join(format!("rillway-test-{}", std::process::id()));
        fs::create_dir_all(&directory)?;
        let events = UnixListener::bind(directory.join(".socket2.sock"))?;
        let requests = UnixListener::bind(directory.join(".socket.sock"))?;
        thread::spawn(move || {
            for connection in requests.incoming() {
                let mut connection = connection?;
                let mut command = String::new();
                connection.read_to_string(&mut command)?;
                let reply = match command.as_str() {
                    "j/monitors" => MONITORS,
                    "j/workspaces" => WORKSPACES,
                    "j/activewindow" => "{}",
                    "j/clients" => CLIENTS,
                    "j/getprop address:0x1 no_screen_share" => r#"{"no_screen_share": false}"#,
                    "j/getprop address:0x2 no_screen_share" => r#"{"no_screen_share": true}"#,
                    "dispatch hl.dsp.focus({ workspace = \"12\" })" => "ok",
                    _ => "unknown request",
                };
                connection.write_all(reply.as_bytes())?;
            }
            io::Result::Ok(())
        });

        let (sender, states) = mpsc::channel();
        let watched = directory.clone();
        let watcher = thread::spawn(move || watch(&watched, |state| sender.send(state).is_ok()));
        let (mut connection, _) = events.accept()?;
        let first = states
            .recv_timeout(REPLY_TIMEOUT)
            .map_err(io::Error::other)?;
        assert_eq!(first.monitors.len(), 4);
        assert_eq!(first.window, None);
        // Nothing changed, so nothing is published.
        connection.write_all(b"workspacev2>>1,1\n")?;
        drop(connection);
        watcher.join().expect("the watcher panicked")?;
        assert_eq!(states.try_iter().count(), 0);

        let shareable = ["0x1", "0x2", "0x3"].map(|window| is_shareable(&directory, window));
        assert_eq!(shareable, [true, false, false]);

        switch_to(&directory, 12)?;
        assert!(switch_to(&directory, 99).is_err());
        fs::remove_dir_all(directory)
    }
}
