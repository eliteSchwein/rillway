use std::sync::mpsc::Sender;

use slint::SharedString;

use crate::{
    TopBar,
    system::{Action, Audio, Bluetooth, Snapshot, Wifi},
};

pub(crate) fn connect(bar: &TopBar, actions: Sender<Action>) {
    bar.on_nudge_volume(move |change| {
        let action = Action::NudgeVolume(change);
        if actions.send(action).is_err() {
            eprintln!("rillway: {action:?} failed: the system thread has stopped");
        }
    });
}

pub(crate) fn show(bar: &TopBar, snapshot: &Snapshot) {
    let (reading, active) = match &snapshot.wifi {
        _ if snapshot.wired => ("LAN".into(), true),
        None => ("—".into(), false),
        Some(Wifi::Off) => ("OFF".into(), false),
        Some(Wifi::Disconnected) => ("ON".into(), false),
        Some(Wifi::Connected { signal: None }) => ("ON".into(), true),
        Some(Wifi::Connected {
            signal: Some(signal),
        }) => (percent(*signal), true),
    };
    bar.set_wired(snapshot.wired);
    bar.set_network_reading(reading);
    bar.set_network_active(active);

    let (reading, active) = match &snapshot.bluetooth {
        None => ("—".into(), false),
        Some(Bluetooth::Off) => ("OFF".into(), false),
        Some(Bluetooth::On { connections: 0 }) => ("ON".into(), false),
        Some(Bluetooth::On { connections }) => (connections.to_string().into(), true),
    };
    bar.set_bluetooth_reading(reading);
    bar.set_bluetooth_active(active);

    let (reading, active) = match &snapshot.output {
        None => ("—".into(), false),
        Some(Audio { muted: true, .. }) => ("MUTE".into(), false),
        Some(audio) => (percent(audio.percent), true),
    };
    bar.set_audio_reading(reading);
    bar.set_audio_active(active);
    bar.set_muted(snapshot.output.as_ref().is_some_and(|audio| audio.muted));
}

fn percent(value: i32) -> SharedString {
    format!("{value}%").into()
}
