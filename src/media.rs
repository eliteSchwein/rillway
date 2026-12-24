//! Follows and controls media players through the MPRIS protocol.

use std::{
    collections::HashMap,
    io,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use zbus::{
    blocking::{Connection, MessageIterator, Proxy, connection::Builder, fdo::DBusProxy},
    message::Type,
    zvariant::OwnedValue,
};

use crate::TopBar;

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Repeats what other players report.
const PROXY_PLAYER: &str = "org.mpris.MediaPlayer2.playerctld";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
/// Players often change several properties at once.
const REFRESH_DELAY: Duration = Duration::from_millis(50);
const CALL_TIMEOUT: Duration = Duration::from_secs(2);

/// What a player is playing, or has paused.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Media {
    /// The bus name.
    player: String,
    title: String,
    artist: String,
    playing: bool,
    can_toggle: bool,
    can_go_back: bool,
    can_skip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Request {
    Toggle,
    Previous,
    Next,
    /// A player changed, appeared or disappeared.
    Refresh,
}

/// Follows the players on its own threads until `publish` returns false.
pub(crate) fn start(
    publish: impl FnMut(Option<Media>) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    let events = sender.clone();
    thread::Builder::new().name("media".into()).spawn(move || {
        if let Err(error) = run(publish, events, &requests) {
            eprintln!("rillway: media players are unavailable: {error}");
        }
    })?;
    Ok(sender)
}

fn run(
    mut publish: impl FnMut(Option<Media>) -> bool,
    events: Sender<Request>,
    requests: &Receiver<Request>,
) -> zbus::Result<()> {
    let connection = Builder::session()?.method_timeout(CALL_TIMEOUT).build()?;
    listen(&connection, events)?;
    let mut current: Option<Media> = None;
    let mut refresh_at = Some(Instant::now());
    loop {
        let request = match refresh_at {
            Some(at) => match requests.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Timeout) => {
                    refresh_at = None;
                    let previous = current.as_ref().map(|media| media.player.as_str());
                    let media = choose(read_players(&connection)?, previous);
                    if media != current {
                        current = media;
                        if !publish(current.clone()) {
                            return Ok(());
                        }
                    }
                    continue;
                }
                result => result.ok(),
            },
            None => requests.recv().ok(),
        };
        let method = match request {
            None => return Ok(()),
            Some(Request::Refresh) => {
                refresh_at.get_or_insert_with(|| Instant::now() + REFRESH_DELAY);
                continue;
            }
            Some(Request::Toggle) => "PlayPause",
            Some(Request::Previous) => "Previous",
            Some(Request::Next) => "Next",
        };
        if let Some(media) = &current {
            let result = Proxy::new(&connection, media.player.as_str(), PATH, PLAYER)
                .and_then(|player| player.call::<_, _, ()>(method, &()));
            if let Err(error) = result {
                eprintln!("rillway: the media player did not respond: {error}");
            }
        }
    }
}

fn listen(connection: &Connection, events: Sender<Request>) -> zbus::Result<()> {
    let bus = DBusProxy::new(connection)?;
    let messages = MessageIterator::from(connection);
    for rule in [
        format!(
            "type='signal',interface='org.freedesktop.DBus.Properties',path='{PATH}',arg0='{PLAYER}'"
        ),
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged'".into(),
    ] {
        bus.add_match_rule(rule.as_str().try_into()?)?;
    }
    thread::Builder::new()
        .name("media-signals".into())
        .spawn(move || {
            for message in messages.flatten() {
                if message.message_type() != Type::Signal {
                    continue;
                }
                let is_relevant = match message.body().deserialize::<(String, String, String)>() {
                    Ok((name, ..)) => name.starts_with(PREFIX),
                    // Only changed properties have another signature.
                    Err(_) => message
                        .header()
                        .member()
                        .is_some_and(|member| member.as_str() == "PropertiesChanged"),
                };
                if is_relevant && events.send(Request::Refresh).is_err() {
                    return;
                }
            }
        })?;
    Ok(())
}

fn read_players(connection: &Connection) -> zbus::Result<Vec<Media>> {
    let mut players: Vec<String> = DBusProxy::new(connection)?
        .list_names()?
        .into_iter()
        .map(|name| name.to_string())
        .filter(|name| name.starts_with(PREFIX) && name != PROXY_PLAYER)
        .collect();
    players.sort();
    Ok(players
        .into_iter()
        .filter_map(|player| {
            // A player can quit between being listed and being read.
            let properties = Proxy::new(
                connection,
                player.as_str(),
                PATH,
                "org.freedesktop.DBus.Properties",
            )
            .and_then(|proxy| proxy.call("GetAll", &(PLAYER,)))
            .ok()?;
            parse(player, properties)
        })
        .collect())
}

