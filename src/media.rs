//! Follows and controls media players through the MPRIS protocol.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use slint::{Rgba8Pixel, SharedPixelBuffer};
use zbus::{
    Connection, DynamicType, MessageStream, OwnedObjectPath, OwnedVariant, Variant, block_on,
    connection::Builder, fdo::DBusProxy, message::Type,
};

use crate::{
    TopBar,
    bus::{self, Incoming},
    streams::{self, Volume},
    visualizer::Source,
};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
/// Repeats what other players report.
const PROXY_PLAYER: &str = "org.mpris.MediaPlayer2.playerctld";
const PATH: &str = "/org/mpris/MediaPlayer2";
const APPLICATION: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// Players often change several properties at once.
/// These accept a volume, but their sound streams do not follow it. They play the sound of web
/// pages, each of which has its own volume.
const BROWSERS: [&str; 7] = [
    "firefox", "chromium", "chrome", "brave", "vivaldi", "opera", "msedge",
];
const REFRESH_DELAY: Duration = Duration::from_millis(50);
/// Players do not announce that the position moves on.
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
const CALL_TIMEOUT: Duration = Duration::from_secs(2);
/// Browsers report an absurd length for live streams.
const MAX_LENGTH: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_ARTWORK_BYTES: u64 = 16 * 1024 * 1024;

/// What a player is playing, or has paused.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Media {
    /// The bus name.
    pub(crate) player: String,
    /// The name of the application.
    pub(crate) application: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
    artwork: String,
    track: Option<OwnedObjectPath>,
    /// `None` for live streams.
    pub(crate) length: Option<Duration>,
    pub(crate) position: Duration,
    pub(crate) playing: bool,
    pub(crate) can_toggle: bool,
    pub(crate) can_go_back: bool,
    pub(crate) can_skip: bool,
    pub(crate) can_seek: bool,
    /// `None` if the player does not support it, as for the next one.
    pub(crate) shuffle: Option<bool>,
    pub(crate) repeat: Option<Repeat>,
    /// The process that provides the player.
    process: Option<u32>,
    /// The volume inside the player in percent, or `None` if it cannot be changed from outside.
    own_volume: Option<i32>,
    /// The volume of its sound. `None` while the player has no sound, or nobody watches.
    pub(crate) stream: Option<Volume>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Repeat {
    Off,
    All,
    Track,
}

impl Repeat {
    fn parse(status: &str) -> Option<Self> {
        match status {
            "None" => Some(Self::Off),
            "Playlist" => Some(Self::All),
            "Track" => Some(Self::Track),
            _ => None,
        }
    }

    fn next(self) -> &'static str {
        match self {
            Self::Off => "Playlist",
            Self::All => "Track",
            Self::Track => "None",
        }
    }
}

impl Media {
    /// In percent.
    pub(crate) fn volume(&self) -> Option<i32> {
        self.own_volume
            .or_else(|| self.stream.as_ref().map(|stream| stream.percent))
    }

    /// `None` if it cannot be muted. Players have no common way to do that themselves.
    pub(crate) fn muted(&self) -> Option<bool> {
        self.stream.as_ref().map(|stream| stream.muted)
    }
}

/// All players that have something loaded.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Players {
    pub(crate) list: Vec<Media>,
    /// The one that is shown and controlled.
    pub(crate) selected: usize,
}

impl Players {
    /// Returns `None` only if there are no players.
    pub(crate) fn current(&self) -> Option<&Media> {
        self.list.get(self.selected)
    }

    /// Returns whose sound to visualize, or `None` while the current player is silent.
    pub(crate) fn audible(&self) -> Option<Source> {
        let current = self.current().filter(|media| media.playing)?;
        Some(Source::Player {
            player: current.process?,
            players: self.list.iter().filter_map(|media| media.process).collect(),
        })
    }
}

pub(crate) type Artwork = SharedPixelBuffer<Rgba8Pixel>;

