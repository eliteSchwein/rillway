use std::sync::mpsc::Sender;

use slint::{Model, ModelRc, SharedString};

use crate::{
    DesktopCell, GpuReading, TopBar,
    gpu::Usage,
    hyprland::State,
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
        None => ("—".into(), false),
        Some(Wifi::Off) => ("OFF".into(), false),
        Some(Wifi::Disconnected) => ("ON".into(), false),
        Some(Wifi::Connected { signal: None }) => ("ON".into(), true),
        Some(Wifi::Connected {
            signal: Some(signal),
        }) => (percent(*signal), true),
    };
    bar.set_wired(snapshot.wired);
    bar.set_wifi_reading(reading);
    bar.set_wifi_active(active);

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

    let gpus: Vec<GpuReading> = snapshot
        .gpus
        .iter()
        .enumerate()
        .map(|(index, usage)| GpuReading {
            label: match snapshot.gpus.len() {
                1 => "GPU".into(),
                _ => format!("GPU{}", index + 1).into(),
            },
            reading: match usage {
                Usage::Percent(value) => percent(*value),
                Usage::Asleep => "OFF".into(),
                Usage::Unknown => "—".into(),
            },
            percent: match usage {
                Usage::Percent(value) => *value,
                Usage::Asleep | Usage::Unknown => 0,
            },
        })
        .collect();
    bar.set_gpus(ModelRc::from(gpus.as_slice()));
}

pub(crate) fn show_desktops(bar: &TopBar, state: &State, monitor: &str) {
    let desktops: Vec<DesktopCell> = state
        .desktops(monitor)
        .into_iter()
        .map(|desktop| DesktopCell {
            number: desktop.number,
            workspace: desktop.workspace,
            active: desktop.active,
            occupied: desktop.occupied,
        })
        .collect();
    // Replacing the model would restart the hover effects.
    if !bar.get_desktops().iter().eq(desktops.iter().cloned()) {
        bar.set_desktops(ModelRc::from(desktops.as_slice()));
    }
    let window = state.focused_window(monitor);
    bar.set_window_focused(window.is_some());
    // Otherwise keeps the name, which is still visible while it disappears.
    if let Some(window) = window {
        bar.set_focused_window(window.name.into());
    }
}

fn percent(value: i32) -> SharedString {
    format!("{value}%").into()
}
