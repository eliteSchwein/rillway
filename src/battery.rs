//! Reads the batteries of laptops. Some have more than one.

use std::{
    fs, mem,
    path::Path,
    time::{Duration, Instant},
};

const SUPPLIES: &str = "/sys/class/power_supply";
/// Every reading asks the firmware, which can be slow.
const INTERVAL: Duration = Duration::from_secs(5);
/// One point per minute, including the current minute.
const HISTORY_POINTS: usize = 61;
const NO_READING: i32 = -1;
/// In percent.
const LOW: i32 = 20;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum State {
    Charging,
    Discharging,
    Full,
    /// Plugged in, but not charging. Also for the battery that a laptop with two does not use.
    Idle,
}

/// In microwatt-hours.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Energy {
    now: u64,
    full: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Battery {
    pub(crate) name: String,
    pub(crate) percent: i32,
    pub(crate) state: State,
    pub(crate) energy: Option<Energy>,
    /// How fast it is charged or discharged, in microwatts.
    pub(crate) power: Option<u64>,
    /// Oldest first, in percent. Missing minutes have no reading.
    pub(crate) history: Vec<i32>,
}

/// All batteries together.
#[derive(Debug, PartialEq)]
pub(crate) struct Summary {
    pub(crate) percent: i32,
    pub(crate) state: State,
    /// Until they are empty or full.
    pub(crate) remaining: Option<Duration>,
}

impl Summary {
    pub(crate) fn is_low(&self) -> bool {
        is_low(self.percent, self.state)
    }
}

impl Battery {
    /// `read` returns the contents of a file that describes the power supply.
    fn parse(name: &str, read: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let is = |file, expected| read(file).is_some_and(|text| text == expected);
        // Mice, headsets and the like have the scope `Device`.
        if !is("type", "Battery") || is("scope", "Device") || is("present", "0") {
            return None;
        }
        // Some drivers report negative values while discharging.
        let number = |file| Some(read(file)?.parse::<i64>().ok()?.unsigned_abs());
        // Many batteries count microampere-hours instead.
        let voltage = number("voltage_now");
        let with_voltage = |file| Some((number(file)? as f64 * voltage? as f64 / 1e6) as u64);
        let either = |energy, charge| number(energy).or_else(|| with_voltage(charge));
        let energy = either("energy_now", "charge_now")
            .zip(either("energy_full", "charge_full"))
            .filter(|(_, full)| *full > 0)
            .map(|(now, full)| Energy { now, full });
        let percent = number("capacity")
            .map(|percent| percent as f64)
            .or_else(|| energy.map(|energy| 100.0 * energy.now as f64 / energy.full as f64))?;
        Some(Self {
            name: name.to_owned(),
            percent: percent.round().min(100.0) as i32,
            state: match read("status").as_deref() {
                Some("Charging") => State::Charging,
                Some("Discharging") => State::Discharging,
                Some("Full") => State::Full,
                _ => State::Idle,
            },
            energy,
            power: either("power_now", "current_now"),
            history: Vec::new(),
        })
    }

    pub(crate) fn is_low(&self) -> bool {
        is_low(self.percent, self.state)
    }
}

fn is_low(percent: i32, state: State) -> bool {
    percent <= LOW && state != State::Charging
}

/// When a battery is active, only list batteries that are charging or discharging.
/// Otherwise, show the charge of every present battery while on external power.
pub(crate) fn visible(batteries: &[Battery]) -> impl Iterator<Item = &Battery> {
    let active = |battery: &Battery| matches!(battery.state, State::Charging | State::Discharging);
    let has_active = batteries.iter().any(active);
    batteries
        .iter()
        .filter(move |battery| !has_active || active(battery))
}

