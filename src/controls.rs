use std::sync::mpsc::Sender;

use slint::{Model, ModelRc, SharedString};

use crate::{
    DesktopCell, GpuReading, TopBar,
    battery::{self, State as BatteryState},
    gpu::Usage,
    hyprland::State,
    system::{Action, Audio, Bluetooth, Snapshot, Wifi},
};

pub(crate) fn connect(bar: &TopBar, actions: Sender<Action>) {
    bar.on_nudge_volume(move |change| {
        if actions.send(Action::NudgeVolume(change)).is_err() {
            eprintln!("rillway: could not change the volume: the system thread has stopped");
        }
    });
}

pub(crate) fn show(bar: &TopBar, snapshot: &Snapshot) {
    bar.set_has_screen_share_privacy(snapshot.display_effects.screen_share_privacy.is_some());
    bar.set_screen_share_privacy(snapshot.display_effects.screen_share_privacy == Some(true));
    let (reading, active) = match &snapshot.wifi {
        None => ("—".into(), false),
        // The symbol tells these apart.
        Some(Wifi::Off | Wifi::Disconnected) => (SharedString::default(), false),
        Some(Wifi::Connected { signal: None }) => (SharedString::default(), true),
        Some(Wifi::Connected {
            signal: Some(signal),
        }) => (percent(*signal), true),
    };
    bar.set_has_ethernet(snapshot.wired.is_some());
    bar.set_wired(snapshot.wired == Some(true));
    bar.set_vpn(snapshot.vpn);
    bar.set_wifi_reading(reading);
    bar.set_wifi_active(active);
    bar.set_wifi_off(snapshot.wifi == Some(Wifi::Off));

    let (reading, active) = match &snapshot.bluetooth {
        None => ("—".into(), false),
        Some(Bluetooth::Off | Bluetooth::On { connections: 0 }) => (SharedString::default(), false),
        Some(Bluetooth::On { connections }) => (connections.to_string().into(), true),
    };
    bar.set_bluetooth_reading(reading);
    bar.set_bluetooth_active(active);
    bar.set_bluetooth_off(snapshot.bluetooth == Some(Bluetooth::Off));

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
        .map(|(index, gpu)| GpuReading {
            label: match snapshot.gpus.len() {
                1 => "GPU".into(),
                _ => format!("GPU{}", index + 1).into(),
            },
            reading: match gpu.usage {
                Usage::Percent(value) => percent(value),
                Usage::Asleep => "OFF".into(),
                Usage::Unknown => "—".into(),
            },
            percent: match gpu.usage {
                Usage::Percent(value) => value,
                Usage::Asleep | Usage::Unknown => 0,
            },
        })
        .collect();
    bar.set_gpus(ModelRc::from(gpus.as_slice()));

    let battery = battery::summarize(&snapshot.batteries);
    bar.set_has_battery(battery.is_some());
    if let Some(battery) = battery {
        bar.set_battery_percent(battery.percent);
        bar.set_battery_reading(percent(battery.percent));
        bar.set_battery_charging(battery.state == BatteryState::Charging);
        bar.set_battery_low(battery.is_low());
    }
}

/// Returns whether the cells were replaced, which ends hovering without an event.
pub(crate) fn show_desktops(bar: &TopBar, state: &State, monitor: &str) -> bool {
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
    let shown = bar.get_desktops();
    let is_same_length = shown.row_count() == desktops.len();
    if is_same_length {
        // Keeps the cells, and with them the hover effects.
        for (index, desktop) in desktops.into_iter().enumerate() {
            if shown.row_data(index).as_ref() != Some(&desktop) {
                shown.set_row_data(index, desktop);
            }
        }
    } else {
        bar.set_desktops(ModelRc::from(desktops.as_slice()));
    }
    !is_same_length
}

fn percent(value: i32) -> SharedString {
    format!("{value}%").into()
}
