//! Reads the levels of the sound that a media player makes from `cava`.

use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use crate::{
    pipewire::{self, Info, Object, of_type},
    streams,
};

/// Fills the space next to the cover in `radio.slint`, at four pixels for each bar.
pub(crate) const BARS: usize = 66;
/// The height of the highest bar there in pixels, which makes finer steps useless.
const MAX_LEVEL: i32 = 130;
/// The same for the small visualizer in `top-bar.slint`.
pub(crate) const SMALL_BARS: usize = 10;
const MAX_SMALL_LEVEL: i32 = 18;
/// Higher rates cost more than they show at this size.
const FRAME_RATE: u32 = 30;

/// Combines neighbors, of which the loudest counts.
pub(crate) fn shrink(levels: &[i32; BARS]) -> [i32; SMALL_BARS] {
    std::array::from_fn(|index| {
        let group = index * BARS / SMALL_BARS..(index + 1) * BARS / SMALL_BARS;
        let loudest = levels[group].iter().max().copied().unwrap_or_default();
        loudest * MAX_SMALL_LEVEL / MAX_LEVEL
    })
}

/// How often to look for new streams of the player, such as for another video.
const INTERVAL: Duration = Duration::from_secs(2);
/// How long `cava` may take to start.
const START_TIME: Duration = Duration::from_secs(2);
const START_STEP: Duration = Duration::from_millis(50);

/// The media player to listen to.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Source {
    /// Its process.
    pub(crate) player: u32,
    /// The processes of all players, because one may have started another.
    pub(crate) players: Vec<u32>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Update {
    /// Between 0 and `MAX_LEVEL`.
    Levels(Box<[i32; BARS]>),
    /// `cava` is not installed or does not work.
    Unavailable,
}

