//! Measures what keeps the computer busy, for the system window.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

use crate::{
    gpu,
    status::{CpuTimes, memory_value},
};

const INTERVAL: Duration = Duration::from_secs(1);
/// The time between the first two measurements, of which only the difference tells something.
const FIRST_INTERVAL: Duration = Duration::from_millis(250);
/// Drives fill up slowly.
const DRIVES_INTERVAL: Duration = Duration::from_secs(10);
/// The names of the sensors in processors.
const CPU_SENSORS: [&str; 4] = ["coretemp", "k10temp", "zenpower", "cpu_thermal"];
/// These run the programs of others, whose names tell more.
const INTERPRETERS: [&str; 9] = [
    "python", "electron", "node", "bash", "sh", "perl", "ruby", "java", "wine",
];
pub(crate) const MAX_PROGRAMS: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Memory {
    pub(crate) used: u64,
    pub(crate) total: u64,
}

#[derive(Debug, PartialEq)]
pub(crate) struct Drive {
    /// Where it is mounted.
    pub(crate) path: String,
    pub(crate) used: u64,
    pub(crate) available: u64,
}

/// The current speed in bytes per second.
#[derive(Debug, PartialEq)]
pub(crate) struct Connection {
    pub(crate) name: String,
    pub(crate) down: u64,
    pub(crate) up: u64,
}

/// All processes of a program together.
#[derive(Debug, PartialEq)]
pub(crate) struct Program {
    pub(crate) name: String,
    /// The share of all processors in percent.
    pub(crate) cpu: f64,
    /// In bytes, without what it shares with others.
    pub(crate) memory: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) processor: String,
    /// In degrees Celsius.
    pub(crate) temperature: Option<i32>,
    /// Of the fastest core, in kilohertz.
    pub(crate) frequency: Option<u64>,
    /// The usage of each core in percent.
    pub(crate) cores: Vec<i32>,
    pub(crate) memory: Memory,
    pub(crate) swap: Memory,
    /// In the same order as their usage in the bar.
    pub(crate) gpus: Vec<gpu::Details>,
    pub(crate) drives: Vec<Drive>,
    pub(crate) connections: Vec<Connection>,
    /// The busiest ones.
    pub(crate) programs: Vec<Program>,
    pub(crate) uptime: Duration,
}

/// Measures every second while the returned sender was last sent `true`.
pub(crate) fn start(publish: impl Fn(Report) -> bool + Send + 'static) -> io::Result<Sender<bool>> {
    let (sender, requests) = mpsc::channel();
    thread::Builder::new()
        .name("monitor".into())
        .spawn(move || {
            while let Ok(is_watched) = requests.recv() {
                if !is_watched {
                    continue;
                }
                let mut sampler = Sampler::default();
                sampler.sample();
                let mut interval = FIRST_INTERVAL;
                loop {
                    match requests.recv_timeout(interval) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            if !publish(sampler.sample()) {
                                return;
                            }
                            interval = INTERVAL;
                        }
                    }
                }
            }
        })?;
    Ok(sender)
}

struct Process {
    /// Tells it from a later process with the same number.
    started: u64,
    name: String,
    /// The processor time it has used.
    time: u64,
}

/// Remembers the previous counters.
#[derive(Default)]
struct Sampler {
    processor: Option<String>,
    cpu: Option<CpuTimes>,
    cores: Vec<CpuTimes>,
    processes: HashMap<u32, Process>,
    traffic: HashMap<String, (Instant, u64, u64)>,
    drives: Option<Instant>,
    /// Whether the drives were read, and what was found.
    known_drives: Vec<(String, u64, u64)>,
    gpu_names: gpu::Names,
}