/// Returns `None` if the player has nothing loaded.
fn parse(player: String, mut properties: HashMap<String, OwnedValue>) -> Option<Media> {
    let status = String::try_from(properties.remove("PlaybackStatus")?).ok()?;
    if status == "Stopped" {
        return None;
    }
    let mut metadata: HashMap<String, OwnedValue> = properties
        .remove("Metadata")
        .and_then(|metadata| metadata.try_into().ok())
        .unwrap_or_default();
    let title = metadata
        .remove("xesam:title")
        .and_then(|title| String::try_from(title).ok())
        .map(|title| title.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|title| !title.is_empty())?;
    let artists: Vec<String> = metadata
        .remove("xesam:artist")
        .and_then(|artists| artists.try_into().ok())
        .unwrap_or_default();
    let can = |action: &str| {
        properties
            .get(action)
            .and_then(|value| bool::try_from(value).ok())
            .unwrap_or(false)
    };
    let playing = status == "Playing";
    Some(Media {
        player,
        title,
        artist: artists
            .into_iter()
            .filter(|artist| !artist.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        playing,
        can_toggle: can(if playing { "CanPause" } else { "CanPlay" }),
        can_go_back: can("CanGoPrevious"),
        can_skip: can("CanGoNext"),
    })
}

/// Prefers players that are playing, and among them the one that was shown before.
fn choose(players: Vec<Media>, previous: Option<&str>) -> Option<Media> {
    players
        .into_iter()
        .rev()
        .max_by_key(|media| (media.playing, Some(media.player.as_str()) == previous))
}

impl Media {
    pub(crate) fn is_playing(&self) -> bool {
        self.playing
    }
}

pub(crate) fn connect(bar: &TopBar, requests: &Sender<Request>) {
    let send = |request| {
        let requests = requests.clone();
        move || {
            if requests.send(request).is_err() {
                eprintln!("rillway: the media controls have stopped");
            }
        }
    };
    bar.on_media_toggle(send(Request::Toggle));
    bar.on_media_previous(send(Request::Previous));
    bar.on_media_next(send(Request::Next));
}

pub(crate) fn show(bar: &TopBar, media: Option<&Media>) {
    bar.set_has_media(media.is_some());
    let Some(media) = media else {
        return;
    };
    bar.set_media_title(media.title.as_str().into());
    bar.set_media_artist(media.artist.as_str().into());
    bar.set_media_playing(media.playing);
    bar.set_media_can_toggle(media.can_toggle);
    bar.set_media_can_go_back(media.can_go_back);
    bar.set_media_can_skip(media.can_skip);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use zbus::zvariant::Value;

    pub(crate) fn media(title: &str) -> Media {
        Media {
            player: format!("{PREFIX}test"),
            title: title.into(),
            artist: "Artist".into(),
            playing: true,
            can_toggle: true,
            can_go_back: false,
            can_skip: true,
        }
    }

    fn owned(value: Value<'_>) -> OwnedValue {
        value.try_to_owned().unwrap()
    }

    fn properties(status: &str, title: &str) -> HashMap<String, OwnedValue> {
        let metadata = HashMap::from([
            ("xesam:title", Value::from(title)),
            ("xesam:artist", Value::from(vec!["One", "", "Two"])),
        ]);
        HashMap::from([
            ("PlaybackStatus".into(), owned(status.into())),
            ("Metadata".into(), owned(metadata.into())),
            ("CanPause".into(), owned(true.into())),
            ("CanGoNext".into(), owned(true.into())),
        ])
    }

    #[test]
    fn properties_are_read() {
        let media = parse("a".into(), properties("Playing", " A \n title ")).unwrap();
        assert_eq!(
            (media.title.as_str(), media.artist.as_str()),
            ("A title", "One, Two")
        );
        assert!(media.playing && media.can_toggle && media.can_skip && !media.can_go_back);

        // Whether it can start again is not the same as whether it can pause.
        let paused = parse("a".into(), properties("Paused", "x")).unwrap();
        assert!(!paused.playing && !paused.can_toggle);

        assert_eq!(parse("a".into(), properties("Stopped", "x")), None);
        assert_eq!(parse("a".into(), properties("Playing", " ")), None);
        assert_eq!(parse("a".into(), HashMap::new()), None);
    }

    #[test]
    fn playing_players_come_first() {
        let player = |name: &str, playing| Media {
            player: name.into(),
            playing,
            ..media("x")
        };
        let chosen = |players: &[(&str, bool)], previous| {
            let players = players.iter().map(|(name, playing)| player(name, *playing));
            choose(players.collect(), previous).map(|media| media.player)
        };
        let both = [("a", true), ("b", true)];
        assert_eq!(chosen(&both, None).as_deref(), Some("a"));
        assert_eq!(chosen(&both, Some("b")).as_deref(), Some("b"));
        let one = [("a", false), ("b", true)];
        assert_eq!(chosen(&one, Some("a")).as_deref(), Some("b"));
        let none = [("a", false), ("b", false)];
        assert_eq!(chosen(&none, Some("b")).as_deref(), Some("b"));
        assert_eq!(chosen(&[], Some("b")), None);
    }
}
