//! Finds out which applications use a microphone, a camera or the picture of the screen.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

use serde::Deserialize;
use serde_json::Value;

const INTERVAL: Duration = Duration::from_secs(2);
const CAMERAS: &str = "/sys/class/video4linux";
/// These open cameras on behalf of the applications that are connected to them.
const MEDIA_SERVICES: [&str; 2] = ["pipewire", "wireplumber"];
/// Names of libraries, which say nothing about the application.
const LIBRARY_NAMES: [&str; 3] = ["WEBRTC VoiceEngine", "Chromium input", "pipewire"];

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum Kind {
    Microphone,
    Camera,
    Screen,
}

/// An application and what it uses.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct Usage {
    pub(crate) kind: Kind,
    pub(crate) application: String,
    /// Which microphone or camera it is. Empty if unknown.
    pub(crate) device: String,
}

#[derive(Deserialize)]
struct Object {
    id: u32,
    #[serde(rename = "type")]
    interface: String,
    #[serde(default)]
    info: Option<Info>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
struct Info {
    state: Option<String>,
    props: Option<HashMap<String, Value>>,
    output_node_id: Option<u32>,
    input_node_id: Option<u32>,
}

impl Info {
    fn text(&self, name: &str) -> Option<&str> {
        self.props.as_ref()?.get(name)?.as_str()
    }

    fn number(&self, name: &str) -> Option<u32> {
        // Some clients send numbers as text.
        match self.props.as_ref()?.get(name)? {
            Value::String(text) => text.parse().ok(),
            value => value.as_u64()?.try_into().ok(),
        }
    }
}

/// Publishes the usages whenever they change.
pub(crate) fn start(publish: impl Fn(Vec<Usage>) -> bool + Send + 'static) -> io::Result<()> {
    thread::Builder::new()
        .name("activity".into())
        .spawn(move || {
            let mut shown = Vec::new();
            let mut has_failed = false;
            loop {
                let mut usages = read_streams().unwrap_or_else(|error| {
                    if !has_failed {
                        eprintln!("rillway: could not ask PipeWire who is recording: {error}");
                    }
                    has_failed = true;
                    Vec::new()
                });
                usages.extend(read_cameras(Path::new(CAMERAS), Path::new("/proc")));
                let usages = combine(usages);
                if usages != shown {
                    if !publish(usages.clone()) {
                        return;
                    }
                    shown = usages;
                }
                thread::sleep(INTERVAL);
            }
        })?;
    Ok(())
}

/// Lists every application only once for each kind, no matter how many streams it has.
fn combine(mut usages: Vec<Usage>) -> Vec<Usage> {
    let mut known = HashSet::new();
    usages.sort();
    usages.retain(|usage| known.insert((usage.kind, usage.application.to_lowercase())));
    usages
}

fn read_streams() -> io::Result<Vec<Usage>> {
    let output = Command::new("pw-dump")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!("pw-dump: {}", output.status)));
    }
    Ok(find_streams(&serde_json::from_slice::<Vec<Object>>(
        &output.stdout,
    )?))
}

/// Follows the connections from sources to the applications that receive them.
fn find_streams(objects: &[Object]) -> Vec<Usage> {
    let of_type = |name: &'static str| {
        objects
            .iter()
            .filter(move |object| object.interface.ends_with(name))
            .filter_map(|object| Some((object.id, object.info.as_ref()?)))
    };
    let nodes: HashMap<u32, &Info> = of_type(":Node").collect();
    let clients: HashMap<u32, &Info> = of_type(":Client").collect();
    of_type(":Link")
        .filter_map(|(_, link)| {
            let source = nodes.get(&link.output_node_id?)?;
            let receiver = nodes.get(&link.input_node_id?)?;
            let kind = source_kind(source)?;
            // Parts of the audio system belong to a group. What they pass on is found at
            // the application that receives it from them.
            let is_application = receiver
                .text("media.class")
                .is_some_and(|class| matches!(class, "Stream/Input/Audio" | "Stream/Input/Video"))
                && receiver.text("node.link-group").is_none();
            if !is_application || receiver.state.as_deref() != Some("running") {
                return None;
            }
            let client = receiver
                .number("client.id")
                .and_then(|id| clients.get(&id).copied());
            let device = match kind {
                Kind::Screen => None,
                Kind::Microphone | Kind::Camera => source.text("node.description"),
            };
            Some(Usage {
                kind,
                application: application_name(receiver, client)?.to_owned(),
                device: device.unwrap_or_default().to_owned(),
            })
        })
        .collect()
}

