//! Fills the radio window, where every media player is a station.

use std::{sync::mpsc::Sender, time::Duration};

use slint::ModelRc;

use crate::{
    RadioWindow, Station, icons,
    media::{Artwork, Media, Players, Repeat, Request},
    system::{Action, Audio, Snapshot},
    tray::Icon,
};

pub(crate) const WIDTH: u32 = 460;
/// Everything above and below the list of stations, and one of its rows. Both match
/// `radio.slint`.
const HEIGHT_WITHOUT_STATIONS: u32 = 474;
const STATION_HEIGHT: u32 = 44;
/// The list scrolls if there are more.
const MAX_VISIBLE_STATIONS: usize = 4;
/// Wide enough for a widescreen picture that is cropped to the frame.
const ARTWORK_SIZE: u32 = 264;

/// The dial, in tenths of a megahertz. Stations only use odd ones, as in the game.
const DIAL_START: u32 = 870;
const DIAL_END: u32 = 1090;
const FIRST_FREQUENCY: u32 = 881;
const FREQUENCIES: u32 = 100;

pub(crate) fn height(players: &Players) -> u32 {
    // Limited to `MAX_VISIBLE_STATIONS`.
    let stations = players.list.len().clamp(1, MAX_VISIBLE_STATIONS) as u32;
    HEIGHT_WITHOUT_STATIONS + stations * STATION_HEIGHT
}

pub(crate) fn connect(radio: &RadioWindow, requests: &Sender<Request>, actions: &Sender<Action>) {
    let send = {
        let requests = requests.clone();
        move |request| {
            if requests.send(request).is_err() {
                eprintln!("rillway: the media controls have stopped");
            }
        }
    };
    let on_click = |request: Request| {
        let send = send.clone();
        move || send(request.clone())
    };
    radio.on_toggle(on_click(Request::Toggle));
    radio.on_previous(on_click(Request::Previous));
    radio.on_next(on_click(Request::Next));
    radio.on_toggle_shuffle(on_click(Request::ToggleShuffle));
    radio.on_cycle_repeat(on_click(Request::CycleRepeat));
    radio.on_seek({
        let send = send.clone();
        move |share| send(Request::Seek(share))
    });
    radio.on_tune(move |player| send(Request::Select(player.into())));
    let actions = actions.clone();
    radio.on_set_volume(move |share| {
        let action = Action::SetVolume((share * 100.0).round() as i32);
        if actions.send(action).is_err() {
            eprintln!("rillway: the volume control has stopped");
        }
    });
}

pub(crate) fn show(radio: &RadioWindow, players: &Players) {
    let Some(media) = players.current() else {
        return;
    };
    let stations: Vec<Station> = players
        .list
        .iter()
        .zip(frequencies(&players.list))
        .enumerate()
        .map(|(index, (media, frequency))| Station {
            player: media.player.as_str().into(),
            name: media.application.to_uppercase().into(),
            title: media.title.as_str().into(),
            frequency: format!("{}.{}", frequency / 10, frequency % 10).into(),
            dial: (frequency - DIAL_START) as f32 / (DIAL_END - DIAL_START) as f32,
            playing: media.playing,
            selected: index == players.selected,
        })
        .collect();
    if let Some(station) = stations.get(players.selected) {
        radio.set_station(station.clone());
    }
    radio.set_stations(ModelRc::from(stations.as_slice()));

    radio.set_artist(match (media.artist.as_str(), media.album.as_str()) {
        (artist, "") => artist.into(),
        ("", album) => album.into(),
        (artist, album) => format!("{artist}  /  {album}").into(),
    });
    radio.set_can_toggle(media.can_toggle);
    radio.set_can_go_back(media.can_go_back);
    radio.set_can_skip(media.can_skip);
    radio.set_can_seek(media.can_seek);
    radio.set_has_shuffle(media.shuffle.is_some());
    radio.set_shuffle(media.shuffle == Some(true));
    radio.set_has_repeat(media.repeat.is_some());
    radio.set_repeat(matches!(media.repeat, Some(Repeat::All | Repeat::Track)));
    radio.set_repeat_track(media.repeat == Some(Repeat::Track));
    radio.set_position(format_time(media.position).into());
    radio.set_length(media.length.map_or("LIVE".into(), format_time).into());
    radio.set_progress(media.length.map_or(1.0, |length| {
        media.position.div_duration_f32(length).min(1.0)
    }));
}

/// `scale` is the highest one of all outputs.
pub(crate) fn show_artwork(radio: &RadioWindow, artwork: Option<&Artwork>, scale: u32) {
    let image = artwork.and_then(|pixels| {
        let icon = Icon::Pixels {
            width: pixels.width(),
            height: pixels.height(),
            rgba: pixels.as_bytes().to_vec(),
        };
        icons::load(&icon, ARTWORK_SIZE * scale)
    });
    radio.set_has_cover(image.is_some());
    radio.set_cover(image.unwrap_or_default());
}

pub(crate) fn show_volume(radio: &RadioWindow, snapshot: &Snapshot) {
    radio.set_has_volume(snapshot.output.is_some());
    if let Some(Audio { percent, muted }) = snapshot.output {
        radio.set_volume(percent);
        radio.set_muted(muted);
    }
}

/// Every application keeps its frequency, unless another one already uses it.
fn frequencies(players: &[Media]) -> Vec<u32> {
    let mut used: Vec<u32> = Vec::with_capacity(players.len());
    for media in players {
        let hash = media.application.bytes().fold(7_u32, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u32::from(byte))
        });
        let frequency = (0..FREQUENCIES)
            .map(|offset| FIRST_FREQUENCY + hash.wrapping_add(offset) % FREQUENCIES * 2)
            .find(|frequency| !used.contains(frequency))
            .unwrap_or(FIRST_FREQUENCY);
        used.push(frequency);
    }
    used
}

fn format_time(time: Duration) -> String {
    let seconds = time.as_secs();
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::tests::player;

    #[test]
    fn stations_keep_their_own_frequency() {
        let alone = frequencies(&[player("Firefox", true)]);
        let among_others = frequencies(&[
            player("Firefox", true),
            player("Spotify", false),
            player("Firefox", false),
        ]);
        assert_eq!(alone[0], among_others[0]);
        assert_ne!(among_others[0], among_others[2]);
        for frequency in among_others {
            assert!((DIAL_START..DIAL_END).contains(&frequency) && frequency % 2 == 1);
        }
    }

    #[test]
    fn times_only_show_hours_if_there_are_any() {
        for (seconds, expected) in [(5, "0:05"), (605, "10:05"), (3_725, "1:02:05")] {
            assert_eq!(format_time(Duration::from_secs(seconds)), expected);
        }
    }
}