impl Sampler {
    fn sample(&mut self) -> Report {
        let stat = fs::read_to_string("/proc/stat").unwrap_or_default();
        let elapsed = self.read_total(&stat);
        let meminfo = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        // Listed in kibibytes.
        let memory = |total, free| {
            let read = |key| memory_value(&meminfo, key).unwrap_or_default() * 1024;
            let (total, free): (u64, u64) = (read(total), read(free));
            Memory {
                used: total.saturating_sub(free),
                total,
            }
        };
        if self
            .drives
            .is_none_or(|read| read.elapsed() >= DRIVES_INTERVAL)
        {
            self.known_drives = read_drives();
            self.drives = Some(Instant::now());
        }
        Report {
            processor: self.processor.get_or_insert_with(processor_name).clone(),
            temperature: cpu_temperature(Path::new("/sys/class/hwmon")),
            frequency: frequency(),
            cores: self.read_cores(&stat),
            memory: memory("MemTotal:", "MemAvailable:"),
            swap: memory("SwapTotal:", "SwapFree:"),
            gpus: gpu::details(&mut self.gpu_names),
            drives: self
                .known_drives
                .iter()
                .map(|(path, used, available)| Drive {
                    path: path.clone(),
                    used: *used,
                    available: *available,
                })
                .collect(),
            connections: self.read_connections(),
            programs: self.read_programs(elapsed),
            uptime: uptime(),
        }
    }

    /// Returns how much time all processors together had since the last call.
    fn read_total(&mut self, stat: &str) -> u64 {
        let Some(times) = stat.lines().next().and_then(CpuTimes::parse) else {
            return 0;
        };
        self.cpu
            .replace(times)
            .map_or(0, |previous| times.total.saturating_sub(previous.total))
    }

    fn read_cores(&mut self, stat: &str) -> Vec<i32> {
        let cores: Vec<CpuTimes> = stat
            .lines()
            .skip(1)
            .take_while(|line| line.starts_with("cpu"))
            .filter_map(CpuTimes::parse)
            .collect();
        let previous = std::mem::replace(&mut self.cores, cores);
        // Cores can be turned off and on.
        if previous.len() != self.cores.len() {
            return Vec::new();
        }
        self.cores
            .iter()
            .zip(previous)
            .map(|(now, before)| now.usage_since(before).unwrap_or_default())
            .collect()
    }

    fn read_connections(&mut self) -> Vec<Connection> {
        let mut names: Vec<String> = fs::read_dir("/sys/class/net")
            .into_iter()
            .flatten()
            .flatten()
            // Virtual ones, such as of containers, only pass on what the others transfer.
            .filter(|entry| entry.path().join("device").exists())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        names.sort();
        let mut connections = Vec::new();
        for name in names {
            let path = Path::new("/sys/class/net").join(&name);
            if fs::read_to_string(path.join("operstate")).is_ok_and(|state| state.trim() != "up") {
                continue;
            }
            let counter = |file: &str| read::<u64>(&path.join("statistics").join(file));
            let (Some(down), Some(up)) = (counter("rx_bytes"), counter("tx_bytes")) else {
                continue;
            };
            let now = Instant::now();
            let previous = self.traffic.insert(name.clone(), (now, down, up));
            let speed = |now: u64, before: u64, seconds: f64| {
                (now.saturating_sub(before) as f64 / seconds).round() as u64
            };
            let (down, up) = previous.map_or((0, 0), |(since, old_down, old_up)| {
                let seconds = now.duration_since(since).as_secs_f64().max(0.001);
                (speed(down, old_down, seconds), speed(up, old_up, seconds))
            });
            connections.push(Connection { name, down, up });
        }
        connections
    }

    /// `elapsed` is the time that all processors together had.
    fn read_programs(&mut self, elapsed: u64) -> Vec<Program> {
        let mut processes = HashMap::with_capacity(self.processes.len());
        let mut programs: HashMap<String, (u64, u64)> = HashMap::new();
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(id) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let path = entry.path();
            // Processes can end at any time.
            let Some((command, time, started)) = fs::read_to_string(path.join("stat"))
                .ok()
                .and_then(|stat| parse_process(&stat))
            else {
                continue;
            };
            let previous = self
                .processes
                .remove(&id)
                .filter(|process| process.started == started);
            let used = previous
                .as_ref()
                .map_or(0, |process| time.saturating_sub(process.time));
            let name = previous.map_or_else(|| program_name(&path, &command), |old| old.name);
            let memory = fs::read_to_string(path.join("statm"))
                .ok()
                .and_then(|statm| private_pages(&statm))
                .unwrap_or_default();
            let program = programs.entry(name.clone()).or_default();
            program.0 += used;
            program.1 += memory * PAGE_SIZE;
            processes.insert(
                id,
                Process {
                    started,
                    name,
                    time,
                },
            );
        }
        self.processes = processes;
        busiest(programs, elapsed)
    }
}