/// Returns nothing for sources that are not private, such as the sound of the speakers.
fn source_kind(source: &Info) -> Option<Kind> {
    let class = source.text("media.class")?;
    if class.starts_with("Audio/Source") || class == "Audio/Duplex" {
        Some(Kind::Microphone)
    } else if !class.starts_with("Video/Source") {
        None
    } else if source.text("media.role") == Some("Camera") {
        Some(Kind::Camera)
    } else {
        // Comes from the desktop portal.
        Some(Kind::Screen)
    }
}

fn application_name<'a>(stream: &'a Info, client: Option<&'a Info>) -> Option<&'a str> {
    let of_client = |name| client.and_then(|client| client.text(name));
    [
        stream.text("application.name"),
        of_client("application.name"),
    ]
    .into_iter()
    .flatten()
    .find(|name| !LIBRARY_NAMES.contains(name))
    .or_else(|| of_client("application.process.binary"))
    .or_else(|| stream.text("node.name"))
}

/// Many applications open cameras themselves instead of asking PipeWire.
fn read_cameras(cameras: &Path, processes: &Path) -> Vec<Usage> {
    let cameras: HashMap<PathBuf, String> = entries(cameras)
        // Virtual ones only pass on what an application shows.
        .filter(|camera| {
            fs::canonicalize(camera).is_ok_and(|path| !path.starts_with("/sys/devices/virtual"))
        })
        .filter_map(|camera| {
            let name = fs::read_to_string(camera.join("name")).unwrap_or_default();
            Some((
                Path::new("/dev").join(camera.file_name()?),
                name.trim().to_owned(),
            ))
        })
        .collect();
    if cameras.is_empty() {
        return Vec::new();
    }
    entries(processes)
        .filter_map(|process| {
            // Fails for other users and for everything that is not a process.
            let device = entries(&process.join("fd"))
                .filter_map(|file| fs::read_link(file).ok())
                .find_map(|file| cameras.get(&file))?;
            let program = fs::read_link(process.join("exe")).ok()?;
            let program = program.file_name()?.to_str()?;
            // Added while a running program is updated.
            let program = program.trim_end_matches(" (deleted)");
            (!MEDIA_SERVICES.contains(&program)).then(|| Usage {
                kind: Kind::Camera,
                application: program.to_owned(),
                device: device.clone(),
            })
        })
        .collect()
}

