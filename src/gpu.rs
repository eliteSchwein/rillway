//! Usage of all graphics cards.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};

use crate::monitor::Memory;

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

/// What a card reports besides its usage. Nothing is known about sleeping ones.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Details {
    pub(crate) name: String,
    /// In degrees Celsius.
    pub(crate) temperature: Option<i32>,
    /// In watts.
    pub(crate) power: Option<i32>,
    /// `None` for cards that use the memory of the computer.
    pub(crate) memory: Option<Memory>,
}

/// The names of the cards that were already looked up, by their slot.
pub(crate) type Names = HashMap<String, String>;

/// Returns one entry per card, in the same order as `Sampler::sample`.
pub(crate) fn details(names: &mut Names) -> Vec<Details> {
    let cards = cards();
    let needs_nvidia = cards
        .iter()
        .any(|card| card.driver == "nvidia" && !card.is_asleep());
    let nvidia = needs_nvidia.then(nvidia_details).unwrap_or_default();
    cards
        .iter()
        .map(|card| {
            let name = names
                .entry(card.slot.clone())
                .or_insert_with(|| card.name())
                .clone();
            let details = if card.is_asleep() {
                Details::default()
            } else if card.driver == "nvidia" {
                parse_nvidia_details(&nvidia, &card.slot).unwrap_or_default()
            } else {
                card.details()
            };
            Details { name, ..details }
        })
        .collect()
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

    /// Looks into the list of devices, which does not wake the card.
    fn name(&self) -> String {
        let id = |file| {
            let id = fs::read_to_string(self.device.join(file)).unwrap_or_default();
            id.trim().trim_start_matches("0x").to_owned()
        };
        DEVICE_LISTS
            .iter()
            .find_map(|list| {
                let list = fs::read(list).ok()?;
                find_name(
                    &String::from_utf8_lossy(&list),
                    &id("vendor"),
                    &id("device"),
                )
            })
            .unwrap_or_else(|| format!("{} graphics", self.driver))
    }

    /// As reported by the drivers in the kernel.
    fn details(&self) -> Details {
        let sensor = children(&self.device.join("hwmon"), "hwmon").pop();
        let measure = |file: &str| read::<i64>(&sensor.as_ref()?.join(file));
        let bytes = |file: &str| read::<u64>(&self.device.join(file));
        Details {
            name: String::new(),
            temperature: measure("temp1_input").map(|value| (value / 1000) as i32),
            power: measure("power1_average").map(|value| (value / 1_000_000) as i32),
            memory: bytes("mem_info_vram_used")
                .zip(bytes("mem_info_vram_total"))
                .map(|(used, total)| Memory { used, total }),
        }
    }
}

/// Where distributions keep the names of all PCI devices.
const DEVICE_LISTS: [&str; 2] = ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids"];

/// Returns the name for customers, which is in brackets: `AD102 [GeForce RTX 4090]`.
fn find_name(list: &str, vendor: &str, device: &str) -> Option<String> {
    let name = list
        .lines()
        .skip_while(|line| !line.starts_with(vendor) || vendor.is_empty())
        .skip(1)
        // The devices of a vendor are indented.
        .take_while(|line| line.starts_with('\t') || line.starts_with('#'))
        .find_map(|line| {
            line.strip_prefix('\t')?
                .strip_prefix(device)?
                .strip_prefix("  ")
        })?;
    let short = name
        .split_once('[')
        .and_then(|(_, name)| name.split(']').next());
    Some(short.unwrap_or(name).trim().to_owned())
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
    parse_nvidia(&query_nvidia("utilization.gpu"))
}

fn nvidia_details() -> String {
    query_nvidia("temperature.gpu,power.draw,memory.used,memory.total")
}

/// Every line starts with the slot. Empty if `nvidia-smi` is missing or fails.
fn query_nvidia(values: &str) -> String {
    let output = Command::new("nvidia-smi")
        .arg(format!("--query-gpu=pci.bus_id,{values}"))
        .arg("--format=csv,noheader,nounits")
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout).into(),
        _ => String::new(),
    }
}

/// The values of older cards can be missing.
fn parse_nvidia_details(output: &str, slot: &str) -> Option<Details> {
    let mut fields = output.lines().find_map(|line| {
        let (candidate, values) = line.split_once(',')?;
        candidate.trim().to_lowercase().ends_with(slot).then(|| {
            values
                .split(',')
                .map(|value| value.trim().parse::<f64>().ok())
        })
    })?;
    let mut next = || fields.next().flatten();
    let (temperature, power, used, total) = (next(), next(), next(), next());
    // In mebibytes.
    let bytes = |value: f64| value as u64 * 1024 * 1024;
    Some(Details {
        name: String::new(),
        temperature: temperature.map(|value| value.round() as i32),
        power: power.map(|value| value.round() as i32),
        memory: used.zip(total).map(|(used, total)| Memory {
            used: bytes(used),
            total: bytes(total),
        }),
    })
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

    #[test]
    fn names_are_found_by_vendor_and_device() {
        let list = "# list\n1000  Other\n\t2684  Wrong [Wrong]\n\
            10de  NVIDIA Corporation\n\t2204  GA102 [GeForce RTX 3090]\n\
            \t\t2684 1111  Board\n\t2684  AD102 [GeForce RTX 4090]\n\t3000  Plain name\n\
            8086  Intel Corporation\n\ta780  Raptor Lake-S GT1 [UHD Graphics 770]\n";
        let find = |vendor, device| find_name(list, vendor, device);
        assert_eq!(find("10de", "2684").as_deref(), Some("GeForce RTX 4090"));
        assert_eq!(find("8086", "a780").as_deref(), Some("UHD Graphics 770"));
        assert_eq!(find("10de", "3000").as_deref(), Some("Plain name"));
        assert_eq!(find("10de", "a780"), None);
        assert_eq!(find("", ""), None);
    }

    #[test]
    fn nvidia_details_can_be_incomplete() {
        let output = "00000000:01:00.0, 42, 101.51, 5484, 24564\n\
            00000000:0A:00.0, 50, [N/A], [N/A], [N/A]\n";
        let mebibyte = 1024 * 1024;
        assert_eq!(
            parse_nvidia_details(output, "0000:01:00.0"),
            Some(Details {
                name: String::new(),
                temperature: Some(42),
                power: Some(102),
                memory: Some(Memory {
                    used: 5484 * mebibyte,
                    total: 24564 * mebibyte
                }),
            })
        );
        assert_eq!(
            parse_nvidia_details(output, "0000:0a:00.0"),
            Some(Details {
                temperature: Some(50),
                ..Details::default()
            })
        );
        assert_eq!(parse_nvidia_details("", "0000:01:00.0"), None);
    }
}