/// The same on all computers that Arch Linux and most other distributions support.
const PAGE_SIZE: u64 = 4096;

fn busiest(programs: HashMap<String, (u64, u64)>, elapsed: u64) -> Vec<Program> {
    let mut programs: Vec<Program> = programs
        .into_iter()
        .map(|(name, (time, memory))| Program {
            name,
            cpu: 100.0 * time as f64 / elapsed.max(1) as f64,
            memory,
        })
        .collect();
    programs.sort_by(|a, b| {
        b.cpu
            .total_cmp(&a.cpu)
            .then(b.memory.cmp(&a.memory))
            .then_with(|| a.name.cmp(&b.name))
    });
    programs.truncate(MAX_PROGRAMS);
    programs
}

/// Returns the name, the used processor time and the start time.
fn parse_process(stat: &str) -> Option<(String, u64, u64)> {
    // The name in parentheses may contain anything.
    let (start, fields) = stat.rsplit_once(')')?;
    let (_, name) = start.split_once('(')?;
    let fields: Vec<&str> = fields.split_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    Some((name.to_owned(), number(11)? + number(12)?, number(19)?))
}

/// Child processes often have names of their own, but run the same file.
fn program_name(process: &Path, command: &str) -> String {
    fs::read_link(process.join("exe"))
        .ok()
        .and_then(|file| Some(file.file_name()?.to_str()?.to_owned()))
        // Added while a running program is updated.
        .map(|name| name.trim_end_matches(" (deleted)").to_owned())
        .filter(|name| !is_interpreter(name))
        .unwrap_or_else(|| command.to_owned())
}

/// Ignores versions, such as in `python3.14`.
fn is_interpreter(name: &str) -> bool {
    let name = name.trim_end_matches(|letter: char| letter.is_ascii_digit() || letter == '.');
    INTERPRETERS.contains(&name)
}

fn private_pages(statm: &str) -> Option<u64> {
    let mut fields = statm.split_whitespace().skip(1).map(str::parse::<u64>);
    let resident = fields.next()?.ok()?;
    let shared = fields.next()?.ok()?;
    Some(resident.saturating_sub(shared))
}

fn processor_name() -> String {
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| {
            let line = info.lines().find(|line| line.starts_with("model name"))?;
            Some(short_processor_name(line.split_once(':')?.1))
        })
        .unwrap_or_default()
}

