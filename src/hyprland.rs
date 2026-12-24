use std::{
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

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct State {
    monitors: Vec<Monitor>,
    workspaces: Vec<Workspace>,
    window: Option<Window>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    id: i32,
    name: String,
    active_workspace: ActiveWorkspace,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct ActiveWorkspace {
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

/// What a bar shows about the focused window.
#[derive(Debug, PartialEq)]
pub(crate) struct FocusedWindow<'a> {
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

#[derive(Debug, PartialEq)]
pub(crate) struct Desktop {
    /// Counts from 1 on every monitor.
    pub(crate) number: i32,
    pub(crate) workspace: i32,
    pub(crate) active: bool,
    pub(crate) occupied: bool,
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
    pub(crate) fn focused_window(&self, monitor: &str) -> Option<FocusedWindow<'_>> {
        let window = self.window.as_ref()?;
        if window.monitor != self.monitor(monitor)?.id {
            return None;
        }
        // Some applications put line breaks into their titles.
        let name = [&window.title, &window.class]
            .into_iter()
            .find_map(|name| name.lines().map(str::trim).find(|line| !line.is_empty()))?;
        Some(FocusedWindow {
            name,
            class: &window.class,
            icon: window.icon.as_deref(),
        })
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
    let (Some(runtime), Some(instance)) = (
        env::var_os("XDG_RUNTIME_DIR"),
        env::var_os("HYPRLAND_INSTANCE_SIGNATURE"),
    ) else {
        return Ok(None);
    };
    let directory: PathBuf = [runtime.as_os_str(), "hypr".as_ref(), &instance]
        .iter()
        .collect();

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

fn read_state(directory: &Path, icons: &mut AppIcons) -> io::Result<State> {
    Ok(State {
        monitors: query(directory, "monitors")?,
        workspaces: query(directory, "workspaces")?,
        window: match query(directory, "activewindow")? {
            ActiveWindow::Focused(mut window) => {
                window.icon = icons.find(&window.class);
                Some(window)
            }
            ActiveWindow::None {} => None,
        },
    })
}

fn query<T: DeserializeOwned>(directory: &Path, subject: &str) -> io::Result<T> {
    Ok(serde_json::from_slice(&request(
        directory,
        &format!("j/{subject}"),
    )?)?)
}

fn switch_to(directory: &Path, workspace: i32) -> io::Result<()> {
    let command = format!("dispatch hl.dsp.focus({{ workspace = \"{workspace}\" }})");
    let reply = request(directory, &command)?;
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
mod tests {
    use std::{fs, os::unix::net::UnixListener};

    use super::*;

    const MONITORS: &str = r#"[
        {"id": 0, "name": "DP-3", "activeWorkspace": {"id": 1, "name": "1"}},
        {"id": 2, "name": "DP-5", "activeWorkspace": {"id": 13, "name": "13"}},
        {"id": 3, "name": "HDMI-A-3", "activeWorkspace": {"id": 38, "name": "38"}},
        {"id": 4, "name": "DP-9", "activeWorkspace": {"id": -1337, "name": "notes"}}
    ]"#;
    const WORKSPACES: &str = r#"[
        {"id": 1, "windows": 0}, {"id": 12, "windows": 2}, {"id": 20, "windows": 1}
    ]"#;
    const WINDOW: &str =
        r#"{"address": "0x55bb", "monitor": 2, "title": "notes\nmore", "class": "editor"}"#;

    fn state() -> State {
        State {
            monitors: serde_json::from_str(MONITORS).unwrap(),
            workspaces: serde_json::from_str(WORKSPACES).unwrap(),
            window: serde_json::from_str(WINDOW).unwrap(),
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

        switch_to(&directory, 12)?;
        assert!(switch_to(&directory, 99).is_err());
        fs::remove_dir_all(directory)
    }
}