pub(crate) enum Update {
    Players(Players),
    /// Contains `None` if there is no picture.
    Artwork(Option<Artwork>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Request {
    Toggle,
    Previous,
    Next,
    /// Contains the share of the length, from 0 to 1.
    Seek(f32),
    ToggleShuffle,
    CycleRepeat,
    /// Contains the new volume of the player in percent.
    SetVolume(i32),
    ToggleMute,
    /// Switches to the player with this bus name.
    Select(String),
    /// Whether the position and the artwork are visible.
    Watch(bool),
    /// Loads the artwork, even if nobody watches.
    LoadArtwork,
    /// A player changed, appeared or disappeared.
    Refresh,
}

/// Follows the players on its own threads until `publish` returns false.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Clone + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    let events = sender.clone();
    let (artworks, artwork_requests) = mpsc::channel();
    let publish_artwork = publish.clone();
    thread::Builder::new()
        .name("media-artwork".into())
        .spawn(move || load_artworks(&artwork_requests, publish_artwork))?;
    thread::Builder::new().name("media".into()).spawn(move || {
        if let Err(error) = run(publish, events, &requests, &artworks) {
            eprintln!("rillway: media players are unavailable: {error}");
        }
    })?;
    Ok(sender)
}

fn run(
    publish: impl Fn(Update) -> bool,
    events: Sender<Request>,
    requests: &Receiver<Request>,
    artworks: &Sender<String>,
) -> zbus::Result<()> {
    let connection = block_on(Builder::session().method_timeout(CALL_TIMEOUT).build())?;
    listen(&connection, events)?;
    let mut reader = Reader {
        connection: connection.clone(),
        applications: HashMap::new(),
    };
    let mut players = Players::default();
    let mut artwork = String::new();
    let mut chosen: Option<String> = None;
    let mut is_watched = false;
    let mut wants_artwork = false;
    let mut refresh_at = Some(Instant::now());
    loop {
        let request = match refresh_at {
            Some(at) => match requests.recv_timeout(at.saturating_duration_since(Instant::now())) {
                Err(RecvTimeoutError::Timeout) => {
                    refresh_at = is_watched.then(|| Instant::now() + WATCH_INTERVAL);
                    let list = reader.read(is_watched)?;
                    chosen.take_if(|player| is_choice_over(player, &players.list, &list));
                    let current = players.current().map(|media| media.player.as_str());
                    let selected = choose(&list, current, chosen.as_deref());
                    let new = Players { list, selected };
                    if new != players {
                        players = new;
                        if !publish(Update::Players(players.clone())) {
                            return Ok(());
                        }
                    }
                    if let Some(media) = players.current()
                        && (is_watched || wants_artwork)
                        && media.artwork != artwork
                    {
                        artwork.clone_from(&media.artwork);
                        if artworks.send(artwork.clone()).is_err() {
                            return Ok(());
                        }
                    }
                    continue;
                }
                result => result.ok(),
            },
            None => requests.recv().ok(),
        };
        let Some(request) = request else {
            return Ok(());
        };
        if let Request::Watch(is_visible) = request {
            is_watched = is_visible;
        } else if request == Request::LoadArtwork {
            wants_artwork = true;
        } else if let Request::Select(player) = &request {
            chosen = Some(player.clone());
        }
        if request != Request::Refresh
            && let Err(error) = perform(&connection, &players, &request)
        {
            eprintln!("rillway: the media player did not respond: {error}");
        }
        // Not every player announces the result.
        let soon = Instant::now() + REFRESH_DELAY;
        refresh_at = Some(refresh_at.map_or(soon, |at| at.min(soon)));
    }
}

fn perform(connection: &Connection, players: &Players, request: &Request) -> zbus::Result<()> {
    let Some(media) = players.current() else {
        return Ok(());
    };
    let call = |media: &Media, method| call(connection, &media.player, PLAYER, method, &());
    match request {
        Request::Toggle => call(media, "PlayPause"),
        Request::Previous => call(media, "Previous"),
        Request::Next => call(media, "Next"),
        Request::Seek(share) => {
            let Some(length) = media.length else {
                return Ok(());
            };
            let target = microseconds(length.mul_f32(share.clamp(0.0, 1.0)));
            match &media.track {
                Some(track) => self::call(
                    connection,
                    &media.player,
                    PLAYER,
                    "SetPosition",
                    &(track, target),
                ),
                None => {
                    let offset = target - microseconds(media.position);
                    self::call(connection, &media.player, PLAYER, "Seek", &(offset,))
                }
            }
        }
        Request::ToggleShuffle => media.shuffle.map_or(Ok(()), |shuffle| {
            set(connection, media, "Shuffle", (!shuffle).into())
        }),
        Request::CycleRepeat => media.repeat.map_or(Ok(()), |repeat| {
            set(connection, media, "LoopStatus", repeat.next().into())
        }),
        Request::SetVolume(percent) => match (media.own_volume, &media.stream) {
            (Some(_), stream) => {
                let share = f64::from((*percent).clamp(0, 100)) / 100.0;
                set(connection, media, "Volume", share.into())?;
                // Makes it audible again, as for all other volumes.
                match stream {
                    Some(stream) if stream.muted => Ok(stream.toggle_mute()?),
                    _ => Ok(()),
                }
            }
            (None, Some(stream)) => Ok(stream.set(*percent)?),
            (None, None) => Ok(()),
        },
        Request::ToggleMute => media
            .stream
            .as_ref()
            .map_or(Ok(()), |stream| Ok(stream.toggle_mute()?)),
        Request::Select(_) | Request::Watch(_) | Request::LoadArtwork | Request::Refresh => Ok(()),
    }
}

fn microseconds(duration: Duration) -> i64 {
    i64::try_from(duration.as_micros()).unwrap_or(i64::MAX)
}

fn call(
    connection: &Connection,
    player: &str,
    interface: &str,
    method: &str,
    arguments: &(impl serde::Serialize + DynamicType),
) -> zbus::Result<()> {
    block_on(connection.call_method(Some(player), PATH, Some(interface), method, arguments))
        .map(drop)
}

fn set(
    connection: &Connection,
    media: &Media,
    property: &str,
    value: Variant<'_>,
) -> zbus::Result<()> {
    let arguments = (PLAYER, property, value);
    call(connection, &media.player, PROPERTIES, "Set", &arguments)
}

fn listen(connection: &Connection, events: Sender<Request>) -> zbus::Result<()> {
    let messages = Incoming(MessageStream::from(connection));
    let rules = [
        format!(
            "type='signal',interface='org.freedesktop.DBus.Properties',path='{PATH}',arg0='{PLAYER}'"
        ),
        "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged'".into(),
    ];
    bus::add_match_rules(connection, &rules)?;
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

struct Reader {
    connection: Connection,
    /// By bus name. They never change.
    applications: HashMap<String, Application>,
}

#[derive(Clone)]
struct Application {
    name: String,
    process: Option<u32>,
}

impl Reader {
    /// Reading the volume takes additional programs, so it is optional.
    fn read(&mut self, with_volume: bool) -> zbus::Result<Vec<Media>> {
        let bus = block_on(DBusProxy::new(&self.connection))?;
        let mut players: Vec<String> = block_on(bus.list_names())?
            .into_iter()
            .map(|name| name.to_string())
            .filter(|name| name.starts_with(PREFIX) && name != PROXY_PLAYER)
            .collect();
        players.sort();
        self.applications
            .retain(|player, _| players.contains(player));
        let mut list: Vec<Media> = players
            .into_iter()
            .filter_map(|player| {
                // A player can quit between being listed and being read.
                let properties = self.properties(&player, PLAYER)?;
                let application = self.application(&bus, &player);
                let mut media = parse(player, application.name, properties)?;
                media.process = application.process;
                Some(media)
            })
            .collect();
        if with_volume && !list.is_empty() {
            let streams = streams::list();
            let processes: Vec<u32> = list.iter().filter_map(|media| media.process).collect();
            for media in &mut list {
                media.stream = media
                    .process
                    .and_then(|process| streams::volume_of(process, &processes, &streams));
            }
        }
        Ok(list)
    }

    fn application(&mut self, bus: &DBusProxy<'_>, player: &str) -> Application {
        if let Some(application) = self.applications.get(player) {
            return application.clone();
        }
        let name = self
            .properties(player, APPLICATION)
            .and_then(|mut properties| String::try_from(properties.remove("Identity")?).ok())
            .filter(|identity| !identity.trim().is_empty())
            .unwrap_or_else(|| {
                // Such as "vlc" from "org.mpris.MediaPlayer2.vlc.instance1".
                let name = player.trim_start_matches(PREFIX);
                name.split('.').next().unwrap_or(name).to_owned()
            });
        let process = player
            .try_into()
            .ok()
            .and_then(|player| block_on(bus.get_connection_unix_process_id(player)).ok());
        let application = Application { name, process };
        self.applications
            .insert(player.to_owned(), application.clone());
        application
    }

    fn properties(&self, player: &str, interface: &str) -> Option<HashMap<String, OwnedVariant>> {
        let arguments = (interface,);
        let answer =
            self.connection
                .call_method(Some(player), PATH, Some(PROPERTIES), "GetAll", &arguments);
        block_on(answer).ok()?.body().deserialize().ok()
    }
}

/// Returns `None` if the player has nothing loaded.
fn parse(
    player: String,
    application: String,
    mut properties: HashMap<String, OwnedVariant>,
) -> Option<Media> {
    let status = String::try_from(properties.remove("PlaybackStatus")?).ok()?;
    if status == "Stopped" {
        return None;
    }
    let mut metadata: HashMap<String, OwnedVariant> = properties
        .remove("Metadata")
        .and_then(|metadata| metadata.try_into().ok())
        .unwrap_or_default();
    let mut text = |key| {
        let text = String::try_from(metadata.remove(key)?).ok()?;
        Some(text.split_whitespace().collect::<Vec<_>>().join(" "))
    };
    let title = text("xesam:title").filter(|title| !title.is_empty())?;
    let album = text("xesam:album").unwrap_or_default();
    let artwork = text("mpris:artUrl").unwrap_or_default();
    let track = metadata
        .remove("mpris:trackid")
        .and_then(|track| OwnedObjectPath::try_from(track).ok())
        .filter(|track| !track.as_str().ends_with("/NoTrack"));
    let length = metadata
        .get("mpris:length")
        .and_then(duration)
        .filter(|length| !length.is_zero() && *length < MAX_LENGTH);
    let position = properties
        .get("Position")
        .and_then(duration)
        .unwrap_or_default();
    let shuffle = properties
        .get("Shuffle")
        .and_then(|shuffle| bool::try_from(shuffle).ok());
    let repeat = properties
        .get("LoopStatus")
        .and_then(|status| Repeat::parse(<&str>::try_from(status).ok()?));
    let is_browser = BROWSERS
        .iter()
        .any(|browser| player.trim_start_matches(PREFIX).starts_with(browser));
    let own_volume = properties
        .get("Volume")
        .and_then(|volume| f64::try_from(volume).ok())
        .filter(|volume| volume.is_finite() && !is_browser)
        .map(|volume| (volume * 100.0).round() as i32);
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
        application,
        title,
        album,
        artwork,
        track,
        length,
        position,
        shuffle,
        repeat,
        process: None,
        own_volume,
        stream: None,
        artist: artists
            .into_iter()
            .filter(|artist| !artist.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        playing,
        can_toggle: can(if playing { "CanPause" } else { "CanPlay" }),
        can_go_back: can("CanGoPrevious"),
        can_skip: can("CanGoNext"),
        can_seek: can("CanSeek") && length.is_some(),
    })
}

/// Reads microseconds. Some players send them unsigned.
fn duration(value: &OwnedVariant) -> Option<Duration> {
    i64::try_from(value)
        .ok()
        .and_then(|value| u64::try_from(value).ok())
        .or_else(|| u64::try_from(value).ok())
        .map(Duration::from_micros)
}

/// A choice lasts until the player quits, or until another one starts while it is paused.
fn is_choice_over(chosen: &str, before: &[Media], now: &[Media]) -> bool {
    let Some(chosen) = now.iter().find(|media| media.player == chosen) else {
        return true;
    };
    let was_playing = |player: &str| {
        before
            .iter()
            .any(|media| media.player == player && media.playing)
    };
    !chosen.playing
        && now
            .iter()
            .any(|media| media.playing && !was_playing(&media.player))
}

/// Returns the position of the player to show. The chosen one comes first, then those that are
/// playing, and among them the one that was shown before.
fn choose(players: &[Media], previous: Option<&str>, chosen: Option<&str>) -> usize {
    let is = |media: &Media, player| Some(media.player.as_str()) == player;
    players
        .iter()
        .enumerate()
        .rev()
        .max_by_key(|(_, media)| (is(media, chosen), media.playing, is(media, previous)))
        .map_or(0, |(index, _)| index)
}

/// Loads the pictures one after another, and only the latest if there are several.
fn load_artworks(requests: &Receiver<String>, publish: impl Fn(Update) -> bool) {
    while let Ok(mut address) = requests.recv() {
        while let Ok(newer) = requests.try_recv() {
            address = newer;
        }
        if !publish(Update::Artwork(load_artwork(&address))) {
            return;
        }
    }
}

fn load_artwork(address: &str) -> Option<Artwork> {
    let bytes = if let Some(path) = address.strip_prefix("file://") {
        read_limited(File::open(Path::new(&decode_percent(path)?)).ok()?)?
    } else if address.starts_with("https://") {
        download(address)?
    } else {
        return None;
    };
    let image = image::load_from_memory(&bytes).ok()?.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        image.as_raw(),
        image.width(),
        image.height(),
    ))
}