fn entries(directory: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{env, os::unix::fs::symlink};

    use super::*;

    pub(crate) fn usage(kind: Kind, application: &str, device: &str) -> Usage {
        Usage {
            kind,
            application: application.into(),
            device: device.into(),
        }
    }

    #[test]
    fn streams_are_traced_to_applications() -> serde_json::Result<()> {
        let node = |id: u32, state: &str, props: Value| {
            serde_json::json!({"id": id, "type": "PipeWire:Interface:Node",
                "info": {"state": state, "props": props}})
        };
        let link = |from: u32, to: u32| {
            serde_json::json!({"id": from * 100 + to, "type": "PipeWire:Interface:Link",
                "info": {"output-node-id": from, "input-node-id": to, "state": "active"}})
        };
        let receiver = |id, state, class, name, client: Value| {
            node(
                id,
                state,
                serde_json::json!({"media.class": class, "application.name": name,
                    "node.name": "node", "client.id": client}),
            )
        };
        let (audio, video) = ("Stream/Input/Audio", "Stream/Input/Video");
        let objects = serde_json::json!([
            {"id": 0, "type": "PipeWire:Interface:Core", "info": {"props": {}}},
            {"id": 1, "type": "PipeWire:Interface:Metadata", "metadata": []},
            {"id": 2, "type": "PipeWire:Interface:Client", "info": {"props": {
                "application.name": "Chromium input", "application.process.binary": "steam",
                "application.process.id": 7}}},
            {"id": 3, "type": "PipeWire:Interface:Client",
                "info": {"props": {"application.name": "Firefox"}}},
            node(10, "running", serde_json::json!({"media.class": "Audio/Source",
                "node.description": "Desk microphone"})),
            node(11, "running", serde_json::json!({"media.class": "Audio/Sink"})),
            node(12, "running", serde_json::json!({"media.class": "Video/Source",
                "media.role": "Camera", "node.description": "Webcam"})),
            node(13, "running", serde_json::json!({"media.class": "Video/Source"})),
            receiver(20, "running", audio, Some("Discord"), Value::Null),
            receiver(21, "running", audio, Some("Chromium input"), "2".into()),
            receiver(22, "running", audio, Some("cava"), Value::Null),
            receiver(23, "idle", audio, Some("Paused"), Value::Null),
            receiver(24, "running", video, None, 3.into()),
            node(25, "running", serde_json::json!({"media.class": audio,
                "node.name": "filter", "node.link-group": "filter-1"})),
            receiver(26, "running", audio, Some("Unconnected"), Value::Null),
            link(10, 20), link(10, 20), link(10, 21), link(11, 22), link(10, 23),
            link(12, 24), link(13, 24), link(10, 25), link(99, 20)
        ]);
        let usages = combine(find_streams(&serde_json::from_value::<Vec<Object>>(
            objects,
        )?));
        assert_eq!(
            usages,
            [
                usage(Kind::Microphone, "Discord", "Desk microphone"),
                usage(Kind::Microphone, "steam", "Desk microphone"),
                usage(Kind::Camera, "Firefox", "Webcam"),
                usage(Kind::Screen, "Firefox", ""),
            ]
        );
        Ok(())
    }

    #[test]
    fn applications_are_listed_once_for_each_kind() {
        let usages = combine(vec![
            usage(Kind::Camera, "firefox", "Webcam"),
            usage(Kind::Camera, "Firefox", "Webcam"),
            usage(Kind::Microphone, "Firefox", "Microphone"),
        ]);
        assert_eq!(usages.len(), 2);
        assert_eq!(usages[0].kind, Kind::Microphone);
    }

    #[test]
    fn open_cameras_are_found() -> io::Result<()> {
        let root = env::temp_dir().join(format!("rillway-cameras-{}", std::process::id()));
        let (cameras, processes) = (root.join("cameras"), root.join("proc"));
        fs::create_dir_all(cameras.join("video7"))?;
        fs::write(cameras.join("video7/name"), "Webcam\n")?;
        for (process, program, file) in [
            ("1", "/usr/bin/browser", "/dev/video7"),
            ("2", "/usr/bin/wireplumber", "/dev/video7"),
            ("3", "/usr/bin/editor", "/dev/null"),
            ("4", "/usr/bin/player (deleted)", "/dev/video7"),
        ] {
            let process = processes.join(process);
            fs::create_dir_all(process.join("fd"))?;
            symlink(program, process.join("exe"))?;
            symlink(file, process.join("fd/3"))?;
        }
        fs::create_dir_all(processes.join("sys"))?;
        assert_eq!(
            combine(read_cameras(&cameras, &processes)),
            [
                usage(Kind::Camera, "browser", "Webcam"),
                usage(Kind::Camera, "player", "Webcam"),
            ]
        );
        assert_eq!(read_cameras(&root.join("missing"), &processes), []);
        fs::remove_dir_all(root)
    }
}