/// Returns `None` without batteries.
pub(crate) fn summarize(batteries: &[Battery]) -> Option<Summary> {
    let count = i32::try_from(batteries.len())
        .ok()
        .filter(|count| *count > 0)?;
    let has = |state| batteries.iter().any(|battery| battery.state == state);
    let state = if has(State::Discharging) {
        State::Discharging
    } else if has(State::Charging) {
        State::Charging
    } else if has(State::Idle) {
        State::Idle
    } else {
        State::Full
    };
    // They can have different sizes.
    let energy = batteries
        .iter()
        .map(|battery| battery.energy)
        .sum::<Option<Energy>>();
    let percent = energy.map_or_else(
        || batteries.iter().map(|battery| battery.percent).sum::<i32>() / count,
        |energy| {
            (100.0 * energy.now as f64 / energy.full as f64)
                .round()
                .min(100.0) as i32
        },
    );
    let power: u64 = batteries
        .iter()
        .filter(|battery| battery.state == state)
        .filter_map(|battery| battery.power)
        .sum();
    let missing = energy.and_then(|energy| match state {
        State::Discharging => Some(energy.now),
        State::Charging => Some(energy.full.saturating_sub(energy.now)),
        State::Full | State::Idle => None,
    });
    let remaining = missing
        .filter(|_| power > 0)
        .map(|missing| Duration::from_secs((3600.0 * missing as f64 / power as f64) as u64));
    Some(Summary {
        // One of them reports its own percentage, which can differ slightly.
        percent: match batteries {
            [battery] => battery.percent,
            _ => percent,
        },
        state,
        remaining,
    })
}

impl std::iter::Sum for Energy {
    fn sum<I: Iterator<Item = Self>>(energies: I) -> Self {
        energies.fold(Self { now: 0, full: 0 }, |sum, energy| Self {
            now: sum.now + energy.now,
            full: sum.full + energy.full,
        })
    }
}

#[derive(Default)]
pub(crate) struct Sampler {
    read: Option<Instant>,
    started: Option<Instant>,
    last_minute: u64,
    batteries: Vec<Battery>,
}

impl Sampler {
    pub(crate) fn sample(&mut self) -> Vec<Battery> {
        if self.read.is_none_or(|read| read.elapsed() >= INTERVAL) {
            let batteries = read_all(Path::new(SUPPLIES));
            let now = Instant::now();
            let started = *self.started.get_or_insert(now);
            self.record(batteries, now.duration_since(started).as_secs() / 60);
            self.read = Some(now);
        }
        self.batteries.clone()
    }

    fn record(&mut self, mut batteries: Vec<Battery>, minute: u64) {
        let shift = (minute - self.last_minute).min(HISTORY_POINTS as u64) as usize;
        for battery in &mut batteries {
            if let Some(previous) = self
                .batteries
                .iter_mut()
                .find(|old| old.name == battery.name)
            {
                battery.history = mem::take(&mut previous.history);
                battery.history.rotate_left(shift);
                battery.history[HISTORY_POINTS - shift..].fill(NO_READING);
            } else {
                battery.history = vec![NO_READING; HISTORY_POINTS];
            }
            battery.history[HISTORY_POINTS - 1] = battery.percent;
        }
        self.batteries = batteries;
        self.last_minute = minute;
    }
}

