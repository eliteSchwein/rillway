//! Shows the measurements in the system window and the dashboards.

use std::{sync::mpsc::Sender, time::Duration};

use slint::{Model, SharedString};

use crate::{
    PowerProfile, SystemBattery, SystemConnection, SystemDrive, SystemGpu, SystemProgram,
    SystemState, SystemWindow,
    battery::{self, Battery, State, Summary},
    gpu::Usage,
    models,
    monitor::{Memory, Report, Request},
    status::Status,
    system::Snapshot,
};

/// Has room for several graphics cards and drives. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (460, 1200);

/// Each graph of the network covers at least this many bytes per second, so that it stays flat
/// while almost nothing is transferred.
const MIN_TRAFFIC: u64 = 50_000;

/// From here on, a percentage is a warning. `Levels` in `system.slint` has to use the same.
const HIGH: i32 = 85;

pub(crate) fn connect(window: &SystemWindow, requests: &Sender<Request>) {
    let requests = requests.clone();
    window.on_select_profile(move |profile| {
        if requests.send(Request::SelectProfile(profile)).is_err() {
            eprintln!("rillway: the system monitor has stopped");
        }
    });
}

/// Shows what is measured all the time.
pub(crate) fn show_status(state: &SystemState, status: &Status) {
    state.set_cpu_percent(status.cpu().unwrap_or_default());
    state.set_history(models::update(
        state.get_history(),
        status.cpu_history.percent_of(100),
    ));
    state.set_history_peak(status.cpu_history.max() as i32);
    let traffic = &status.traffic;
    let (down, up) = (traffic.down.max(), traffic.up.max());
    state.set_traffic_peak(format!("PEAK {}/S DOWN, {}/S UP", decimal(down), decimal(up)).into());
    state.set_down_history(models::update(
        state.get_down_history(),
        traffic.down.percent_of(down.max(MIN_TRAFFIC)),
    ));
    state.set_up_history(models::update(
        state.get_up_history(),
        traffic.up.percent_of(up.max(MIN_TRAFFIC)),
    ));
    let connections = traffic
        .connections
        .iter()
        .map(|connection| SystemConnection {
            name: connection.name.to_uppercase().into(),
            down: format!("{}/S", decimal(connection.down)).into(),
            up: format!("{}/S", decimal(connection.up)).into(),
        })
        .collect();
    state.set_connections(models::update(state.get_connections(), connections));
}

