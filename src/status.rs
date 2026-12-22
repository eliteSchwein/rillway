use std::fs;

use chrono::{DateTime, Local};
use slint::{ModelRc, SharedString};

use crate::TopBar;

/// The latest readings, which every bar shows.
#[derive(Default)]
pub(crate) struct Status {
    time: DateTime<Local>,
    cpu: Option<i32>,
    memory: Option<i32>,
    previous_cpu: Option<(u64, u64)>,
}

impl Status {
    pub(crate) fn read(&mut self) {
        self.time = Local::now();
        self.cpu = self.cpu_usage();
        self.memory = memory_usage();
    }

    pub(crate) fn show(&self, bar: &TopBar) {
        let time = |format| self.time.format(format).to_string().to_uppercase();
        bar.set_clock(glyphs(&time("%H:%M:%S")));
        bar.set_date(time("%d %b").into());
        bar.set_weekday(time("%a").into());

        bar.set_cpu_percent(self.cpu.unwrap_or_default());
        bar.set_memory_percent(self.memory.unwrap_or_default());
        bar.set_cpu_reading(format_percent(self.cpu));
        bar.set_memory_reading(format_percent(self.memory));
    }

    fn cpu_usage(&mut self) -> Option<i32> {
        let stat = fs::read_to_string("/proc/stat").ok()?;
        // The guest counters, after steal time, are already included in user and nice time.
        let mut counters = [0; 8];
        for (counter, value) in counters
            .iter_mut()
            .zip(stat.lines().next()?.split_whitespace().skip(1))
        {
            *counter = value.parse::<u64>().ok()?;
        }
        let total = counters.iter().sum::<u64>();
        let idle = counters[3] + counters[4];
        let (previous_total, previous_idle) = self.previous_cpu.replace((total, idle))?;
        let elapsed = total.checked_sub(previous_total)?;
        let idle_elapsed = idle.saturating_sub(previous_idle).min(elapsed);
        percentage(elapsed - idle_elapsed, elapsed)
    }
}

/// Splits text so that each character gets a fixed-width cell. The font's digits differ in
/// width, which would make the clock shift every second.
pub(crate) fn glyphs(text: &str) -> ModelRc<SharedString> {
    let glyphs: Vec<SharedString> = text.chars().map(Into::into).collect();
    ModelRc::from(glyphs.as_slice())
}

fn memory_usage() -> Option<i32> {
    let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
    let read = |key| -> Option<u64> {
        meminfo
            .lines()
            .find_map(|line| line.strip_prefix(key))?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    };
    let total = read("MemTotal:")?;
    let available = read("MemAvailable:")?;
    percentage(total.saturating_sub(available), total)
}

fn percentage(used: u64, total: u64) -> Option<i32> {
    (total > 0).then(|| (100.0 * used as f64 / total as f64).round() as i32)
}

fn format_percent(value: Option<i32>) -> slint::SharedString {
    value.map_or_else(|| "—".into(), |percent| format!("{percent}%").into())
}