fn read_all(supplies: &Path) -> Vec<Battery> {
    let mut batteries: Vec<Battery> = fs::read_dir(supplies)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            Battery::parse(entry.file_name().to_str()?, |file| {
                Some(fs::read_to_string(path.join(file)).ok()?.trim().to_owned())
            })
        })
        .collect();
    batteries.sort_by(|a, b| a.name.cmp(&b.name));
    batteries
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn parse(files: &[(&str, &str)]) -> Option<Battery> {
        Battery::parse("BAT0", |file| {
            let (_, text) = files.iter().find(|(name, _)| *name == file)?;
            Some((*text).to_owned())
        })
    }

    /// Contains watt-hours and watts.
    pub(crate) fn battery(name: &str, state: State, now: u64, full: u64, power: u64) -> Battery {
        Battery {
            name: name.into(),
            percent: (100 * now / full) as i32,
            state,
            energy: Some(Energy {
                now: now * 1_000_000,
                full: full * 1_000_000,
            }),
            power: Some(power * 1_000_000),
            history: Vec::new(),
        }
    }

    #[test]
    fn batteries_are_read_in_either_unit() {
        let energy = parse(&[
            ("type", "Battery"),
            ("status", "Discharging"),
            ("capacity", "50"),
            ("energy_now", "24000000"),
            ("energy_full", "48000000"),
            ("power_now", "12000000"),
        ]);
        assert_eq!(
            energy,
            Some(battery("BAT0", State::Discharging, 24, 48, 12))
        );
        let charge = parse(&[
            ("type", "Battery"),
            ("status", "Discharging"),
            ("charge_now", "2000000"),
            ("charge_full", "4000000"),
            ("current_now", "-1000000"),
            ("voltage_now", "12000000"),
        ]);
        assert_eq!(
            charge,
            Some(battery("BAT0", State::Discharging, 24, 48, 12))
        );
    }

    #[test]
    fn other_supplies_are_left_out() {
        assert_eq!(parse(&[("type", "Mains"), ("online", "1")]), None);
        let mouse = [("type", "Battery"), ("scope", "Device"), ("capacity", "9")];
        assert_eq!(parse(&mouse), None);
        // An empty bay.
        assert_eq!(parse(&[("type", "Battery"), ("present", "0")]), None);
        assert_eq!(parse(&[("type", "Battery")]), None);
        let sparse = parse(&[("type", "Battery"), ("capacity", "70")]).unwrap();
        assert_eq!((sparse.state, sparse.energy), (State::Idle, None));
    }

    #[test]
    fn two_batteries_count_by_their_size() {
        let summary = summarize(&[
            battery("BAT0", State::Idle, 20, 20, 0),
            battery("BAT1", State::Discharging, 10, 80, 15),
        ]);
        assert_eq!(
            summary,
            Some(Summary {
                percent: 30,
                state: State::Discharging,
                remaining: Some(Duration::from_secs(2 * 3600)),
            })
        );
        let charging = summarize(&[
            battery("BAT0", State::Full, 20, 20, 0),
            battery("BAT1", State::Charging, 50, 80, 60),
        ])
        .unwrap();
        assert_eq!(charging.state, State::Charging);
        assert_eq!(charging.remaining, Some(Duration::from_secs(1800)));
        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn charge_history_follows_each_battery_and_leaves_missing_minutes_blank() {
        let mut sampler = Sampler::default();
        let first = |now| battery("BAT0", State::Discharging, now, 20, 5);
        let second = battery("BAT1", State::Idle, 40, 50, 0);
        sampler.record(vec![first(12), second.clone()], 0);
        sampler.record(vec![second.clone(), first(11)], 0);
        sampler.record(vec![first(10), second.clone()], 2);
        let recent = |battery: &Battery| battery.history[HISTORY_POINTS - 3..].to_vec();
        assert_eq!(recent(&sampler.batteries[0]), [55, NO_READING, 50]);
        assert_eq!(recent(&sampler.batteries[1]), [80, NO_READING, 80]);

        sampler.record(vec![first(9)], 3);
        sampler.record(vec![first(8), second], 4);
        assert_eq!(recent(&sampler.batteries[0]), [50, 45, 40]);
        assert_eq!(recent(&sampler.batteries[1]), [NO_READING, NO_READING, 80]);

        sampler.record(vec![first(7)], 64);
        let history = &sampler.batteries[0].history;
        assert_eq!(history[0], 40);
        assert_eq!(
            history[1..HISTORY_POINTS - 1],
            [NO_READING; HISTORY_POINTS - 2]
        );
        assert_eq!(history.last(), Some(&35));
    }

    #[test]
    fn unknown_values_give_no_time() {
        let mut unknown = battery("BAT0", State::Discharging, 5, 50, 0);
        let summary = summarize(std::slice::from_ref(&unknown)).unwrap();
        assert_eq!(summary.remaining, None);
        assert!(summary.is_low());
        unknown.energy = None;
        unknown.state = State::Charging;
        let other = battery("BAT1", State::Charging, 30, 50, 10);
        let summary = summarize(&[unknown, other]).unwrap();
        assert_eq!((summary.percent, summary.remaining), (35, None));
        assert!(!summary.is_low());
    }
}
