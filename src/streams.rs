//! Reads and changes the volume of single applications through `pactl`.

use std::{
    collections::HashMap,
    fs, io,
    process::{Command, Stdio},
};

use serde::{Deserialize, de::DeserializeOwned};

/// More parents than this are not worth following.
const MAX_ANCESTORS: usize = 32;

/// What one process is playing.
#[derive(Debug, PartialEq)]
pub(crate) struct Stream {
    index: u32,
    process: u32,
    percent: i32,
    muted: bool,
}

/// The volume of an application, which can have several streams.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Volume {
    streams: Vec<u32>,
    pub(crate) percent: i32,
    pub(crate) muted: bool,
}

#[derive(Deserialize)]
struct SinkInput {
    index: u32,
    /// A number, except for streams without a client.
    client: serde_json::Value,
    mute: bool,
    /// By channel. Streams without a volume have none.
    #[serde(default)]
    volume: HashMap<String, Channel>,
}

#[derive(Deserialize)]
pub(crate) struct Channel {
    value_percent: String,
}

impl Channel {
    pub(crate) fn percent(&self) -> Option<i32> {
        self.value_percent.trim_end_matches('%').parse().ok()
    }
}

#[derive(Deserialize)]
struct Client {
    index: u32,
    #[serde(default)]
    properties: HashMap<String, serde_json::Value>,
}

/// Returns nothing if the audio service is unavailable.
pub(crate) fn list() -> Vec<Stream> {
    let read = || Some(combine(read_list("sink-inputs")?, &read_list("clients")?));
    read().unwrap_or_default()
}

/// Asks `pactl` for everything of a kind, such as `sinks`.
pub(crate) fn read_list<T: DeserializeOwned>(kind: &str) -> Option<Vec<T>> {
    let output = Command::new("pactl")
        .args(["--format=json", "list", kind])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    serde_json::from_slice(&output.stdout).ok()
}

/// Only the clients always name their process.
fn combine(inputs: Vec<SinkInput>, clients: &[Client]) -> Vec<Stream> {
    inputs
        .into_iter()
        .filter_map(|input| {
            // Some versions send numbers as text.
            let number = |value: &serde_json::Value| match value {
                serde_json::Value::String(text) => text.parse().ok(),
                value => u32::try_from(value.as_u64()?).ok(),
            };
            let client = number(&input.client)?;
            let client = clients.iter().find(|other| other.index == client)?;
            let percent = input.volume.values().filter_map(Channel::percent).max()?;
            Some(Stream {
                index: input.index,
                process: number(client.properties.get("application.process.id")?)?,
                percent,
                muted: input.mute,
            })
        })
        .collect()
}

/// Returns the volume of the application with the process `player`. Browsers play sound in a
/// child process. `players` contains the processes of all players, because one may have
/// started another.
pub(crate) fn volume_of(player: u32, players: &[u32], streams: &[Stream]) -> Option<Volume> {
    find_volume(player, players, streams, parent)
}

fn find_volume(
    player: u32,
    players: &[u32],
    streams: &[Stream],
    parent: impl Fn(u32) -> Option<u32>,
) -> Option<Volume> {
    let own: Vec<&Stream> = streams
        .iter()
        .filter(|stream| find_player(stream.process, players, &parent) == Some(player))
        .collect();
    Some(Volume {
        streams: own.iter().map(|stream| stream.index).collect(),
        percent: own.iter().map(|stream| stream.percent).max()?,
        muted: own.iter().all(|stream| stream.muted),
    })
}

/// Returns which of `players` a process belongs to.
pub(crate) fn player_of(process: u32, players: &[u32]) -> Option<u32> {
    find_player(process, players, parent)
}

fn find_player(process: u32, players: &[u32], parent: impl Fn(u32) -> Option<u32>) -> Option<u32> {
    std::iter::successors(Some(process), |process| parent(*process))
        .take(MAX_ANCESTORS)
        .find(|process| players.contains(process))
}

fn parent(process: u32) -> Option<u32> {
    let status = fs::read_to_string(format!("/proc/{process}/stat")).ok()?;
    // The name in parentheses may contain anything. The state and the parent follow it.
    let (_, fields) = status.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

impl Volume {
    /// Also makes it audible again.
    pub(crate) fn set(&self, percent: i32) -> io::Result<()> {
        let percent = format!("{}%", percent.clamp(0, 100));
        for stream in &self.streams {
            change("set-sink-input-volume", *stream, &percent)?;
            if self.muted {
                change("set-sink-input-mute", *stream, "0")?;
            }
        }
        Ok(())
    }

    pub(crate) fn toggle_mute(&self) -> io::Result<()> {
        let muted = if self.muted { "0" } else { "1" };
        self.streams
            .iter()
            .try_for_each(|stream| change("set-sink-input-mute", *stream, muted))
    }
}

fn change(command: &str, stream: u32, value: &str) -> io::Result<()> {
    let status = Command::new("pactl")
        .args([command, &stream.to_string(), value])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("pactl {command} failed")))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn volume(percent: i32) -> Volume {
        Volume {
            streams: Vec::new(),
            percent,
            muted: false,
        }
    }

    fn stream(index: u32, process: u32, percent: i32, muted: bool) -> Stream {
        Stream {
            index,
            process,
            percent,
            muted,
        }
    }

    #[test]
    fn streams_get_the_process_of_their_client() -> serde_json::Result<()> {
        let inputs = serde_json::from_str(
            r#"[
            {"index": 5, "client": "54", "mute": false, "properties": {},
             "volume": {"front-left": {"value": 1, "value_percent": "40%", "db": "x"},
                        "front-right": {"value_percent": "60%"}}},
            {"index": 6, "client": 55, "mute": true, "volume": {"mono": {"value_percent": "9%"}}},
            {"index": 7, "client": "n/a", "mute": false, "volume": {}},
            {"index": 8, "client": "56", "mute": false, "volume": {"mono": {"value_percent": "9%"}}}
            ]"#,
        )?;
        let clients: Vec<Client> = serde_json::from_str(
            r#"[
            {"index": 54, "properties": {"application.process.id": "100"}},
            {"index": 55, "properties": {"application.process.id": "200"}},
            {"index": 56, "properties": {}}
            ]"#,
        )?;
        assert_eq!(
            combine(inputs, &clients),
            [stream(5, 100, 60, false), stream(6, 200, 9, true)]
        );
        Ok(())
    }

    #[test]
    fn child_processes_belong_to_the_closest_player() {
        // The browser 10 has the child 11, and started the player 20 with the child 21.
        let parent = |process| match process {
            11 | 20 => Some(10),
            21 => Some(20),
            10 => Some(1),
            _ => None,
        };
        let streams = [
            stream(1, 11, 50, true),
            stream(2, 10, 70, false),
            stream(3, 21, 30, true),
            stream(4, 99, 90, false),
        ];
        let find = |player| find_volume(player, &[10, 20, 30], &streams, parent);
        let browser = Volume {
            streams: vec![1, 2],
            percent: 70,
            muted: false,
        };
        assert_eq!(find(10), Some(browser));
        let player = Volume {
            streams: vec![3],
            percent: 30,
            muted: true,
        };
        assert_eq!(find(20), Some(player));
        assert_eq!(find(30), None);
    }

    #[test]
    fn parents_are_read() {
        assert_eq!(
            parent(std::process::id()),
            Some(std::os::unix::process::parent_id())
        );
        assert_eq!(parent(u32::MAX), None);
    }
}
