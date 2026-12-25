//! Shows the measurements in the system window.

use std::time::Duration;

use slint::SharedString;

use crate::{
    SystemConnection, SystemDrive, SystemGpu, SystemProgram, SystemWindow,
    gpu::Usage,
    models,
    monitor::{Memory, Report},
    status::Status,
};

/// Has room for several graphics cards and drives. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (460, 900);

/// Shows what the bar measures all the time as well.
pub(crate) fn show_status(window: &SystemWindow, status: &Status) {
    window.set_cpu_percent(status.cpu().unwrap_or_default());
    window.set_history(models::update(window.get_history(), status.history()));
}

/// `usages` are those of the graphics cards in the bar.
pub(crate) fn show(window: &SystemWindow, report: &Report, usages: &[Usage]) {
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
            let usage = usages.get(index).copied().unwrap_or(Usage::Unknown);
            let mut texts = Vec::new();
            texts.extend(details.temperature.map(|degrees| format!("{degrees} °C")));
            texts.extend(details.power.map(|watts| format!("{watts} W")));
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
                detail: texts.join("   ").into(),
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

    let connections = report
        .connections
        .iter()
        .map(|connection| SystemConnection {
            name: connection.name.to_uppercase().into(),
            down: format!("{}/S", decimal(connection.down)).into(),
            up: format!("{}/S", decimal(connection.up)).into(),
        })
        .collect();
    window.set_connections(models::update(window.get_connections(), connections));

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