pub(crate) fn show(state: &SystemState, report: &Report, snapshot: &Snapshot) {
    if let Some(power) = &report.power {
        let position = power
            .available
            .iter()
            .position(|profile| *profile == power.active);
        state.set_profile(position.unwrap_or_default() as i32);
        let reason = power.degraded.as_deref().map(describe_degraded);
        state.set_slowed_down(reason.unwrap_or_default().into());
    }
    let profiles = report.power.as_ref().map(|power| power.available.clone());
    let profiles = profiles.unwrap_or_default();
    let names = profiles.iter().map(|profile| match profile {
        PowerProfile::PowerSaver => "POWER SAVER".into(),
        PowerProfile::Balanced => "BALANCED".into(),
        PowerProfile::Performance => "PERFORMANCE".into(),
    });
    state.set_profile_names(models::update(state.get_profile_names(), names.collect()));
    state.set_profiles(models::update(state.get_profiles(), profiles));

    let summary = battery::summarize(&snapshot.batteries);
    state.set_battery_note(
        summary
            .map(|summary| describe(&summary))
            .unwrap_or_default()
            .into(),
    );
    let current_batteries = state.get_batteries();
    state.set_battery_low(battery::visible(&snapshot.batteries).any(Battery::is_low));
    let batteries = battery::visible(&snapshot.batteries)
        .enumerate()
        .map(|(index, battery)| {
            let current_history = current_batteries
                .row_data(index)
                .filter(|row| row.name.as_str() == battery.name)
                .map(|row| row.history)
                .unwrap_or_default();
            SystemBattery {
                name: battery.name.as_str().into(),
                percent: battery.percent,
                detail: battery_detail(battery).into(),
                low: battery.is_low(),
                history: models::update(current_history, battery.history.clone()),
            }
        })
        .collect();
    state.set_batteries(models::update(current_batteries, batteries));

    state.set_processor(report.processor.to_uppercase().into());
    let temperature = report.temperature.map(|degrees| format!("{degrees} °C"));
    let frequency = report
        .frequency
        .map(|kilohertz| format!("{:.1} GHZ", kilohertz as f64 / 1e6));
    let details: Vec<&str> = [&temperature, &frequency]
        .into_iter()
        .filter_map(Option::as_deref)
        .collect();
    state.set_cpu_detail(details.join("   ").into());
    let or_unknown = |value: Option<String>| value.unwrap_or_else(|| "—".into()).into();
    state.set_cpu_temperature(or_unknown(temperature));
    state.set_cpu_frequency(or_unknown(frequency));

    state.set_memory_percent(percent(report.memory));
    state.set_memory_detail(of_total(report.memory));
    state.set_swap_percent(percent(report.swap));
    state.set_swap_detail(of_total(report.swap));
    state.set_has_swap(report.swap.total > 0);

    let gpus = report
        .gpus
        .iter()
        .enumerate()
        .map(|(index, details)| {
            let reading = snapshot.gpus.get(index);
            let usage = reading.map_or(Usage::Unknown, |reading| reading.usage);
            let power = reading.and_then(|reading| reading.power);
            SystemGpu {
                name: details.name.to_uppercase().into(),
                reading: match usage {
                    Usage::Percent(percent) => format!("{percent}%").into(),
                    Usage::Asleep => "OFF".into(),
                    Usage::Unknown => "—".into(),
                },
                percent: match usage {
                    Usage::Percent(percent) => percent,
                    Usage::Asleep | Usage::Unknown => 0,
                },
                detail: details
                    .temperature
                    .map(|degrees| format!("{degrees} °C"))
                    .unwrap_or_default()
                    .into(),
                has_power: power.is_some(),
                power: power
                    .map(|power| format!("{} / {} W", power.watts, power.limit))
                    .unwrap_or_default()
                    .into(),
                power_percent: power
                    .map(|power| share(power.watts, power.limit))
                    .unwrap_or_default(),
                has_memory: details.memory.is_some(),
                memory_percent: details.memory.map(percent).unwrap_or_default(),
                memory: details.memory.map(of_total).unwrap_or_default(),
            }
        })
        .collect::<Vec<_>>();
    state.set_gpu_overloaded(gpus.iter().any(|gpu| {
        [gpu.percent, gpu.power_percent, gpu.memory_percent]
            .iter()
            .any(|percent| *percent >= HIGH)
    }));
    state.set_gpus(models::update(state.get_gpus(), gpus));

    let drives = report
        .drives
        .iter()
        .map(|drive| SystemDrive {
            name: drive.path.as_str().into(),
            percent: percent(Memory {
                used: drive.used,
                total: drive.used + drive.available,
            }),
            free: format!("{} FREE", decimal(drive.available)).into(),
        })
        .collect::<Vec<_>>();
    state.set_drive_full(drives.iter().any(|drive| drive.percent >= HIGH));
    state.set_drives(models::update(state.get_drives(), drives));

    let programs = report
        .programs
        .iter()
        .map(|program| SystemProgram {
            name: program.name.as_str().into(),
            cpu: format!("{:.1}%", program.cpu).into(),
            memory: binary(program.memory).into(),
        })
        .collect();
    state.set_programs(models::update(state.get_programs(), programs));
    state.set_uptime(format_duration(report.uptime).into());
}