/// The returned channel chooses the player, or stops the visualizer with `None`. It ends once
/// that is dropped.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Clone + Send + 'static,
) -> io::Result<Sender<Option<Source>>> {
    let (sender, requests) = mpsc::channel::<Option<Source>>();
    thread::Builder::new()
        .name("visualizer".into())
        .spawn(move || {
            let mut cava: Option<Child> = None;
            let mut source: Option<Source> = None;
            let mut next_look = Instant::now();
            let mut has_failed = false;
            loop {
                let request = if cava.is_some() {
                    requests.recv_timeout(next_look.saturating_duration_since(Instant::now()))
                } else {
                    requests.recv().map_err(RecvTimeoutError::from)
                };
                match request {
                    // Players report every change of their state, also without a new source.
                    Ok(request) if request == source => continue,
                    Ok(request) => source = request,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
                let Some(source) = &source else {
                    if let Some(child) = cava.take() {
                        stop(child);
                    }
                    continue;
                };
                let child = match cava.take().map_or_else(|| spawn(publish.clone()), Ok) {
                    Ok(child) => cava.insert(child),
                    Err(error) => {
                        eprintln!("rillway: the visualizer needs cava: {error}");
                        publish(Update::Unavailable);
                        return;
                    }
                };
                if let Err(error) = connect(child.id(), source)
                    && !std::mem::replace(&mut has_failed, true)
                {
                    eprintln!("rillway: could not connect the visualizer: {error}");
                }
                next_look = Instant::now() + INTERVAL;
            }
            if let Some(child) = cava {
                stop(child);
            }
        })?;
    Ok(sender)
}

/// Lets `cava` hear all streams of the player and nothing else.
fn connect(cava: u32, source: &Source) -> io::Result<()> {
    let started = Instant::now();
    let changes = loop {
        let objects = pipewire::read()?;
        let changes = find_changes(&objects, cava, |process| {
            streams::player_of(process, &source.players) == Some(source.player)
        });
        if let Some(changes) = changes {
            break changes;
        }
        if started.elapsed() > START_TIME {
            return Err(io::Error::other("cava does not use PipeWire"));
        }
        thread::sleep(START_STEP);
    };
    // Streams can end in the meantime, so failures are normal. The next look corrects them.
    for link in changes.outdated {
        link_ports(&["-d", &link.to_string()])?;
    }
    for (output, input) in changes.missing {
        link_ports(&[&output.to_string(), &input.to_string()])?;
    }
    Ok(())
}

fn link_ports(arguments: &[&str]) -> io::Result<()> {
    Command::new("pw-link")
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(drop)
}

#[derive(Debug, PartialEq)]
struct Changes {
    /// The ports to connect: the output of a stream and the input of `cava`.
    missing: Vec<(u32, u32)>,
    /// The connections to remove.
    outdated: Vec<u32>,
}

/// Returns `None` if `cava` is not ready yet.
fn find_changes(objects: &[Object], cava: u32, is_wanted: impl Fn(u32) -> bool) -> Option<Changes> {
    let clients: HashMap<u32, &Info> = of_type(objects, "Client").collect();
    let nodes: HashMap<u32, &Info> = of_type(objects, "Node").collect();
    let process_of = |node: &Info| {
        clients
            .get(&node.number("client.id")?)?
            .number("application.process.id")
    };
    // The ports of all nodes that match, with their channels.
    let ports = |direction: &str, matches: &dyn Fn(&Info) -> bool| -> Vec<(u32, Option<&str>)> {
        of_type(objects, "Port")
            .filter(|(_, port)| {
                port.text("port.direction") == Some(direction)
                    && port
                        .number("node.id")
                        .and_then(|node| nodes.get(&node))
                        .is_some_and(|node| matches(node))
            })
            .map(|(id, port)| (id, port.text("audio.channel")))
            .collect()
    };
    let inputs = ports("in", &|node| process_of(node) == Some(cava));
    if inputs.is_empty() {
        return None;
    }
    let outputs = ports("out", &|node| {
        node.text("media.class") == Some("Stream/Output/Audio")
            && process_of(node).is_some_and(&is_wanted)
    });
    let mut missing = Vec::new();
    for (output, channel) in outputs {
        let is_shared = |(_, other): &&(u32, Option<&str>)| *other == channel;
        // Channels that cava does not have, such as of mono streams, go to all of its inputs.
        let has_channel = inputs.iter().any(|input| is_shared(&input));
        let matching = inputs
            .iter()
            .filter(|input| !has_channel || is_shared(input));
        missing.extend(matching.map(|(input, _)| (output, *input)));
    }
    let mut outdated = Vec::new();
    for (id, link) in of_type(objects, "Link") {
        let (Some(output), Some(input)) = (link.output_port_id, link.input_port_id) else {
            continue;
        };
        if !inputs.iter().any(|(port, _)| *port == input) {
            continue;
        }
        if let Some(index) = missing.iter().position(|ports| *ports == (output, input)) {
            missing.swap_remove(index);
        } else {
            outdated.push(id);
        }
    }
    Some(Changes { missing, outdated })
}

fn spawn(publish: impl Fn(Update) -> bool + Send + 'static) -> io::Result<Child> {
    let mut child = Command::new("cava")
        .args(["-p", "/dev/stdin"])
        // PipeWire would connect it to the speakers, or even to a microphone.
        .env("PIPEWIRE_AUTOCONNECT", "false")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no input"))
        // Closes the input afterwards, which tells cava that the configuration is complete.
        .and_then(|mut input| input.write_all(configuration().as_bytes()))
        .and_then(|()| {
            child
                .stdout
                .take()
                .ok_or_else(|| io::Error::other("no output"))
        })
        .and_then(|output| {
            thread::Builder::new()
                .name("visualizer-levels".into())
                .spawn(move || read(output, publish))
        });
    if let Err(error) = result {
        stop(child);
        return Err(error);
    }
    Ok(child)
}

fn stop(mut child: Child) {
    // It fails if cava has already quit, which is just as good.
    let _ = child.kill();
    if let Err(error) = child.wait() {
        eprintln!("rillway: could not stop cava: {error}");
    }
}

fn configuration() -> String {
    format!(
        "[general]\nbars = {BARS}\nframerate = {FRAME_RATE}\n\
         [output]\nmethod = raw\nraw_target = /dev/stdout\ndata_format = ascii\n\
         ascii_max_range = {MAX_LEVEL}\nchannels = mono\n"
    )
}

fn read(output: ChildStdout, publish: impl Fn(Update) -> bool) {
    let mut shown = None;
    for line in BufReader::new(output).lines().map_while(Result::ok) {
        let levels = parse(&line);
        // Drawing the same picture again, for example during silence, would be wasted.
        if let Some(levels) = levels
            && shown != Some(levels)
        {
            shown = Some(levels);
            if !publish(Update::Levels(Box::new(levels))) {
                return;
            }
        }
    }
    publish(Update::Levels(Box::new([0; BARS])));
}

fn parse(line: &str) -> Option<[i32; BARS]> {
    let mut levels = [0; BARS];
    let mut values = line.trim_end_matches(';').split(';');
    for level in &mut levels {
        *level = values.next()?.parse::<i32>().ok()?.clamp(0, MAX_LEVEL);
    }
    values.next().is_none().then_some(levels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_frames_are_used() {
        let line = |count: usize, value: &str| format!("{value};").repeat(count);
        assert_eq!(parse(&line(BARS, "7")), Some([7; BARS]));
        assert_eq!(parse(&line(BARS, "999")), Some([MAX_LEVEL; BARS]));
        assert_eq!(parse(&line(BARS - 1, "7")), None);
        assert_eq!(parse(&line(BARS + 1, "7")), None);
        assert_eq!(parse(&line(BARS, "x")), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn small_visualizer_shows_the_loudest_of_its_neighbors() {
        assert_eq!(shrink(&[0; BARS]), [0; SMALL_BARS]);
        assert_eq!(shrink(&[MAX_LEVEL; BARS]), [MAX_SMALL_LEVEL; SMALL_BARS]);
        let mut levels = [0; BARS];
        levels[0] = MAX_LEVEL / 2;
        levels[BARS - 1] = MAX_LEVEL;
        let small = shrink(&levels);
        assert_eq!((small[0], small[SMALL_BARS - 1]), (9, MAX_SMALL_LEVEL));
        assert!(small[1..SMALL_BARS - 1].iter().all(|level| *level == 0));
    }

    #[test]
    fn cava_only_hears_the_streams_of_the_player() -> serde_json::Result<()> {
        use serde_json::{Value, json};

        let object = |id: u32, kind: &str, props: Value| json!({"id": id, "type": format!("PipeWire:Interface:{kind}"), "info": {"props": props}});
        let node = |id: u32, client: u32, class: &str| {
            object(
                id,
                "Node",
                json!({"client.id": client, "media.class": class}),
            )
        };
        let port = |id: u32, node: u32, direction: &str, channel: &str| {
            object(
                id,
                "Port",
                json!({"node.id": node, "port.direction": direction, "audio.channel": channel}),
            )
        };
        let link = |id: u32, output: u32, input: u32| {
            json!({"id": id, "type": "PipeWire:Interface:Link",
                "info": {"output-port-id": output, "input-port-id": input}})
        };
        let (playback, recording) = ("Stream/Output/Audio", "Stream/Input/Audio");
        let mut objects = vec![
            object(1, "Client", json!({"application.process.id": 100})),
            object(2, "Client", json!({"application.process.id": "200"})),
            object(3, "Client", json!({"application.process.id": 300})),
            // The player has a stereo, a mono and a recording stream.
            node(10, 1, playback),
            port(11, 10, "out", "FL"),
            port(12, 10, "out", "FR"),
            node(20, 1, playback),
            port(21, 20, "out", "MONO"),
            node(30, 1, recording),
            port(31, 30, "in", "FL"),
            // Another program.
            node(40, 2, playback),
            port(41, 40, "out", "FL"),
            // Cava.
            node(50, 3, recording),
        ];
        let changes = |objects: &[Value]| -> serde_json::Result<Option<Changes>> {
            let objects: Vec<Object> = serde_json::from_value(objects.into())?;
            Ok(find_changes(&objects, 300, |process| process == 100))
        };
        assert_eq!(changes(&objects)?, None);

        objects.extend([
            port(51, 50, "in", "FL"),
            port(52, 50, "in", "FR"),
            link(60, 11, 51),
            link(61, 41, 51),
            // Belongs to other programs.
            link(62, 41, 31),
        ]);
        let expected = Changes {
            missing: vec![(12, 52), (21, 51), (21, 52)],
            outdated: vec![61],
        };
        let mut found = changes(&objects)?;
        if let Some(changes) = &mut found {
            changes.missing.sort_unstable();
        }
        assert_eq!(found, Some(expected));
        Ok(())
    }
}
