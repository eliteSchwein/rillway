//! Shows the measurements in the system window.

use std::{sync::mpsc::Sender, time::Duration};

use slint::{Model, SharedString};

use crate::{
    SystemConnection, SystemDrive, SystemGpu, SystemProgram, SystemWindow,
    gpu::{self, Usage},
    models,
    monitor::{Memory, Report, Request},
    status::Status,
};

/// Has room for several graphics cards and drives. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (460, 1200);

/// Each graph of the network covers at least this many bytes per second, so that it stays flat
/// while almost nothing is transferred.
const MIN_TRAFFIC: u64 = 50_000;

pub(crate) fn connect(window: &SystemWindow, requests: &Sender<Request>) {
    let requests = requests.clone();
    window.on_select_profile(move |profile| {
        if requests.send(Request::SelectProfile(profile)).is_err() {
            eprintln!("rillway: the system monitor has stopped");
        }
    });
}

/// Shows what is measured all the time.
pub(crate) fn show_status(window: &SystemWindow, status: &Status) {
    window.set_cpu_percent(status.cpu().unwrap_or_default());
    window.set_history(models::update(
        window.get_history(),
        status.cpu_history.percent_of(100),
    ));
    window.set_memory_history(models::update(
        window.get_memory_history(),
        status.memory_history.percent_of(100),
    ));

    let traffic = &status.traffic;
    let (down, up) = (traffic.down.max(), traffic.up.max());
    window.set_traffic_peak(format!("PEAK {}/S DOWN, {}/S UP", decimal(down), decimal(up)).into());
    window.set_down_history(models::update(
        window.get_down_history(),
        traffic.down.percent_of(down.max(MIN_TRAFFIC)),
    ));
    window.set_up_history(models::update(
        window.get_up_history(),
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
    window.set_connections(models::update(window.get_connections(), connections));
}

/// `readings` are those of the graphics cards in the bar.
pub(crate) fn show(
    window: &SystemWindow,
    report: &Report,
    readings: &[gpu::Reading],
    status: &Status,
) {
    if let Some(power) = &report.power {
        window.set_profile(power.active);
        let reason = power.degraded.as_deref().map(describe_degraded);
        window.set_slowed_down(reason.unwrap_or_default().into());
    }
    let profiles = report.power.as_ref().map(|power| power.available.clone());
    window.set_profiles(models::update(
        window.get_profiles(),
        profiles.unwrap_or_default(),
    ));

    window.set_processor(report.processor.to_uppercase().into());
    let mut details = Vec::new();
    details.extend(report.temperature.map(|degrees| format!("{degrees} °C")));
    details.extend(
        report
            .frequency
            .map(|kilohertz| format!("{:.1} GHZ", kilohertz as f64 / 1e6)),
    );
    window.set_cpu_detail(details.join("   ").into());
    window.set_cores(models::update(window.get_cores(), report.cores.clone()));

    window.set_memory_percent(percent(report.memory));
    window.set_memory_detail(of_total(report.memory));
    window.set_swap_percent(percent(report.swap));
    window.set_swap_detail(of_total(report.swap));
    window.set_has_swap(report.swap.total > 0);

    let gpus = report
        .gpus
        .iter()
        .enumerate()
        .map(|(index, details)| {
            let reading = readings.get(index);
            let usage = reading.map_or(Usage::Unknown, |reading| reading.usage);
            let power = reading.and_then(|reading| reading.power);
            let history = status.gpu_histories.get(index).cloned().unwrap_or_default();
            // Reuses the graphs of the card, as `models::update` does with lists.
            let old = window.get_gpus().row_data(index).unwrap_or_default();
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
                history: models::update(old.history, history.usage.percent_of(100)),
                has_power: power.is_some(),
                power: power
                    .map(|power| format!("{} / {} W", power.watts, power.limit))
                    .unwrap_or_default()
                    .into(),
                power_history: models::update(
                    old.power_history,
                    history
                        .power
                        .percent_of(power.map_or(0, |power| power.limit)),
                ),
                has_memory: details.memory.is_some(),
                memory_percent: details.memory.map(percent).unwrap_or_default(),
                memory: details.memory.map(of_total).unwrap_or_default(),
            }
        })
        .collect();
    window.set_gpus(models::update(window.get_gpus(), gpus));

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
        .collect();
    window.set_drives(models::update(window.get_drives(), drives));

    let programs = report
        .programs
        .iter()
        .map(|program| SystemProgram {
            name: program.name.as_str().into(),
            cpu: format!("{:.1}%", program.cpu).into(),
            memory: binary(program.memory).into(),
        })
        .collect();
    window.set_programs(models::update(window.get_programs(), programs));
    window.set_uptime(format_uptime(report.uptime).into());
}

/// The reasons that power-profiles-daemon knows are written like `lap-detected`.
fn describe_degraded(reason: &str) -> String {
    format!("SLOWED DOWN: {}", reason.replace('-', " ").to_uppercase())
}

fn percent(memory: Memory) -> i32 {
    (100.0 * memory.used as f64 / memory.total.max(1) as f64).round() as i32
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

fn format_uptime(time: Duration) -> String {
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
    fn uptime_drops_minutes_after_a_day() {
        assert_eq!(format_uptime(Duration::from_secs(8_580)), "2 H 23 MIN");
        assert_eq!(format_uptime(Duration::from_secs(180_000)), "2 D 2 H");
    }

    #[test]
    fn missing_memory_is_not_full() {
        assert_eq!(percent(Memory::default()), 0);
        assert_eq!(percent(Memory { used: 1, total: 3 }), 33);
    }
}
