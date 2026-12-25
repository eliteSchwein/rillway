use std::{collections::VecDeque, fs};

use chrono::{DateTime, Local};
use slint::{ModelRc, SharedString};

use crate::TopBar;

/// The latest readings, which every bar shows.
#[derive(Default)]
pub(crate) struct Status {
    time: DateTime<Local>,
    cpu: Option<i32>,
    memory: Option<i32>,
    previous_cpu: Option<CpuTimes>,
    /// The latest usages of the processor.
    history: VecDeque<i32>,
}

/// How many seconds the history covers. Fills the width of the graph in `system.slint`.
const HISTORY: usize = 61;

/// The counters of one processor, or of all together.
#[derive(Clone, Copy)]
pub(crate) struct CpuTimes {
    pub(crate) total: u64,
    idle: u64,
}

impl CpuTimes {
    /// Reads a line of `/proc/stat`.
    pub(crate) fn parse(line: &str) -> Option<Self> {
        // The guest counters, after steal time, are already included in user and nice time.
        let mut counters = [0; 8];
        for (counter, value) in counters.iter_mut().zip(line.split_whitespace().skip(1)) {
            *counter = value.parse::<u64>().ok()?;
        }
        Some(Self {
            total: counters.iter().sum(),
            idle: counters[3] + counters[4],
        })
    }

    /// In percent.
    pub(crate) fn usage_since(self, previous: Self) -> Option<i32> {
        let elapsed = self.total.checked_sub(previous.total)?;
        let idle = self.idle.saturating_sub(previous.idle).min(elapsed);
        percentage(elapsed - idle, elapsed)
    }
}

impl Status {
    pub(crate) fn read(&mut self) {
        self.time = Local::now();
        self.cpu = self.cpu_usage();
        self.memory = memory_usage();
        if self.history.len() == HISTORY {
            self.history.pop_front();
        }
        self.history.push_back(self.cpu.unwrap_or_default());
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
        let times = CpuTimes::parse(stat.lines().next()?)?;
        times.usage_since(self.previous_cpu.replace(times)?)
    }

    pub(crate) fn cpu(&self) -> Option<i32> {
        self.cpu
    }

    /// Always has the same length, so that the graph grows from the right.
    pub(crate) fn history(&self) -> Vec<i32> {
        let missing = HISTORY - self.history.len();
        std::iter::repeat_n(0, missing)
            .chain(self.history.iter().copied())
            .collect()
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
    let total = memory_value(&meminfo, "MemTotal:")?;
    let available = memory_value(&meminfo, "MemAvailable:")?;
    percentage(total.saturating_sub(available), total)
}

/// Reads a line of `/proc/meminfo`, in kibibytes.
pub(crate) fn memory_value(meminfo: &str, key: &str) -> Option<u64> {
    meminfo
        .lines()
        .find_map(|line| line.strip_prefix(key))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

fn percentage(used: u64, total: u64) -> Option<i32> {
    (total > 0).then(|| (100.0 * used as f64 / total as f64).round() as i32)
}

fn format_percent(value: Option<i32>) -> slint::SharedString {
    value.map_or_else(|| "—".into(), |percent| format!("{percent}%").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_the_time_that_was_not_idle() {
        let read = |line| CpuTimes::parse(line).unwrap();
        let before = read("cpu0 10 0 10 70 10 0 0 0 5 5");
        let after = read("cpu0 30 0 20 130 20 0 0 0 9 9");
        assert_eq!(after.usage_since(before), Some(30));
        assert_eq!(after.usage_since(after), None);
        assert_eq!(before.usage_since(after), None);
        assert!(CpuTimes::parse("cpu x").is_none());
    }

    #[test]
    fn history_keeps_its_length() {
        let mut status = Status::default();
        assert_eq!(status.history(), [0; HISTORY]);
        status.history.push_back(7);
        assert_eq!(status.history().len(), HISTORY);
        assert_eq!(status.history().last(), Some(&7));
        for _ in 0..2 * HISTORY {
            status.read();
        }
        assert_eq!(status.history().len(), HISTORY);
    }
}