/// `Core i9-14900K` for `Intel(R) Core(TM) i9-14900K`.
fn short_processor_name(name: &str) -> String {
    let name = name.replace("(R)", "").replace("(TM)", "");
    let name = name.split('@').next().unwrap_or_default();
    name.split_whitespace()
        .filter(|word| {
            !matches!(*word, "Intel" | "AMD" | "CPU" | "Processor") && !word.ends_with("-Core")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn cpu_temperature(sensors: &Path) -> Option<i32> {
    fs::read_dir(sensors)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .find(|sensor| {
            fs::read_to_string(sensor.join("name"))
                .is_ok_and(|name| CPU_SENSORS.contains(&name.trim()))
        })
        // The first one belongs to the whole processor. In thousandths of a degree.
        .and_then(|sensor| read::<i32>(&sensor.join("temp1_input")))
        .map(|temperature| temperature / 1000)
}

fn frequency() -> Option<u64> {
    fs::read_dir("/sys/devices/system/cpu/cpufreq")
        .ok()?
        .flatten()
        .filter_map(|policy| read(&policy.path().join("scaling_cur_freq")))
        .max()
}

fn uptime() -> Duration {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|uptime| uptime.split('.').next()?.parse().ok())
        .map(Duration::from_secs)
        .unwrap_or_default()
}

fn read<T: std::str::FromStr>(file: &Path) -> Option<T> {
    fs::read_to_string(file).ok()?.trim().parse().ok()
}

fn read_drives() -> Vec<(String, u64, u64)> {
    let output = Command::new("df")
        .args([
            "--local",
            "--block-size=1",
            "--output=source,used,avail,target",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    // It also fails if only some of them cannot be read.
    output.map_or_else(
        |_| Vec::new(),
        |output| parse_drives(&String::from_utf8_lossy(&output.stdout)),
    )
}

fn parse_drives(output: &str) -> Vec<(String, u64, u64)> {
    let mut known: Vec<PathBuf> = Vec::new();
    let mut drives: Vec<(String, u64, u64)> = output
        .lines()
        .filter_map(|line| {
            let (source, rest) = line.trim().split_once(' ')?;
            let (used, rest) = rest.trim_start().split_once(' ')?;
            let (available, path) = rest.trim_start().split_once(' ')?;
            // Leaves out everything that only exists in memory, images and the boot loader.
            let is_drive = source.starts_with("/dev/") && !source.starts_with("/dev/loop");
            let is_boot = ["/boot", "/efi"].iter().any(|boot| path.starts_with(boot));
            // The same drive can be mounted several times.
            if !is_drive || is_boot || known.iter().any(|other| other == Path::new(source)) {
                return None;
            }
            known.push(source.into());
            Some((path.to_owned(), used.parse().ok()?, available.parse().ok()?))
        })
        .collect();
    drives.sort();
    drives
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drives_are_listed_once_and_without_boot_partitions() {
        let output = "Filesystem Used Avail Mounted on\n\
            /dev/sda2      100   300 /\n\
            tmpfs            5     5 /run\n\
            /dev/sda1        1     9 /boot\n\
            /dev/loop0       9     0 /snap/x\n\
            /dev/sda2      100   300 /home\n\
            /dev/sdb1       50     - /mnt/broken\n\
            /dev/sdc1       50    50 /mnt/my games\n";
        assert_eq!(
            parse_drives(output),
            [
                ("/".to_owned(), 100, 300),
                ("/mnt/my games".to_owned(), 50, 50)
            ]
        );
        assert_eq!(parse_drives(""), []);
    }

    #[test]
    fn processes_are_read_despite_odd_names() {
        let fields = "S 1 2 3 4 5 6 7 8 9 10 30 12 0 0 20 0 1 0 777 0";
        assert_eq!(
            parse_process(&format!("42 (a) b (c) {fields}")),
            Some(("a) b (c".to_owned(), 42, 777))
        );
        assert_eq!(parse_process("42 (gone) S 1"), None);
        assert_eq!(private_pages("900 500 200 1 0 1 0"), Some(300));
        assert_eq!(private_pages("900"), None);
    }

    #[test]
    fn interpreters_do_not_hide_their_programs() {
        for name in ["python3.14", "electron39", "bash"] {
            assert!(is_interpreter(name), "{name}");
        }
        for name in ["firefox", "pythonista", "shell"] {
            assert!(!is_interpreter(name), "{name}");
        }
    }

    #[test]
    fn busiest_programs_come_first() {
        let programs = (0..8)
            .map(|index| (format!("p{index}"), (index, 100 - index)))
            .collect();
        let programs = busiest(programs, 200);
        assert_eq!(programs.len(), MAX_PROGRAMS);
        assert_eq!((programs[0].name.as_str(), programs[0].cpu), ("p7", 3.5));
        // Nothing has elapsed at the first measurement.
        assert_eq!(busiest(HashMap::new(), 0), []);
    }

    #[test]
    fn processor_names_are_shortened() {
        for (name, short) in [
            (" Intel(R) Core(TM) i9-14900K", "Core i9-14900K"),
            (" AMD Ryzen 9 7950X 16-Core Processor", "Ryzen 9 7950X"),
            ("Intel(R) Core(TM) i5-6200U CPU @ 2.30GHz", "Core i5-6200U"),
        ] {
            assert_eq!(short_processor_name(name), short);
        }
    }

    #[test]
    fn this_computer_can_be_measured() {
        let mut sampler = Sampler::default();
        sampler.sample();
        thread::sleep(Duration::from_millis(50));
        let report = sampler.sample();
        assert!(!report.cores.is_empty());
        assert!(report.cores.iter().all(|core| (0..=100).contains(core)));
        assert!(report.memory.used > 0 && report.memory.used < report.memory.total);
        assert_eq!(report.programs.len(), MAX_PROGRAMS);
        assert!(report.uptime > Duration::ZERO);
    }
}
