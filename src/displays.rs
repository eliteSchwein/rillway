//! The monitors of Hyprland: reads them, arranges them, and changes them.
//!
//! Changes are only tried at first. They are written to a file that `hyprland.lua` loads once the
//! user has confirmed that everything is still visible.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{config, hyprland};

/// How long the user has to confirm a change.
const TRIAL: Duration = Duration::from_secs(15);
/// Hyprland answers before the monitors have changed.
const SETTLING: Duration = Duration::from_millis(700);
/// Scales are multiples of this share, as in the Wayland protocol.
const SCALE_STEPS: i32 = 120;
/// In steps.
const SCALES: std::ops::RangeInclusive<i32> = 60..=360;
/// More would not fit into the menu.
const MAX_RESOLUTIONS: usize = 16;
/// Edges snap to each other within this distance, in logical pixels.
const SNAP: i32 = 160;
/// How `hyprland.lua` loads the file.
const MODULE: &str = "rillway.monitors";
const HEADER: &str = "\
-- Written by the settings of Rillway, which replace this file. Monitors that are not connected
-- keep their line.
";
/// Works before there is a file, too.
const LOADER: &str = "\
-- Added by the settings of Rillway: loads the monitors that were set up there. Has to stay below
-- all other monitors.
if package.searchpath(\"rillway.monitors\", package.path) then
    require(\"rillway.monitors\")
end
";
const LINE_START: &str = "hl.monitor({ output = ";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Mode {
    pub(crate) width: i32,
    pub(crate) height: i32,
    /// In hundredths of a hertz.
    pub(crate) rate: i32,
}

impl Mode {
    /// Reads modes such as `3840x2160@144.00Hz`.
    fn parse(text: &str) -> Option<Self> {
        let (size, rate) = text.trim_end_matches("Hz").split_once('@')?;
        let (width, height) = size.split_once('x')?;
        Some(Self {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            rate: hundredths(rate.parse().ok()?),
        })
    }

    pub(crate) fn resolution(self) -> (i32, i32) {
        (self.width, self.height)
    }
}

fn hundredths(rate: f64) -> i32 {
    (rate * 100.0).round() as i32
}

/// When the monitor follows the frame rate of a program.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AdaptiveSync {
    Off,
    On,
    FullScreen,
    /// Only games and videos in full screen.
    Games,
}

impl AdaptiveSync {
    /// In the order of their numbers in Hyprland.
    pub(crate) const ALL: [Self; 4] = [Self::Off, Self::On, Self::FullScreen, Self::Games];
}

/// What Hyprland reports, but the settings do not change.
#[derive(Clone, Debug, Default, PartialEq)]
struct Picture {
    color_management: Option<String>,
    has_ten_bits: bool,
    brightness: Option<f64>,
    saturation: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Display {
    /// Of the connector.
    pub(crate) name: String,
    pub(crate) description: String,
    /// How the configuration calls it.
    selector: String,
    /// Not empty, and without duplicates.
    modes: Vec<Mode>,
    pub(crate) mode: Mode,
    /// In logical pixels.
    pub(crate) x: i32,
    pub(crate) y: i32,
    /// In steps.
    scale: i32,
    /// Quarter turns, and 4 more if it is flipped.
    pub(crate) transform: i32,
    pub(crate) is_on: bool,
    /// The name of the monitor whose picture it shows.
    pub(crate) mirrors: Option<String>,
    /// `None` leaves it to the rest of the configuration.
    pub(crate) sync: Option<AdaptiveSync>,
    picture: Picture,
}

impl Display {
    /// In logical pixels.
    pub(crate) fn size(&self) -> (i32, i32) {
        let (width, height) = self.size_at(self.scale);
        if self.transform % 2 == 1 {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Without rotation.
    pub(crate) fn size_at(&self, scale: i32) -> (i32, i32) {
        let scaled = |length: i32| {
            (f64::from(length) * f64::from(SCALE_STEPS) / f64::from(scale.max(1))).round() as i32
        };
        (scaled(self.mode.width), scaled(self.mode.height))
    }

    fn area(&self) -> Area {
        let (width, height) = self.size();
        Area {
            x: self.x,
            y: self.y,
            width,
            height,
        }
    }

    /// Whether it has a place of its own.
    pub(crate) fn is_placed(&self) -> bool {
        self.is_on && self.mirrors.is_none()
    }

    /// The largest first.
    pub(crate) fn resolutions(&self) -> Vec<(i32, i32)> {
        let mut resolutions: Vec<(i32, i32)> =
            self.modes.iter().map(|mode| mode.resolution()).collect();
        resolutions.sort_by_key(|(width, height)| std::cmp::Reverse((width * height, *width)));
        resolutions.dedup();
        resolutions.truncate(MAX_RESOLUTIONS);
        if !resolutions.contains(&self.mode.resolution()) {
            resolutions.push(self.mode.resolution());
        }
        resolutions
    }

    /// The rates of a resolution, the highest first.
    pub(crate) fn rates(&self, resolution: (i32, i32)) -> Vec<i32> {
        let mut rates: Vec<i32> = self
            .modes
            .iter()
            .filter(|mode| mode.resolution() == resolution)
            .map(|mode| mode.rate)
            .collect();
        rates.sort_unstable_by(|a, b| b.cmp(a));
        rates.dedup();
        rates
    }

    /// Those that lead to whole logical pixels, because Hyprland refuses all others.
    pub(crate) fn scales(&self) -> Vec<i32> {
        let is_whole = |length: i32, scale| (length * SCALE_STEPS) % scale == 0;
        SCALES
            .filter(|scale| {
                *scale == self.scale
                    || (is_whole(self.mode.width, *scale) && is_whole(self.mode.height, *scale))
            })
            .filter(|scale| *scale >= SCALE_STEPS || *scale == self.scale || scale % 30 == 0)
            .collect()
    }

    pub(crate) fn scale(&self) -> i32 {
        self.scale
    }

    fn set_resolution(&mut self, resolution: (i32, i32)) {
        let rate = self.mode.rate;
        let Some(rate) = self
            .rates(resolution)
            .into_iter()
            .min_by_key(|known| known.abs_diff(rate))
        else {
            return;
        };
        let scale = self.scale;
        self.mode = Mode {
            width: resolution.0,
            height: resolution.1,
            rate,
        };
        // The old one is always among them, even if it does not fit anymore.
        let is_whole = |length: i32| (length * SCALE_STEPS) % scale == 0;
        if !(is_whole(self.mode.width) && is_whole(self.mode.height)) {
            let others = self.scales().into_iter().filter(|other| *other != scale);
            self.scale = others
                .min_by_key(|other| other.abs_diff(scale))
                .unwrap_or(SCALE_STEPS);
        }
    }

    /// The call that sets it up.
    fn to_lua(&self, all: &[Self]) -> String {
        let mode = self.mode;
        let rate = format!("{}.{:02}", mode.rate / 100, mode.rate % 100);
        let source = self.mirrors.as_ref().and_then(|name| find(all, name));
        // Hyprland keeps what an earlier rule for the same monitor says about everything that is
        // missing here, so that all settings of the page are always there.
        let mut fields = format!(
            "{LINE_START}{}, mode = \"{}x{}@{rate}\", position = \"{}x{}\", scale = {}, \
             transform = {}, mirror = {}, disabled = {}",
            quote(&self.selector),
            mode.width,
            mode.height,
            self.x,
            self.y,
            number(f64::from(self.scale) / f64::from(SCALE_STEPS)),
            self.transform,
            quote(source.map_or("", |source| &source.selector)),
            !self.is_on,
        );
        if let Some(sync) = self.sync {
            fields += &format!(", vrr = {}", sync as i32);
        }
        let picture = &self.picture;
        if let Some(preset) = &picture.color_management {
            fields += &format!(", cm = {}", quote(preset));
        }
        if picture.has_ten_bits {
            fields += ", bitdepth = 10";
        }
        for (field, value) in [
            ("sdrbrightness", picture.brightness),
            ("sdrsaturation", picture.saturation),
        ] {
            if let Some(value) = value {
                fields += &format!(", {field} = {}", number(value));
            }
        }
        fields + " })"
    }
}

fn find<'a>(displays: &'a [Display], name: &str) -> Option<&'a Display> {
    displays.iter().find(|display| display.name == name)
}

/// Without unneeded zeros.
fn number(value: f64) -> String {
    let text = format!("{value:.6}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// Writes a text for Lua. The names of monitors come from the hardware, so they can contain
/// anything.
fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(character);
            }
            _ if character.is_ascii_control() => {
                quoted += &format!("\\{:03}", u32::from(character));
            }
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    fn right(self) -> i32 {
        self.x + self.width
    }

    fn bottom(self) -> i32 {
        self.y + self.height
    }

    fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// The places along an edge for something of this length: next to where it is wanted, but always
/// touching, and also exactly aligned if that is near.
fn places_along(wanted: i32, length: i32, start: i32, other: i32) -> [i32; 2] {
    // The pointer needs some room to get across.
    let shared = (length.min(other) / 8).max(1);
    let place = wanted.clamp(start - length + shared, start + other - shared);
    let aligned = [start, start + other - length, start + (other - length) / 2]
        .into_iter()
        .min_by_key(|aligned| aligned.abs_diff(place))
        .filter(|aligned| aligned.abs_diff(place) <= SNAP as u32);
    [aligned.unwrap_or(place), place]
}

/// Moves an area next to one of the others, without covering any.
fn attach(area: Area, others: &[Area]) -> (i32, i32) {
    let distance = |(x, y): (i32, i32)| {
        let (x, y) = (i64::from(x - area.x), i64::from(y - area.y));
        x * x + y * y
    };
    let is_free = |(x, y): &(i32, i32)| {
        let area = Area {
            x: *x,
            y: *y,
            ..area
        };
        !others.iter().any(|other| area.overlaps(*other))
    };
    // An aligned place wins against the one it replaces, although that one is nearer.
    let mut best: Option<(i64, (i32, i32))> = None;
    for other in others {
        let rows = places_along(area.y, area.height, other.y, other.height);
        let columns = places_along(area.x, area.width, other.x, other.width);
        let sides = [
            rows.map(|y| (other.x - area.width, y)),
            rows.map(|y| (other.right(), y)),
            columns.map(|x| (x, other.y - area.height)),
            columns.map(|x| (x, other.bottom())),
        ];
        for [aligned, exact] in sides {
            let Some(place) = [aligned, exact].into_iter().find(is_free) else {
                continue;
            };
            let far = distance(exact);
            if best.is_none_or(|(nearest, _)| far < nearest) {
                best = Some((far, place));
            }
        }
    }
    best.map_or_else(|| end_of(others), |(_, place)| place)
}

/// Right of everything.
fn end_of(areas: &[Area]) -> (i32, i32) {
    areas
        .iter()
        .max_by_key(|area| area.right())
        .map_or((0, 0), |area| (area.right(), area.y))
}

/// Changes a monitor, and moves the others so that they stay next to each other.
fn change(displays: &mut [Display], index: usize, change: impl FnOnce(&mut Display)) {
    let Some(display) = displays.get_mut(index) else {
        return;
    };
    let (old, was_placed) = (display.area(), display.is_placed());
    change(display);
    let (new, is_placed) = (display.area(), display.is_placed());
    let others = |displays: &[Display]| -> Vec<Area> {
        let placed = displays.iter().enumerate();
        placed
            .filter(|(other, display)| *other != index && display.is_placed())
            .map(|(_, display)| display.area())
            .collect()
    };
    match (was_placed, is_placed) {
        (false, true) => {
            let (x, y) = end_of(&others(displays));
            (displays[index].x, displays[index].y) = (x, y);
        }
        (true, _) => {
            let (wider, higher) = if is_placed {
                (new.width - old.width, new.height - old.height)
            } else {
                (-old.width, 0)
            };
            let before: Vec<(i32, i32)> = displays
                .iter()
                .map(|display| (display.x, display.y))
                .collect();
            for (other, display) in displays.iter_mut().enumerate() {
                if other == index {
                    continue;
                }
                if display.x >= old.right() {
                    display.x += wider;
                }
                if display.y >= old.bottom() {
                    display.y += higher;
                }
            }
            // Something else may already be where the gap was.
            if has_overlaps(displays) {
                for (display, (x, y)) in displays.iter_mut().zip(before) {
                    (display.x, display.y) = (x, y);
                }
            }
        }
        (false, false) => {}
    }
    move_to_origin(displays);
}

fn has_overlaps(displays: &[Display]) -> bool {
    let areas: Vec<Area> = displays
        .iter()
        .filter(|display| display.is_placed())
        .map(Display::area)
        .collect();
    areas
        .iter()
        .enumerate()
        .any(|(index, area)| areas[..index].iter().any(|other| area.overlaps(*other)))
}

/// Programs under Xwayland do not work well at negative positions.
fn move_to_origin(displays: &mut [Display]) {
    let placed = || displays.iter().filter(|display| display.is_placed());
    let left = placed().map(|display| display.x).min().unwrap_or(0);
    let top = placed().map(|display| display.y).min().unwrap_or(0);
    for display in displays {
        display.x -= left;
        display.y -= top;
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum DisplayEvent {
    /// Contain the position in the list.
    Select(usize),
    /// The new place in logical pixels.
    Move(usize, f32, f32),
    /// All others change the selected one.
    Toggle,
    /// Contain the position in the list of possible values.
    Resolution(usize),
    Rate(usize),
    Scale(usize),
    Transform(usize),
    /// 0 is for none.
    Mirror(usize),
    /// 0 leaves it to the configuration.
    Sync(usize),
    /// Tries the changes.
    Apply,
    Discard,
    /// Saves what is being tried.
    Keep,
    /// Returns to what was before.
    Revert,
    /// Makes `hyprland.lua` load the file.
    Link,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Stage {
    #[default]
    Editing,
    /// Hyprland is working on it.
    Waiting,
    /// Goes back at this time.
    Trying(Instant),
}

/// The page in the settings.
#[derive(Default)]
pub(crate) struct DisplayEditor {
    current: Vec<Display>,
    draft: Vec<Display>,
    selected: usize,
    stage: Stage,
    problem: String,
    /// Whether `hyprland.lua` loads the file.
    is_loaded: bool,
}

impl DisplayEditor {
    pub(crate) fn displays(&self) -> &[Display] {
        &self.draft
    }

    pub(crate) fn selected(&self) -> Option<(usize, &Display)> {
        Some((self.selected, self.draft.get(self.selected)?))
    }

    pub(crate) fn problem(&self) -> &str {
        &self.problem
    }

    pub(crate) fn is_loaded(&self) -> bool {
        self.is_loaded
    }

    pub(crate) fn is_waiting(&self) -> bool {
        self.stage == Stage::Waiting
    }

    pub(crate) fn has_changes(&self) -> bool {
        self.draft != self.current
    }

    /// Whether the selected one can be turned off, or show another one.
    pub(crate) fn can_give_way(&self) -> bool {
        self.draft
            .iter()
            .enumerate()
            .any(|(index, display)| index != self.selected && display.is_placed())
    }

    /// The names of those that the selected one can mirror.
    pub(crate) fn sources(&self) -> Vec<&Display> {
        let Some((_, selected)) = self.selected() else {
            return Vec::new();
        };
        let is_source = self
            .draft
            .iter()
            .any(|display| display.mirrors.as_deref() == Some(&selected.name));
        self.draft
            .iter()
            .filter(|display| !is_source && display.name != selected.name && display.is_placed())
            .collect()
    }

    /// How many seconds are left to confirm.
    pub(crate) fn seconds_left(&self, now: Instant) -> Option<u64> {
        let Stage::Trying(end) = self.stage else {
            return None;
        };
        Some(end.saturating_duration_since(now).as_secs_f32().ceil() as u64)
    }

    /// Goes back if nobody has confirmed.
    pub(crate) fn tick(&mut self, now: Instant) -> Option<Request> {
        if self.seconds_left(now)? == 0 {
            return self.handle(DisplayEvent::Revert);
        }
        None
    }

    pub(crate) fn handle(&mut self, event: DisplayEvent) -> Option<Request> {
        match (event, self.stage) {
            (DisplayEvent::Select(index), _) => {
                if index < self.draft.len() {
                    self.selected = index;
                }
                None
            }
            (DisplayEvent::Keep, Stage::Trying(_)) => {
                self.stage = Stage::Waiting;
                Some(Request::Keep(self.draft.clone()))
            }
            (DisplayEvent::Revert, Stage::Trying(_)) => {
                self.stage = Stage::Waiting;
                Some(Request::Restore)
            }
            (DisplayEvent::Apply, Stage::Editing) if self.has_changes() && self.is_loaded => {
                self.problem.clear();
                self.stage = Stage::Waiting;
                Some(Request::Try(self.draft.clone()))
            }
            (DisplayEvent::Link, Stage::Editing) if !self.is_loaded => Some(Request::Link),
            (DisplayEvent::Discard, Stage::Editing) => {
                self.problem.clear();
                self.draft.clone_from(&self.current);
                None
            }
            (event, Stage::Editing) => {
                self.edit(event);
                None
            }
            _ => None,
        }
    }

    fn edit(&mut self, event: DisplayEvent) {
        if let DisplayEvent::Move(index, x, y) = event {
            self.selected = index;
            self.place(index, x.round() as i32, y.round() as i32);
            return;
        }
        let Some((index, display)) = self.selected() else {
            return;
        };
        let displays = &mut self.draft.clone();
        match event {
            DisplayEvent::Toggle => {
                if display.is_on && display.mirrors.is_none() && !self.can_give_way() {
                    return;
                }
                let name = display.name.clone();
                change(displays, index, |display| display.is_on = !display.is_on);
                // There is nothing left to show for those that mirror it.
                for other in 0..displays.len() {
                    if displays[other].mirrors.as_ref() == Some(&name) {
                        change(displays, other, |display| display.mirrors = None);
                    }
                }
            }
            DisplayEvent::Resolution(position) => {
                let Some(resolution) = display.resolutions().get(position).copied() else {
                    return;
                };
                change(displays, index, |display| {
                    display.set_resolution(resolution);
                });
            }
            DisplayEvent::Rate(position) => {
                if let Some(rate) = display.rates(display.mode.resolution()).get(position) {
                    displays[index].mode.rate = *rate;
                }
            }
            DisplayEvent::Scale(position) => {
                if let Some(scale) = display.scales().get(position).copied() {
                    change(displays, index, |display| display.scale = scale);
                }
            }
            DisplayEvent::Transform(transform) => {
                if let Some(transform) = i32::try_from(transform).ok().filter(|turns| *turns < 8) {
                    change(displays, index, |display| display.transform = transform);
                }
            }
            DisplayEvent::Mirror(position) => {
                let source = match position.checked_sub(1) {
                    None => None,
                    Some(position) => {
                        let Some(source) = self.sources().get(position).map(|it| it.name.clone())
                        else {
                            return;
                        };
                        Some(source)
                    }
                };
                change(displays, index, |display| display.mirrors = source);
            }
            DisplayEvent::Sync(position) => {
                displays[index].sync = position
                    .checked_sub(1)
                    .and_then(|position| AdaptiveSync::ALL.get(position).copied());
            }
            _ => return,
        }
        self.draft = std::mem::take(displays);
    }

    fn place(&mut self, index: usize, x: i32, y: i32) {
        let Some(display) = self.draft.get(index).filter(|display| display.is_placed()) else {
            return;
        };
        let area = Area {
            x,
            y,
            ..display.area()
        };
        let others: Vec<Area> = self
            .draft
            .iter()
            .enumerate()
            .filter(|(other, display)| *other != index && display.is_placed())
            .map(|(_, display)| display.area())
            .collect();
        (self.draft[index].x, self.draft[index].y) = attach(area, &others);
        move_to_origin(&mut self.draft);
    }

    pub(crate) fn update(&mut self, update: Update, now: Instant) {
        let Update {
            outcome,
            displays,
            is_loaded,
            problem,
        } = update;
        self.is_loaded = is_loaded;
        let names = |displays: &[Display]| -> Vec<String> {
            displays
                .iter()
                .map(|display| display.name.clone())
                .collect()
        };
        match outcome {
            // Monitors come and go while something is being tried, too.
            Outcome::Read if self.stage != Stage::Editing => return,
            Outcome::Read => {
                if !self.has_changes() || names(&displays) != names(&self.draft) {
                    self.draft.clone_from(&displays);
                }
            }
            Outcome::Tried => {
                self.stage = Stage::Trying(now + TRIAL);
                return;
            }
            Outcome::Settled => {
                self.stage = Stage::Editing;
                self.draft.clone_from(&displays);
            }
        }
        self.problem = problem.unwrap_or_default();
        self.current = displays;
        self.selected = self.selected.min(self.draft.len().saturating_sub(1));
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    Read,
    /// Changes them until the configuration is loaded again.
    Try(Vec<Display>),
    /// Writes them to the configuration.
    Keep(Vec<Display>),
    /// Loads the configuration again.
    Restore,
    /// Makes `hyprland.lua` load the file.
    Link,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Outcome {
    Read,
    Tried,
    /// The configuration applies again, whether or not it was changed.
    Settled,
}

#[derive(Debug)]
pub(crate) struct Update {
    outcome: Outcome,
    /// How they are now.
    displays: Vec<Display>,
    is_loaded: bool,
    problem: Option<String>,
}

/// Talks to Hyprland on its own thread, because changing the monitors can take a while.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel();
    thread::Builder::new()
        .name("displays".into())
        .spawn(move || run(&requests, publish))?;
    Ok(sender)
}

fn run(requests: &Receiver<Request>, publish: impl Fn(Update) -> bool) {
    while let Ok(request) = requests.recv() {
        let (outcome, result) = match request {
            Request::Read => (Outcome::Read, Ok(())),
            Request::Try(displays) => match try_out(&displays) {
                Ok(()) => (Outcome::Tried, Ok(())),
                Err(error) => {
                    // Some of them may have changed already.
                    if let Err(error) = hyprland::reload() {
                        eprintln!("rillway: could not restore the monitors: {error}");
                    }
                    (Outcome::Settled, Err(error))
                }
            },
            Request::Keep(displays) => {
                let result = save(&displays);
                (Outcome::Settled, hyprland::reload().and(result))
            }
            Request::Restore => (Outcome::Settled, hyprland::reload()),
            // Changes that were not applied yet stay.
            Request::Link => (Outcome::Read, link()),
        };
        if outcome != Outcome::Read {
            thread::sleep(SETTLING);
        }
        let mut problem = result.err().map(|error| error.to_string());
        let displays = read().unwrap_or_else(|error| {
            problem.get_or_insert(error.to_string());
            Vec::new()
        });
        let update = Update {
            outcome,
            displays,
            is_loaded: is_loaded(),
            problem,
        };
        if !publish(update) {
            return;
        }
    }
}

fn try_out(displays: &[Display]) -> io::Result<()> {
    let calls: Vec<String> = in_order(displays)
        .map(|display| display.to_lua(displays))
        .collect();
    hyprland::evaluate(&calls.join(" "))
}

/// Those that stay on come first, so that there is always one.
fn in_order(displays: &[Display]) -> impl Iterator<Item = &Display> {
    let placed = displays.iter().filter(|display| display.is_placed());
    placed.chain(displays.iter().filter(|display| !display.is_placed()))
}

fn directory() -> io::Result<PathBuf> {
    let home = config::config_home()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "there is no home directory"))?;
    Ok(home.join("hypr"))
}

fn file() -> io::Result<PathBuf> {
    Ok(directory()?.join("rillway").join("monitors.lua"))
}

/// Returns nothing if there is no file yet.
fn saved() -> io::Result<String> {
    match fs::read_to_string(file()?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

fn is_loaded() -> bool {
    let main = directory().and_then(|directory| fs::read_to_string(directory.join("hyprland.lua")));
    main.is_ok_and(|main| loads_file(&main))
}

fn loads_file(main: &str) -> bool {
    main.lines()
        .any(|line| !line.trim_start().starts_with("--") && line.contains(MODULE))
}

/// Adds the loader to `hyprland.lua`, and takes it out again if Hyprland then finds new mistakes.
fn link() -> io::Result<()> {
    // The file can be a link into a repository, which has to stay one.
    let main = fs::canonicalize(directory()?.join("hyprland.lua")).map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound {
            io::Error::new(error.kind(), "There is no hyprland.lua")
        } else {
            error
        }
    })?;
    let old = fs::read_to_string(&main)?;
    if loads_file(&old) {
        return Ok(());
    }
    let mistakes = hyprland::config_errors()?;
    replace(&main, &with_loader(&old))?;
    let found = hyprland::reload().and_then(|()| hyprland::config_errors());
    if found.as_ref().is_ok_and(|found| *found == mistakes) {
        return Ok(());
    }
    replace(&main, &old)?;
    hyprland::reload()?;
    found?;
    Err(io::Error::other(
        "hyprland.lua has to load rillway.monitors, but not at its end",
    ))
}

fn with_loader(main: &str) -> String {
    let main = main.trim_end();
    let gap = if main.is_empty() { "" } else { "\n\n" };
    format!("{main}{gap}{LOADER}")
}

/// Hyprland never sees half of the new contents.
fn replace(file: &Path, contents: &str) -> io::Result<()> {
    let new = file.with_extension("lua.new");
    fs::write(&new, contents)?;
    fs::set_permissions(&new, fs::metadata(file)?.permissions())?;
    fs::rename(new, file)
}

fn save(displays: &[Display]) -> io::Result<()> {
    let file = file()?;
    if let Some(directory) = file.parent() {
        fs::create_dir_all(directory)?;
    }
    let new = file.with_extension("lua.new");
    fs::write(&new, compose(&saved()?, displays))?;
    fs::rename(new, file)
}

/// The contents of the file. Keeps the lines of other monitors.
fn compose(saved: &str, displays: &[Display]) -> String {
    let is_other = |line: &&str| {
        line.starts_with(LINE_START)
            && !displays
                .iter()
                .any(|display| line_of(line, &display.selector))
    };
    let others = saved.lines().filter(is_other).map(str::to_owned);
    let lines: Vec<String> = others
        .chain(in_order(displays).map(|display| display.to_lua(displays)))
        .collect();
    format!("{HEADER}\n{}\n", lines.join("\n"))
}

/// Whether a line sets up this monitor.
fn line_of(line: &str, selector: &str) -> bool {
    line.strip_prefix(LINE_START)
        .and_then(|rest| rest.strip_prefix(quote(selector).as_str()))
        .is_some_and(|rest| rest.starts_with(','))
}

/// Hyprland does not report this setting, only whether it is in use.
fn saved_sync(saved: &str, selector: &str) -> Option<AdaptiveSync> {
    let line = saved.lines().find(|line| line_of(line, selector))?;
    let (_, value) = line.rsplit_once(", vrr = ")?;
    let digits = value.split(|character: char| !character.is_ascii_digit());
    let number: usize = digits.into_iter().next()?.parse().ok()?;
    AdaptiveSync::ALL.get(number).copied()
}

fn read() -> io::Result<Vec<Display>> {
    let monitors: Vec<Monitor> = hyprland::ask("monitors all")?;
    Ok(convert(monitors, &saved().unwrap_or_default()))
}

/// How Hyprland describes a monitor.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Monitor {
    id: i32,
    name: String,
    #[serde(default)]
    description: String,
    width: i32,
    height: i32,
    refresh_rate: f64,
    x: i32,
    y: i32,
    scale: f64,
    transform: i32,
    disabled: bool,
    /// The number of another one, or "none".
    mirror_of: String,
    #[serde(default)]
    available_modes: Vec<String>,
    #[serde(default)]
    current_format: String,
    #[serde(default)]
    color_management_preset: String,
    sdr_brightness: Option<f64>,
    sdr_saturation: Option<f64>,
}

fn convert(monitors: Vec<Monitor>, saved: &str) -> Vec<Display> {
    let names: Vec<(i32, String)> = monitors
        .iter()
        .map(|monitor| (monitor.id, monitor.name.clone()))
        .collect();
    let descriptions: Vec<String> = monitors
        .iter()
        .map(|monitor| monitor.description.clone())
        .collect();
    let mut displays: Vec<Display> = monitors
        .into_iter()
        .map(|monitor| {
            // The connector can change, but only the description tells apart equal monitors.
            let same = descriptions
                .iter()
                .filter(|description| **description == monitor.description);
            let selector = if monitor.description.is_empty() || same.count() > 1 {
                monitor.name.clone()
            } else {
                format!("desc:{}", monitor.description)
            };
            let mut modes: Vec<Mode> = Vec::new();
            for mode in monitor
                .available_modes
                .iter()
                .filter_map(|it| Mode::parse(it))
            {
                if !modes.contains(&mode) {
                    modes.push(mode);
                }
            }
            let mut mode = Mode {
                width: monitor.width,
                height: monitor.height,
                rate: hundredths(monitor.refresh_rate),
            };
            // Unknown while it is off.
            if (mode.width <= 0 || mode.height <= 0)
                && let Some(first) = modes.first()
            {
                mode = *first;
            }
            // The list has rounded rates.
            let known = modes
                .iter()
                .find(|known| {
                    known.resolution() == mode.resolution() && known.rate.abs_diff(mode.rate) <= 2
                })
                .copied();
            match known {
                Some(known) => mode = known,
                None => modes.push(mode),
            }
            let is_changed = |value: &f64| (*value - 1.0).abs() > 0.001;
            Display {
                mirrors: monitor.mirror_of.parse().ok().and_then(|source: i32| {
                    let (_, name) = names.iter().find(|(id, _)| *id == source)?;
                    Some(name.clone())
                }),
                sync: saved_sync(saved, &selector),
                picture: Picture {
                    color_management: Some(monitor.color_management_preset)
                        .filter(|preset| !preset.is_empty() && preset != "srgb"),
                    has_ten_bits: monitor.current_format.contains("2101010"),
                    brightness: monitor.sdr_brightness.filter(is_changed),
                    saturation: monitor.sdr_saturation.filter(is_changed),
                },
                name: monitor.name,
                description: monitor.description,
                selector,
                modes,
                mode,
                x: monitor.x,
                y: monitor.y,
                scale: if monitor.scale > 0.0 {
                    (monitor.scale * f64::from(SCALE_STEPS)).round().max(1.0) as i32
                } else {
                    SCALE_STEPS
                },
                transform: monitor.transform.clamp(0, 7),
                is_on: !monitor.disabled,
            }
        })
        .collect();
    displays.sort_by(|a, b| a.name.cmp(&b.name));
    displays
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const MONITORS: &str = r#"[
        {"id": 0, "name": "DP-3", "description": "AOC Left", "width": 3840, "height": 2160,
         "refreshRate": 144.0, "x": 0, "y": 0, "scale": 1.0, "transform": 0, "disabled": false,
         "mirrorOf": "none", "currentFormat": "XRGB8888", "colorManagementPreset": "srgb",
         "sdrBrightness": 1.0, "sdrSaturation": 1.0,
         "availableModes": ["3840x2160@60.00Hz", "3840x2160@144.00Hz", "2560x1440@120.00Hz",
                            "2560x1440@60.00Hz", "1366x768@59.79Hz"]},
        {"id": 2, "name": "DP-5", "description": "AOC Middle", "width": 3840, "height": 2160,
         "refreshRate": 143.99, "x": 3840, "y": 0, "scale": 1.0, "transform": 0,
         "disabled": false, "mirrorOf": "none", "currentFormat": "XRGB2101010",
         "colorManagementPreset": "hdr", "sdrBrightness": 1.2, "sdrSaturation": 1.0,
         "availableModes": ["3840x2160@144.00Hz"]},
        {"id": 3, "name": "HDMI-A-3", "description": "A \"small\" one\\", "width": 1024,
         "height": 600, "refreshRate": 60.044, "x": 7680, "y": 0, "scale": 1.0, "transform": 2,
         "disabled": false, "mirrorOf": "none", "availableModes": ["1024x600@60.04Hz"]}
    ]"#;

    pub(crate) fn displays() -> Vec<Display> {
        convert(serde_json::from_str(MONITORS).unwrap(), "")
    }

    pub(crate) fn editor() -> DisplayEditor {
        let mut editor = DisplayEditor::default();
        editor.update(update(Outcome::Read, displays()), Instant::now());
        editor
    }

    impl DisplayEditor {
        /// As if Hyprland had made the changes.
        pub(crate) fn confirm_trial(&mut self, now: Instant) {
            self.update(update(Outcome::Tried, Vec::new()), now);
        }
    }

    fn update(outcome: Outcome, displays: Vec<Display>) -> Update {
        Update {
            outcome,
            displays,
            is_loaded: true,
            problem: None,
        }
    }

    fn places(editor: &DisplayEditor) -> Vec<(i32, i32)> {
        let displays = editor.displays().iter();
        displays.map(|display| (display.x, display.y)).collect()
    }

    #[test]
    fn monitors_become_lua() {
        let displays = displays();
        let lines: Vec<String> = displays.iter().map(|it| it.to_lua(&displays)).collect();
        assert_eq!(
            lines,
            [
                r#"hl.monitor({ output = "desc:AOC Left", mode = "3840x2160@144.00", position = "0x0", scale = 1, transform = 0, mirror = "", disabled = false })"#,
                r#"hl.monitor({ output = "desc:AOC Middle", mode = "3840x2160@144.00", position = "3840x0", scale = 1, transform = 0, mirror = "", disabled = false, cm = "hdr", bitdepth = 10, sdrbrightness = 1.2 })"#,
                r#"hl.monitor({ output = "desc:A \"small\" one\\", mode = "1024x600@60.04", position = "7680x0", scale = 1, transform = 2, mirror = "", disabled = false })"#,
            ]
        );
        assert_eq!(quote("a\n\u{7f}ä"), r#""a\010\127ä""#);
        assert_eq!(number(160.0 / 120.0), "1.333333");
        assert_eq!(number(10.0), "10");
    }

    #[test]
    fn equal_monitors_are_told_apart_by_their_connector() {
        let same = MONITORS.replace("AOC Middle", "AOC Left");
        let displays = convert(serde_json::from_str(&same).unwrap(), "");
        let selectors: Vec<&str> = displays.iter().map(|it| it.selector.as_str()).collect();
        assert_eq!(selectors[..2], ["DP-3", "DP-5"]);
    }

    #[test]
    fn other_monitors_keep_their_line() {
        let other = "hl.monitor({ output = \"desc:AOC Left 2\", mode = \"1x1@1\", vrr = 1 })";
        let saved = format!(
            "-- old\n{other}\nos.exit()\nhl.monitor({{ output = \"desc:AOC Left\", scale = 2, vrr = 2 }})\n"
        );
        let mut displays = convert(serde_json::from_str(MONITORS).unwrap(), &saved);
        assert_eq!(displays[0].sync, Some(AdaptiveSync::FullScreen));
        assert_eq!(displays[1].sync, None);
        displays[1].is_on = false;
        let new = compose(&saved, &displays);
        assert!(new.starts_with(&format!(
            "{HEADER}\n{other}\nhl.monitor({{ output = \"desc:AOC Left\", "
        )));
        assert_eq!(
            new.lines().filter(|line| line.starts_with("hl.")).count(),
            4
        );
        assert!(!new.contains("os.exit") && new.contains("disabled = false, vrr = 2 })"));
        // It comes last.
        let last = new.lines().last().unwrap();
        assert!(last.contains("AOC Middle") && last.contains("disabled = true"));
        assert_eq!(compose(&new, &displays), new);
    }

    #[test]
    fn the_configuration_is_only_extended_once() {
        let old = "hl.monitor({ output = \"\" })\n-- require(\"rillway.monitors\")\n\n";
        assert!(!loads_file(old));
        let new = with_loader(old);
        assert!(loads_file(&new) && new.starts_with(old.trim_end()) && new.ends_with("\nend\n"));
        assert_eq!(with_loader(""), LOADER);

        let mut editor = editor();
        assert_eq!(editor.handle(DisplayEvent::Link), None);
        editor.is_loaded = false;
        editor.handle(DisplayEvent::Transform(1));
        assert_eq!(editor.handle(DisplayEvent::Apply), None);
        assert_eq!(editor.handle(DisplayEvent::Link), Some(Request::Link));
        editor.update(update(Outcome::Read, displays()), Instant::now());
        assert!(editor.has_changes() && editor.is_loaded());
    }

    #[test]
    fn only_whole_scales_are_offered() {
        let mut displays = displays();
        let scales = displays[0].scales();
        assert_eq!(scales[..3], [60, 90, 120]);
        assert!(scales.contains(&160) && !scales.contains(&130));
        assert!(scales.len() <= MAX_RESOLUTIONS, "{scales:?}");
        displays[0].scale = 160;
        displays[0].set_resolution((1366, 768));
        assert_eq!((displays[0].mode.rate, displays[0].scale), (5979, 120));
        assert_eq!(displays[0].resolutions()[0], (3840, 2160));
        assert_eq!(displays[0].rates((2560, 1440)), [12000, 6000]);
    }

    #[test]
    fn dragged_monitors_snap_to_the_others() {
        let mut editor = editor();
        // Below the right edge of the middle one.
        editor.handle(DisplayEvent::Move(2, 6700.0, 2300.0));
        assert_eq!(places(&editor), [(0, 0), (3840, 0), (6656, 2160)]);
        // On top of another one, it goes to the nearest free edge.
        editor.handle(DisplayEvent::Move(2, 100.0, 900.0));
        assert_eq!(places(&editor), [(1024, 0), (4864, 0), (0, 780)]);
        // Swaps the large ones.
        editor.handle(DisplayEvent::Discard);
        editor.handle(DisplayEvent::Move(0, 8000.0, 100.0));
        assert!(!has_overlaps(editor.displays()));
        assert_eq!(places(&editor)[1].0, 0);
        assert_eq!(editor.selected().unwrap().0, 0);
    }

    #[test]
    fn neighbours_make_room() {
        let mut editor = editor();
        editor.handle(DisplayEvent::Select(1));
        let double = editor.displays()[1]
            .scales()
            .iter()
            .position(|scale| *scale == 240);
        editor.handle(DisplayEvent::Scale(double.unwrap()));
        assert_eq!(places(&editor), [(0, 0), (3840, 0), (5760, 0)]);
        editor.handle(DisplayEvent::Transform(1));
        assert_eq!(editor.displays()[1].size(), (1080, 1920));
        assert_eq!(places(&editor)[2], (4920, 0));
        // The gap closes, and it returns at the end.
        editor.handle(DisplayEvent::Toggle);
        assert_eq!(places(&editor)[2], (3840, 0));
        editor.handle(DisplayEvent::Toggle);
        assert_eq!(places(&editor)[1], (4864, 0));
        assert!(!has_overlaps(editor.displays()));
    }

    #[test]
    fn one_monitor_always_stays() {
        let mut editor = editor();
        for index in 0..3 {
            editor.handle(DisplayEvent::Select(index));
            editor.handle(DisplayEvent::Toggle);
        }
        let on: Vec<bool> = editor.displays().iter().map(|it| it.is_on).collect();
        assert_eq!(on, [false, false, true]);
        assert!(!editor.can_give_way() && editor.sources().is_empty());
        editor.handle(DisplayEvent::Mirror(1));
        assert_eq!(editor.displays()[2].mirrors, None);
    }

    #[test]
    fn mirrors_end_with_their_source() {
        let mut editor = editor();
        editor.handle(DisplayEvent::Select(2));
        editor.handle(DisplayEvent::Mirror(2));
        assert_eq!(editor.displays()[2].mirrors.as_deref(), Some("DP-5"));
        let lua = editor.displays()[2].to_lua(editor.displays());
        assert!(lua.contains(", mirror = \"desc:AOC Middle\""), "{lua}");
        editor.handle(DisplayEvent::Select(1));
        // Would be a mirror of a mirror.
        assert!(editor.sources().is_empty());
        editor.handle(DisplayEvent::Toggle);
        assert_eq!(editor.displays()[2].mirrors, None);
        assert_eq!(places(&editor)[2], (3840, 0));
    }

    #[test]
    fn unconfirmed_changes_are_undone() {
        let now = Instant::now();
        let mut editor = editor();
        assert_eq!(editor.handle(DisplayEvent::Apply), None);
        editor.handle(DisplayEvent::Transform(1));
        let draft = editor.displays().to_vec();
        assert_eq!(
            editor.handle(DisplayEvent::Apply),
            Some(Request::Try(draft.clone()))
        );
        // Nothing can change meanwhile.
        editor.handle(DisplayEvent::Toggle);
        assert_eq!(editor.handle(DisplayEvent::Keep), None);
        editor.update(update(Outcome::Tried, draft.clone()), now);
        editor.update(update(Outcome::Read, Vec::new()), now);
        assert_eq!(editor.displays(), draft);
        assert_eq!(editor.seconds_left(now), Some(15));
        assert_eq!(editor.tick(now + TRIAL / 2), None);
        assert_eq!(editor.tick(now + TRIAL), Some(Request::Restore));
        assert_eq!(editor.tick(now + TRIAL), None);
        editor.update(update(Outcome::Settled, displays()), now);
        assert!(!editor.has_changes() && !editor.is_waiting());

        editor.handle(DisplayEvent::Sync(2));
        assert!(editor.handle(DisplayEvent::Apply).is_some());
        editor.update(update(Outcome::Tried, displays()), now);
        assert!(matches!(
            editor.handle(DisplayEvent::Keep),
            Some(Request::Keep(kept)) if kept[0].sync == Some(AdaptiveSync::On)
        ));
    }

    #[test]
    fn new_monitors_replace_unapplied_changes() {
        let now = Instant::now();
        let mut editor = editor();
        editor.handle(DisplayEvent::Select(2));
        editor.handle(DisplayEvent::Transform(1));
        editor.update(update(Outcome::Read, displays()), now);
        assert!(editor.has_changes());
        editor.update(update(Outcome::Read, displays()[..1].to_vec()), now);
        assert!(!editor.has_changes());
        assert_eq!(editor.selected().unwrap().0, 0);
    }
}
