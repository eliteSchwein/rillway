//! Usage of all graphics cards.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Usage {
    Percent(i32),
    /// Powered down to save energy. Asking its driver for the usage would wake it.
    Asleep,
    Unknown,
}

#[derive(Default)]
pub(crate) struct Sampler {
    /// The last idle time in milliseconds of each Intel graphics unit.
    idle: HashMap<PathBuf, (Instant, u64)>,
}

impl Sampler {
    /// Returns one entry per card, starting with the one used for booting.
    pub(crate) fn sample(&mut self) -> Vec<Usage> {
        let cards = cards();
        let needs_nvidia = cards
            .iter()
            .any(|card| card.driver == "nvidia" && !card.is_asleep());
        let nvidia = needs_nvidia.then(nvidia_usage).unwrap_or_default();
        cards
            .iter()
            .map(|card| {
                if card.is_asleep() {
                    return Usage::Asleep;
                }
                let percent = match card.driver.as_str() {
                    "nvidia" => find_nvidia(&nvidia, &card.slot),
                    "i915" | "xe" => self.intel_usage(card),
                    _ => read(&card.device.join("gpu_busy_percent")),
                };
                percent.map_or(Usage::Unknown, |percent| {
                    Usage::Percent(percent.clamp(0, 100))
                })
            })
            .collect()
    }

    /// Intel only exposes its counters to root, but anyone may read how long the units idled.
    fn intel_usage(&mut self, card: &Card) -> Option<i32> {
        let units = idle_files(&card.path);
        units
            .into_iter()
            .filter_map(|file| {
                let idle = read(&file)?;
                let now = Instant::now();
                let (since, previous) = self.idle.insert(file, (now, idle))?;
                let elapsed = now.duration_since(since).as_secs_f64() * 1000.0;
                busy_percent(idle.checked_sub(previous)?, elapsed)
            })
            .max()
    }
}

struct Card {
    path: PathBuf,
    device: PathBuf,
    driver: String,
    /// PCI address, for example `0000:01:00.0`.
    slot: String,
}

impl Card {
    fn is_asleep(&self) -> bool {
        fs::read_to_string(self.device.join("power/runtime_status"))
            .is_ok_and(|status| status.trim() == "suspended")
    }
}

fn cards() -> Vec<Card> {
    let mut cards: Vec<(bool, Card)> = fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            // Connectors are listed as well, for example `card0-DP-1`.
            let name = entry.file_name().into_string().ok()?;
            name.strip_prefix("card")?.parse::<u32>().ok()?;
            let path = entry.path();
            let device = fs::canonicalize(path.join("device")).ok()?;
            let driver = fs::canonicalize(device.join("driver")).ok()?;
            let boots = read::<u8>(&device.join("boot_vga")) == Some(1);
            let card = Card {
                driver: driver.file_name()?.to_str()?.to_owned(),
                slot: device.file_name()?.to_str()?.to_owned(),
                path,
                device,
            };
            Some((boots, card))
        })
        .collect();
    cards.sort_by(|(a_boots, a), (b_boots, b)| (b_boots, &a.slot).cmp(&(a_boots, &b.slot)));
    cards.into_iter().map(|(_, card)| card).collect()
}

/// The i915 driver lists units as `gt/gt*`, the xe driver as `device/tile*/gt*`.
fn idle_files(card: &Path) -> Vec<PathBuf> {
    let i915 = children(&card.join("gt"), "gt")
        .into_iter()
        .map(|unit| unit.join("rc6_residency_ms"));
    let xe = children(&card.join("device"), "tile")
        .into_iter()
        .flat_map(|tile| children(&tile, "gt"))
        .map(|unit| unit.join("gtidle/idle_residency_ms"));
    i915.chain(xe).filter(|file| file.is_file()).collect()
}

fn children(directory: &Path, prefix: &str) -> Vec<PathBuf> {
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(prefix))
        })
        .collect()
}

fn read<T: std::str::FromStr>(file: &Path) -> Option<T> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn busy_percent(idle: u64, elapsed: f64) -> Option<i32> {
    (elapsed > 0.0).then(|| (100.0 * (1.0 - idle as f64 / elapsed)).round().max(0.0) as i32)
}

fn nvidia_usage() -> Vec<(String, i32)> {
    let output = Command::new("nvidia-smi")
        .args([
            "--query-gpu=pci.bus_id,utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => {
            parse_nvidia(&String::from_utf8_lossy(&output.stdout))
        }
        // Shown as unknown, for example with the nouveau driver tools missing.
        _ => Vec::new(),
    }
}

fn parse_nvidia(output: &str) -> Vec<(String, i32)> {
    output
        .lines()
        .filter_map(|line| {
            let (slot, percent) = line.split_once(',')?;
            Some((slot.trim().to_lowercase(), percent.trim().parse().ok()?))
        })
        .collect()
}

/// `nvidia-smi` writes the PCI domain with eight digits, the kernel with four.
fn find_nvidia(usage: &[(String, i32)], slot: &str) -> Option<i32> {
    usage
        .iter()
        .find(|(candidate, _)| candidate.ends_with(slot))
        .map(|(_, percent)| *percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_cards_are_matched_by_slot() {
        let usage =
            parse_nvidia("00000000:01:00.0, 11\n00000000:0A:00.0, 97\n00000000:0B:00.0, [N/A]\n");
        assert_eq!(find_nvidia(&usage, "0000:01:00.0"), Some(11));
        assert_eq!(find_nvidia(&usage, "0000:0a:00.0"), Some(97));
        assert_eq!(find_nvidia(&usage, "0000:0b:00.0"), None);
        assert!(parse_nvidia("NVIDIA-SMI has failed").is_empty());
    }

    #[test]
    fn busy_time_is_the_time_that_was_not_idle() {
        assert_eq!(busy_percent(250, 1000.0), Some(75));
        // Both clocks are read at slightly different times.
        assert_eq!(busy_percent(1003, 1000.0), Some(0));
        assert_eq!(busy_percent(0, 0.0), None);
    }
}
