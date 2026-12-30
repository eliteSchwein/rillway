//! Lets `rillway <command>` control the running bar through a socket.

use std::{
    env, fs, io,
    io::{BufRead, BufReader, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{self, Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    share_picker,
    system::{self, Action},
};

pub(crate) const HELP: &str = "\
Usage: rillway [command]

Without a command, Rillway starts the bar. The commands control the running one:

  launcher | notifications | radio | calendar | system | control-center | desktops
  | activity | clipboard | emojis | wallpapers | games | tray | settings
                      [toggle | open | close]   a window on the focused monitor;
                                              launcher, emojis and games open next to the
                                              pointer
  close               close whichever window is open
  dnd                 [toggle | on | off | status]
  bars                [toggle | on | off | status]   on all monitors
  idle-inhibitor      [toggle | on | off | status]   keep the computer awake
  color-picker        pick a color from the screen and copy it
  volume              up [percent] | down [percent] | mute
  mic                 mute
  brightness          up [percent] | down [percent]
  media               toggle | next | previous
  wallpaper           <image> | random

These work without the bar:

  lock                lock the screen, and wait until it is unlocked
  share-picker        ask what to share; only for the desktop portal of Hyprland
  --preview           show the bar in a normal window
  --help              show this text";

/// How far a volume or brightness key goes without a number.
const DEFAULT_STEP: i32 = 5;
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);
/// Even the titles of very many windows are shorter.
const MAX_LENGTH: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum Window {
    Launcher,
    Notifications,
    Radio,
    Calendar,
    System,
    ControlCenter,
    Desktops,
    Activity,
    Clipboard,
    Emojis,
    Wallpapers,
    Games,
    Tray,
    Settings,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum Change {
    Toggle,
    On,
    Off,
}

impl Change {
    pub(crate) fn apply(self, current: bool) -> bool {
        match self {
            Self::Toggle => !current,
            Self::On => true,
            Self::Off => false,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum MediaKey {
    Toggle,
    Next,
    Previous,
}

/// What the panel has to do.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum PanelCommand {
    Window(Window, Change),
    CloseWindow,
    /// Only answers with the state for `None`.
    DoNotDisturb(Option<Change>),
    /// The same for the bars of all monitors.
    Bars(Option<Change>),
    /// The same for keeping the computer awake.
    IdleInhibitor(Option<Change>),
    PickColor,
    Media(MediaKey),
    /// Picks any other image for `None`.
    Wallpaper(Option<PathBuf>),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) enum Command {
    Panel(PanelCommand),
    System(Action),
    /// Asks what to share. The answer takes as long as the user needs, and is empty if they
    /// cancel.
    Share(share_picker::Request),
}

/// What to print, or what went wrong.
pub(crate) type Reply = Result<String, String>;

/// Something for the panel, together with where to send the reply.
pub(crate) enum Call {
    Command(PanelCommand, Sender<Reply>),
    Share(share_picker::Request, Sender<Reply>),
}

pub(crate) fn parse(arguments: &[String]) -> Result<Command, String> {
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let unknown = || {
        Err(format!(
            "unknown command {:?}; use --help",
            arguments.join(" ")
        ))
    };
    let window = |window, change: &[&str]| {
        let change = match change {
            [] | ["toggle"] => Change::Toggle,
            ["open"] => Change::On,
            ["close"] => Change::Off,
            _ => return unknown(),
        };
        Ok(Command::Panel(PanelCommand::Window(window, change)))
    };
    let step = |amount: &[&str], direction: i32| match amount {
        [] => Ok(DEFAULT_STEP * direction),
        [amount] => match amount.trim_end_matches('%').parse::<i32>() {
            Ok(amount @ 1..=100) => Ok(amount * direction),
            _ => Err(format!("{amount:?} is not a percentage from 1 to 100")),
        },
        _ => Err("too many arguments; use --help".into()),
    };
    Ok(match arguments.as_slice() {
        ["launcher", change @ ..] => window(Window::Launcher, change)?,
        ["notifications", change @ ..] => window(Window::Notifications, change)?,
        ["radio", change @ ..] => window(Window::Radio, change)?,
        ["calendar", change @ ..] => window(Window::Calendar, change)?,
        ["system", change @ ..] => window(Window::System, change)?,
        ["control-center", change @ ..] => window(Window::ControlCenter, change)?,
        ["desktops", change @ ..] => window(Window::Desktops, change)?,
        ["activity", change @ ..] => window(Window::Activity, change)?,
        ["clipboard", change @ ..] => window(Window::Clipboard, change)?,
        ["emojis", change @ ..] => window(Window::Emojis, change)?,
        ["wallpapers", change @ ..] => window(Window::Wallpapers, change)?,
        ["games", change @ ..] => window(Window::Games, change)?,
        ["tray", change @ ..] => window(Window::Tray, change)?,
        ["settings", change @ ..] => window(Window::Settings, change)?,
        ["wallpaper", "random"] => Command::Panel(PanelCommand::Wallpaper(None)),
        ["wallpaper", image] => {
            // The bar may run in another directory. Links stay, so that the picker, which lists
            // them, recognizes the image.
            let image = path::absolute(image)
                .and_then(|path| fs::metadata(&path).map(|_| path))
                .map_err(|error| format!("{image:?}: {error}"))?;
            Command::Panel(PanelCommand::Wallpaper(Some(image)))
        }
        ["close"] => Command::Panel(PanelCommand::CloseWindow),
        ["dnd"] | ["dnd", "toggle"] => {
            Command::Panel(PanelCommand::DoNotDisturb(Some(Change::Toggle)))
        }
        ["dnd", "on"] => Command::Panel(PanelCommand::DoNotDisturb(Some(Change::On))),
        ["dnd", "off"] => Command::Panel(PanelCommand::DoNotDisturb(Some(Change::Off))),
        ["dnd", "status"] => Command::Panel(PanelCommand::DoNotDisturb(None)),
        ["bars"] | ["bars", "toggle"] => Command::Panel(PanelCommand::Bars(Some(Change::Toggle))),
        ["bars", "on"] => Command::Panel(PanelCommand::Bars(Some(Change::On))),
        ["bars", "off"] => Command::Panel(PanelCommand::Bars(Some(Change::Off))),
        ["bars", "status"] => Command::Panel(PanelCommand::Bars(None)),
        ["idle-inhibitor"] | ["idle-inhibitor", "toggle"] => {
            Command::Panel(PanelCommand::IdleInhibitor(Some(Change::Toggle)))
        }
        ["idle-inhibitor", "on"] => Command::Panel(PanelCommand::IdleInhibitor(Some(Change::On))),
        ["idle-inhibitor", "off"] => Command::Panel(PanelCommand::IdleInhibitor(Some(Change::Off))),
        ["idle-inhibitor", "status"] => Command::Panel(PanelCommand::IdleInhibitor(None)),
        ["color-picker"] => Command::Panel(PanelCommand::PickColor),
        ["volume", "up", amount @ ..] => Command::System(Action::NudgeVolume(step(amount, 1)?)),
        ["volume", "down", amount @ ..] => Command::System(Action::NudgeVolume(step(amount, -1)?)),
        ["volume", "mute"] => Command::System(Action::ToggleMute),
        ["mic", "mute"] => Command::System(Action::ToggleMicrophone),
        ["brightness", "up", amount @ ..] => {
            Command::System(Action::NudgeBrightness(step(amount, 1)?))
        }
        ["brightness", "down", amount @ ..] => {
            Command::System(Action::NudgeBrightness(step(amount, -1)?))
        }
        ["media", "toggle"] => Command::Panel(PanelCommand::Media(MediaKey::Toggle)),
        ["media", "next"] => Command::Panel(PanelCommand::Media(MediaKey::Next)),
        ["media", "previous"] => Command::Panel(PanelCommand::Media(MediaKey::Previous)),
        _ => return unknown(),
    })
}

/// The directory is only accessible to the user. Every Wayland session has its own bar.
fn socket_path() -> io::Result<PathBuf> {
    let missing = |name| io::Error::other(format!("{name} is not set"));
    let directory = env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| missing("XDG_RUNTIME_DIR"))?;
    let display = env::var("WAYLAND_DISPLAY").map_err(|_| missing("WAYLAND_DISPLAY"))?;
    let name = format!("rillway-{}.sock", display.replace('/', "-"));
    Ok(PathBuf::from(directory).join(name))
}

/// Sends a command to the running bar and returns its answer.
pub(crate) fn send(command: Command) -> Reply {
    let request = || -> io::Result<Reply> {
        let mut socket = UnixStream::connect(socket_path()?)?;
        let is_question = matches!(command, Command::Share(_));
        socket.set_read_timeout((!is_question).then_some(REPLY_TIMEOUT))?;
        write_line(&mut socket, &command)?;
        read_line(&socket)
    };
    request().unwrap_or_else(|error| match error.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
            Err("the bar is not running".into())
        }
        _ => Err(format!("the bar did not answer: {error}")),
    })
}

fn write_line(mut socket: impl Write, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    socket.write_all(&line)
}

fn read_line<T: serde::de::DeserializeOwned>(socket: impl Read) -> io::Result<T> {
    let mut line = String::new();
    BufReader::new(socket.take(MAX_LENGTH)).read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}

/// Accepts commands on its own thread. Those for the system are carried out there, too, so
/// that slow programs do not block the panel.
pub(crate) fn start(
    call: impl Fn(Call) -> bool + Send + 'static,
    actions: Sender<Action>,
) -> io::Result<()> {
    let listener = listen(&socket_path()?)?;
    thread::Builder::new()
        .name("commands".into())
        .spawn(move || {
            for socket in listener.incoming() {
                let result = socket.and_then(|socket| {
                    socket.set_read_timeout(Some(REPLY_TIMEOUT))?;
                    socket.set_write_timeout(Some(REPLY_TIMEOUT))?;
                    let reply = match read_line(&socket)? {
                        Command::Panel(command) => ask_panel(&call, command),
                        Command::System(action) => {
                            let result = system::perform(action);
                            // Shows the new value right away. The bar may be shutting down.
                            let _ = actions.send(Action::Refresh);
                            result
                                .map(|()| String::new())
                                .map_err(|error| error.to_string())
                        }
                        Command::Share(request) => return ask_user(&call, request, socket),
                    };
                    write_line(&socket, &reply)
                });
                if let Err(error) = result {
                    eprintln!("rillway: could not handle a command: {error}");
                }
            }
        })?;
    Ok(())
}

/// Waits for the answer on another thread, because other commands have to work meanwhile.
fn ask_user(
    call: &impl Fn(Call) -> bool,
    request: share_picker::Request,
    socket: UnixStream,
) -> io::Result<()> {
    let (reply, answer) = mpsc::channel();
    if !call(Call::Share(request, reply)) {
        return write_line(&socket, &Reply::Err("the bar is shutting down".into()));
    }
    thread::Builder::new()
        .name("share question".into())
        .spawn(move || {
            let reply = answer.recv().unwrap_or_else(|_| Ok(String::new()));
            if let Err(error) = write_line(&socket, &reply) {
                eprintln!("rillway: could not say what to share: {error}");
            }
        })?;
    Ok(())
}

fn ask_panel(call: &impl Fn(Call) -> bool, command: PanelCommand) -> Reply {
    let (reply, answer) = mpsc::channel();
    if !call(Call::Command(command, reply)) {
        return Err("the bar is shutting down".into());
    }
    answer
        .recv_timeout(REPLY_TIMEOUT)
        .unwrap_or_else(|_| Err("the bar is busy".into()))
}

fn listen(path: &Path) -> io::Result<UnixListener> {
    match UnixListener::bind(path) {
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            if UnixStream::connect(path).is_ok() {
                return Err(io::Error::other("another bar already receives them"));
            }
            // Left behind by a bar that is no longer running.
            fs::remove_file(path)?;
            UnixListener::bind(path)
        }
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn read(command: &str) -> Result<Command, String> {
        parse(&command.split(' ').map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn commands_are_parsed() {
        let window = |window, change| Ok(Command::Panel(PanelCommand::Window(window, change)));
        assert_eq!(read("launcher"), window(Window::Launcher, Change::Toggle));
        assert_eq!(read("games"), window(Window::Games, Change::Toggle));
        assert_eq!(read("emojis"), window(Window::Emojis, Change::Toggle));
        assert_eq!(read("radio open"), window(Window::Radio, Change::On));
        assert_eq!(
            read("desktops close"),
            window(Window::Desktops, Change::Off)
        );
        assert_eq!(
            read("wallpaper random"),
            Ok(Command::Panel(PanelCommand::Wallpaper(None)))
        );
        assert_eq!(
            read("wallpaper /dev/./null"),
            Ok(Command::Panel(PanelCommand::Wallpaper(Some(
                "/dev/null".into()
            ))))
        );
        let bars = |change| Ok(Command::Panel(PanelCommand::Bars(change)));
        assert_eq!(read("bars"), bars(Some(Change::Toggle)));
        assert_eq!(read("bars off"), bars(Some(Change::Off)));
        assert_eq!(read("bars status"), bars(None));
        let inhibitor = |change| Ok(Command::Panel(PanelCommand::IdleInhibitor(change)));
        assert_eq!(read("idle-inhibitor"), inhibitor(Some(Change::Toggle)));
        assert_eq!(read("idle-inhibitor on"), inhibitor(Some(Change::On)));
        assert_eq!(read("idle-inhibitor status"), inhibitor(None));
        assert_eq!(
            read("color-picker"),
            Ok(Command::Panel(PanelCommand::PickColor))
        );
        let volume = |change| Ok(Command::System(Action::NudgeVolume(change)));
        assert_eq!(read("volume up"), volume(5));
        assert_eq!(read("volume down 3"), volume(-3));
        assert_eq!(read("volume up 10%"), volume(10));
        for wrong in [
            "",
            "launch",
            "launcher now",
            "volume",
            "volume up 0",
            "volume up 101",
            "volume up -5",
            "volume up 1 2",
            "dnd maybe",
            "bars open",
            "idle-inhibitor maybe",
            "color-picker open",
            "wallpaper",
            "wallpaper /does/not/exist.png",
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn messages_survive_the_socket() -> io::Result<()> {
        let (client, server) = UnixStream::pair()?;
        let command = Command::Panel(PanelCommand::DoNotDisturb(None));
        write_line(&client, &command)?;
        assert_eq!(read_line::<Command>(&server)?, command);
        let reply: Reply = Err("two\nlines".into());
        write_line(&server, &reply)?;
        assert_eq!(read_line::<Reply>(&client)?, reply);
        client.shutdown(std::net::Shutdown::Write)?;
        assert!(read_line::<Command>(&server).is_err());
        Ok(())
    }

    #[test]
    fn only_abandoned_sockets_are_replaced() -> io::Result<()> {
        let path = env::temp_dir().join(format!("rillway-ipc-{}.sock", std::process::id()));
        let first = listen(&path)?;
        assert!(listen(&path).is_err());
        drop(first);
        // Programs that other tests start keep a copy of the socket until they run.
        let deadline = Instant::now() + Duration::from_secs(5);
        while listen(&path).is_err() {
            assert!(Instant::now() < deadline, "the socket is still in use");
            thread::sleep(Duration::from_millis(5));
        }
        fs::remove_file(path)
    }
}
