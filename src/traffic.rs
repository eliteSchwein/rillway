//! Measures how much the network connections transfer.

use std::{collections::HashMap, fs, path::Path, time::Instant};

use crate::history::History;

const INTERFACES: &str = "/sys/class/net";

/// The current speed in bytes per second.
#[derive(Debug, PartialEq)]
pub(crate) struct Connection {
    pub(crate) name: String,
    pub(crate) down: u64,
    pub(crate) up: u64,
}

#[derive(Clone, Copy)]
struct Counters {
    read: Instant,
    down: u64,
    up: u64,
}

#[derive(Default)]
pub(crate) struct Traffic {
    counters: HashMap<String, Counters>,
    pub(crate) connections: Vec<Connection>,
    /// Of all connections together.
    pub(crate) down: History,
    pub(crate) up: History,
}

impl Traffic {
    /// Must be called once per second.
    pub(crate) fn read(&mut self) {
        let counters: HashMap<_, _> = interfaces()
            .into_iter()
            .filter_map(|name| Some((read_counters(&name)?, name)))
            .map(|(counters, name)| (name, counters))
            .collect();
        self.update(counters);
    }

    fn update(&mut self, counters: HashMap<String, Counters>) {
        self.connections = counters
            .iter()
            .map(|(name, now)| {
                // Nothing is known about the time before a connection was first seen.
                let before = self.counters.get(name).unwrap_or(now);
                let seconds = now.read.duration_since(before.read).as_secs_f64();
                Connection {
                    name: name.clone(),
                    down: speed(now.down, before.down, seconds),
                    up: speed(now.up, before.up, seconds),
                }
            })
            .collect();
        self.connections.sort_by(|a, b| a.name.cmp(&b.name));
        self.counters = counters;
        self.down
            .push(self.connections.iter().map(|c| c.down).sum());
        self.up.push(self.connections.iter().map(|c| c.up).sum());
    }
}

/// Counters start again at zero if a driver is loaded again.
fn speed(now: u64, before: u64, seconds: f64) -> u64 {
    if seconds > 0.0 {
        (now.saturating_sub(before) as f64 / seconds).round() as u64
    } else {
        0
    }
}

fn interfaces() -> Vec<String> {
    fs::read_dir(INTERFACES)
        .into_iter()
        .flatten()
        .flatten()
        // Virtual ones, such as of containers, only pass on what the others transfer.
        .filter(|entry| entry.path().join("device").exists())
        .filter(|entry| {
            fs::read_to_string(entry.path().join("operstate"))
                .is_ok_and(|state| matches!(state.trim(), "up" | "unknown"))
        })
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

fn read_counters(name: &str) -> Option<Counters> {
    let statistics = Path::new(INTERFACES).join(name).join("statistics");
    let counter = |file: &str| {
        fs::read_to_string(statistics.join(file))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    Some(Counters {
        read: Instant::now(),
        down: counter("rx_bytes")?,
        up: counter("tx_bytes")?,
    })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn speeds_are_the_difference_per_second() {
        let start = Instant::now();
        let counters = |seconds, values: &[(&str, u64, u64)]| {
            values
                .iter()
                .map(|(name, down, up)| {
                    let counters = Counters {
                        read: start + Duration::from_secs(seconds),
                        down: *down,
                        up: *up,
                    };
                    ((*name).to_owned(), counters)
                })
                .collect()
        };
        let mut traffic = Traffic::default();
        // The total since the computer was started is not a speed.
        traffic.update(counters(0, &[("eth0", 5000, 100)]));
        assert_eq!(traffic.down.max(), 0);
        traffic.update(counters(2, &[("wlan0", 900, 900), ("eth0", 7000, 300)]));
        let speeds: Vec<_> = traffic
            .connections
            .iter()
            .map(|c| (c.name.as_str(), c.down, c.up))
            .collect();
        assert_eq!(speeds, [("eth0", 1000, 100), ("wlan0", 0, 0)]);
        assert_eq!((traffic.down.max(), traffic.up.max()), (1000, 100));
        // The driver was loaded again.
        traffic.update(counters(3, &[("eth0", 10, 10)]));
        assert_eq!(traffic.connections[0].down, 0);
    }
}