fn describe(batteries: &Summary) -> String {
    let time = batteries.remaining.map(format_duration);
    match (batteries.state, time) {
        (State::Discharging, Some(time)) => format!("{time} LEFT"),
        (State::Discharging, None) => "ON BATTERY".into(),
        (State::Charging, Some(time)) => format!("FULL IN {time}"),
        (State::Charging, None) => "CHARGING".into(),
        (State::Full, _) => "FULL".into(),
        (State::Idle, _) => "PLUGGED IN".into(),
    }
}

fn battery_detail(battery: &Battery) -> String {
    let watts = |power: u64| format!("{:.1} W", power as f64 / 1e6);
    let power = battery.power.map(watts).unwrap_or_default();
    match battery.state {
        State::Charging => format!("+ {power}"),
        State::Discharging => power,
        State::Full => "FULL".into(),
        State::Idle => "NOT IN USE".into(),
    }
}

/// The reasons that power-profiles-daemon knows are written like `lap-detected`.
fn describe_degraded(reason: &str) -> String {
    format!("SLOWED DOWN: {}", reason.replace('-', " ").to_uppercase())
}

fn percent(memory: Memory) -> i32 {
    share(memory.used, memory.total)
}

/// In percent.
fn share(part: u64, total: u64) -> i32 {
    (100.0 * part as f64 / total.max(1) as f64).round() as i32
}

fn of_total(memory: Memory) -> SharedString {
    let gibibytes = |bytes: u64| bytes as f64 / f64::from(1 << 30);
    let (used, total) = (gibibytes(memory.used), gibibytes(memory.total));
    format!("{used:.1} / {total:.1} GIB").into()
}

/// As drives and connections are usually labeled.
fn decimal(bytes: u64) -> String {
    scaled(bytes, 1000.0, ["B", "KB", "MB", "GB", "TB"])
}

fn binary(bytes: u64) -> String {
    scaled(bytes, 1024.0, ["B", "KIB", "MIB", "GIB", "TIB"])
}

fn scaled(bytes: u64, step: f64, units: [&str; 5]) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    // The rounded number must not reach the next unit.
    while value.round() >= step && unit + 1 < units.len() {
        value /= step;
        unit += 1;
    }
    let digits = usize::from(unit > 0 && value < 9.95);
    format!("{value:.digits$} {}", units[unit])
}

fn format_duration(time: Duration) -> String {
    let minutes = time.as_secs() / 60;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    if days > 0 {
        format!("{days} D {hours} H")
    } else {
        format!("{hours} H {minutes} MIN")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_have_at_most_three_digits() {
        for (bytes, text) in [
            (0, "0 B"),
            (999, "999 B"),
            (1_500, "1.5 KB"),
            (99_600, "100 KB"),
            (999_600, "1.0 MB"),
            (505_000_000_000, "505 GB"),
            (3_600_000_000_000, "3.6 TB"),
        ] {
            assert_eq!(decimal(bytes), text);
        }
        assert_eq!(binary(1536), "1.5 KIB");
    }

    #[test]
    fn durations_drop_minutes_after_a_day() {
        assert_eq!(format_duration(Duration::from_secs(8_580)), "2 H 23 MIN");
        assert_eq!(format_duration(Duration::from_secs(180_000)), "2 D 2 H");
    }

    #[test]
    fn missing_memory_is_not_full() {
        assert_eq!(percent(Memory::default()), 0);
        assert_eq!(percent(Memory { used: 1, total: 3 }), 33);
    }

    #[test]
    fn batteries_are_described() {
        let describe = |state, remaining| {
            describe(&Summary {
                percent: 50,
                state,
                remaining,
            })
        };
        let time = Some(Duration::from_secs(4500));
        assert_eq!(describe(State::Discharging, time), "1 H 15 MIN LEFT");
        assert_eq!(describe(State::Charging, time), "FULL IN 1 H 15 MIN");
        assert_eq!(describe(State::Discharging, None), "ON BATTERY");
        assert_eq!(describe(State::Idle, None), "PLUGGED IN");
    }
}