fn read_limited(source: impl Read) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    source
        .take(MAX_ARTWORK_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// Streaming services only provide the address of the picture.
pub(crate) fn download(address: &str) -> Option<Vec<u8>> {
    let mut curl = Command::new("curl")
        .args(["--silent", "--fail", "--location", "--max-time", "10"])
        // Also applies to redirects.
        .args(["--proto", "=https", "--url", address])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Dropping the pipe afterwards stops a download that is too large.
    let bytes = curl.stdout.take().and_then(read_limited);
    let is_complete = curl.wait().is_ok_and(|status| status.success());
    bytes.filter(|_| is_complete)
}

fn decode_percent(text: &str) -> Option<String> {
    let mut decoded = Vec::new();
    let mut bytes = text.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let digits = [bytes.next()?, bytes.next()?];
            decoded.push(u8::from_str_radix(str::from_utf8(&digits).ok()?, 16).ok()?);
        } else {
            decoded.push(byte);
        }
    }
    String::from_utf8(decoded).ok()
}

pub(crate) fn connect(bar: &TopBar, requests: &Sender<Request>) {
    let send = |request: Request| {
        let requests = requests.clone();
        move || {
            if requests.send(request.clone()).is_err() {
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

    pub(crate) fn media(title: &str) -> Media {
        Media {
            player: format!("{PREFIX}test"),
            application: "Test".into(),
            title: title.into(),
            artist: "Artist".into(),
            album: String::new(),
            artwork: String::new(),
            track: None,
            length: Some(Duration::from_secs(200)),
            position: Duration::from_secs(50),
            playing: true,
            can_toggle: true,
            can_go_back: false,
            can_skip: true,
            can_seek: true,
            shuffle: None,
            repeat: Some(Repeat::Off),
            process: None,
            own_volume: None,
            stream: Some(streams::tests::volume(40)),
        }
    }

    pub(crate) fn player(name: &str, playing: bool) -> Media {
        Media {
            player: name.into(),
            application: name.into(),
            playing,
            ..media("x")
        }
    }

    fn owned(value: Variant<'_>) -> OwnedVariant {
        value.try_to_owned().unwrap()
    }

    fn properties(status: &str, title: &str, length: Variant<'_>) -> HashMap<String, OwnedVariant> {
        let metadata = HashMap::from([
            ("xesam:title", Variant::from(title)),
            ("xesam:artist", Variant::from(vec!["One", "", "Two"])),
            ("mpris:length", length),
        ]);
        HashMap::from([
            ("PlaybackStatus".into(), owned(status.into())),
            ("Metadata".into(), owned(metadata.into())),
            ("Position".into(), owned(1_500_000_i64.into())),
            ("LoopStatus".into(), owned("Track".into())),
            ("CanPause".into(), owned(true.into())),
            ("CanGoNext".into(), owned(true.into())),
            ("CanSeek".into(), owned(true.into())),
        ])
    }

    fn read(properties: HashMap<String, OwnedVariant>) -> Option<Media> {
        parse("a".into(), "A".into(), properties)
    }

    #[test]
    fn properties_are_read() {
        let media = read(properties("Playing", " A \n title ", 9_000_000_i64.into())).unwrap();
        assert_eq!(
            (media.title.as_str(), media.artist.as_str()),
            ("A title", "One, Two")
        );
        assert!(media.playing && media.can_toggle && media.can_skip && !media.can_go_back);
        assert_eq!(media.position, Duration::from_millis(1500));
        assert_eq!((media.shuffle, media.repeat), (None, Some(Repeat::Track)));

        // Whether it can start again is not the same as whether it can pause.
        let paused = read(properties("Paused", "x", 1_i64.into())).unwrap();
        assert!(!paused.playing && !paused.can_toggle);

        assert_eq!(read(properties("Stopped", "x", 1_i64.into())), None);
        assert_eq!(read(properties("Playing", " ", 1_i64.into())), None);
        assert_eq!(read(HashMap::new()), None);
    }

    #[test]
    fn live_streams_have_no_length() {
        for (length, expected) in [
            (Variant::from(9_000_000_i64), Some(9)),
            (Variant::from(9_000_000_u64), Some(9)),
            (Variant::from(0_i64), None),
            (Variant::from(-1_i64), None),
            (Variant::from(i64::MAX), None),
        ] {
            let media = read(properties("Playing", "x", length)).unwrap();
            assert_eq!(media.length, expected.map(Duration::from_secs));
            assert_eq!(media.can_seek, expected.is_some());
        }
    }

    #[test]
    fn chosen_players_come_first_and_then_those_that_play() {
        let chosen = |playing: [bool; 2], previous, wanted| {
            let players = [player("a", playing[0]), player("b", playing[1])];
            choose(&players, previous, wanted)
        };
        assert_eq!(chosen([true, true], None, None), 0);
        assert_eq!(chosen([true, true], Some("b"), None), 1);
        assert_eq!(chosen([false, true], Some("a"), None), 1);
        assert_eq!(chosen([false, false], Some("b"), None), 1);
        assert_eq!(chosen([true, false], Some("a"), Some("b")), 1);
        // It has quit in the meantime.
        assert_eq!(chosen([true, false], None, Some("c")), 0);
        assert_eq!(choose(&[], Some("b"), None), 0);
    }

    #[test]
    fn choices_last_until_another_player_starts() {
        let players = |a, b| [player("a", a), player("b", b)];
        let is_over = |before: &[Media], now: &[Media]| is_choice_over("b", before, now);
        // Another one that keeps playing does not matter, whatever the chosen one does.
        assert!(!is_over(&players(true, true), &players(true, false)));
        assert!(!is_over(&players(true, false), &players(true, false)));
        assert!(is_over(&players(false, false), &players(true, false)));
        // Both can play at the same time.
        assert!(!is_over(&players(false, true), &players(true, true)));
        assert!(is_over(&players(true, true), &[player("a", true)]));
    }

    #[test]
    fn addresses_of_files_are_decoded() {
        assert_eq!(decode_percent("/a%20b/%C3%BC").as_deref(), Some("/a b/ü"));
        assert_eq!(decode_percent("/100%"), None);
        assert_eq!(decode_percent("/%zz"), None);
        assert!(load_artwork("http://example.invalid/a.png").is_none());
        assert!(load_artwork("file:///does/not/exist.png").is_none());
    }

    #[test]
    fn only_the_selected_player_is_visualized() {
        let with_process = |name, playing, process| Media {
            process,
            ..player(name, playing)
        };
        let mut players = Players {
            list: vec![
                with_process("a", true, Some(1)),
                with_process("b", true, Some(2)),
                with_process("c", false, Some(3)),
                with_process("d", true, None),
            ],
            selected: 1,
        };
        let source = Source::Player {
            player: 2,
            players: vec![1, 2, 3],
        };
        assert_eq!(players.audible(), Some(source));
        for selected in [2, 3, 4] {
            players.selected = selected;
            assert_eq!(players.audible(), None);
        }
    }

    #[test]
    fn players_control_their_own_volume_unless_they_are_browsers() {
        let read = |player: &str, volume: Option<Variant<'_>>| {
            let mut properties = properties("Playing", "Title", Variant::from(1_i64));
            properties.extend(volume.map(|volume| ("Volume".to_owned(), owned(volume))));
            let mut media = parse(format!("{PREFIX}{player}"), "Name".into(), properties).unwrap();
            media.stream = Some(streams::tests::volume(40));
            media.volume()
        };
        assert_eq!(read("tauon", Some(0.57.into())), Some(57));
        assert_eq!(read("tauon", Some(f64::NAN.into())), Some(40));
        assert_eq!(read("tauon", None), Some(40));
        assert_eq!(read("firefox.instance_1_2", Some(1.0.into())), Some(40));
    }
}
