//! Reads the settings: `deploy.cfg` comes from the user's dotfiles and is never changed.
//! `user.cfg` takes precedence and contains what was changed with Rillway.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    time::SystemTime,
};

use serde::Deserialize;
use toml::Table;
use toml_edit::{DocumentMut, Item};

const DEPLOYED: &str = "deploy.cfg";
const CHANGED: &str = "user.cfg";
const HEADER: &str = "# Written by Rillway. These settings take precedence over deploy.cfg.\n\n";

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Settings {
    pub(crate) wallpaper: Wallpaper,
    pub(crate) theme: Theme,
    pub(crate) font: Font,
    pub(crate) bar: Bar,
    pub(crate) dashboard: Dashboard,
    pub(crate) tray: Tray,
    pub(crate) notifications: Notifications,
    pub(crate) lock: Lock,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Wallpaper {
    /// Where the picker looks for images.
    pub(crate) folder: String,
    /// Empty for none.
    pub(crate) image: String,
    /// Other images for some monitors, by the name of their connector.
    pub(crate) monitors: BTreeMap<String, String>,
    pub(crate) transition: Transition,
    /// In milliseconds.
    pub(crate) duration: u32,
}

impl Default for Wallpaper {
    fn default() -> Self {
        Self {
            folder: "~/wallpapers".into(),
            image: String::new(),
            monitors: BTreeMap::new(),
            transition: Transition::default(),
            duration: 1400,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Transition {
    #[default]
    Glitch,
    None,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Theme {
    /// Whether to color other applications like the wallpaper.
    pub(crate) matugen: bool,
    pub(crate) mode: Mode,
    /// A scheme type of matugen.
    pub(crate) scheme: String,
    /// From -1 to 1.
    pub(crate) contrast: f64,
    pub(crate) templates: Vec<String>,
    /// Whether to run those in `~/.config/matugen/config.toml`, too.
    pub(crate) user_templates: bool,
    pub(crate) colors: Colors,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            matugen: true,
            mode: Mode::default(),
            scheme: "scheme-tonal-spot".into(),
            contrast: 0.0,
            templates: crate::theme::TEMPLATES
                .iter()
                .map(|template| template.name.to_owned())
                .collect(),
            user_templates: true,
            colors: Colors::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    #[default]
    Dark,
    Light,
}

impl Mode {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

impl Transition {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Glitch => "glitch",
            Self::None => "none",
        }
    }
}

/// The fonts of Rillway itself.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Font {
    pub(crate) family: String,
    pub(crate) clocks: String,
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: crate::fonts::BUILT_IN.into(),
            clocks: crate::fonts::DIGITAL.into(),
        }
    }
}

/// The colors of Rillway itself.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Colors {
    #[default]
    Cyberpunk,
    Wallpaper,
}

impl Colors {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Cyberpunk => "cyberpunk",
            Self::Wallpaper => "wallpaper",
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Tray {
    /// The IDs of the icons that are only in the window behind the arrow.
    pub(crate) hidden: Vec<String>,
}

/// What locking and unlocking sound like.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum SoundStyle {
    #[default]
    Latch,
    Notes,
    Power,
    Servo,
    Glass,
    Pulse,
    Hologram,
    Neon,
    Hacked,
    Street,
}

impl SoundStyle {
    pub(crate) const ALL: [Self; 10] = [
        Self::Latch,
        Self::Notes,
        Self::Power,
        Self::Servo,
        Self::Glass,
        Self::Pulse,
        Self::Hologram,
        Self::Neon,
        Self::Hacked,
        Self::Street,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Latch => "latch",
            Self::Notes => "notes",
            Self::Power => "power",
            Self::Servo => "servo",
            Self::Glass => "glass",
            Self::Pulse => "pulse",
            Self::Hologram => "hologram",
            Self::Neon => "neon",
            Self::Hacked => "hacked",
            Self::Street => "street",
        }
    }

    pub(crate) fn details(self) -> &'static str {
        match self {
            Self::Latch => "A door latch",
            Self::Notes => "Soft notes",
            Self::Power => "A hum switches off and on",
            Self::Servo => "A small motor",
            Self::Glass => "Glassy chimes",
            Self::Pulse => "A muted synth bass",
            Self::Hologram => "Collapses and powers up",
            Self::Neon => "Dark synths, loud",
            Self::Hacked => "Broken connection, loud",
            Self::Street => "Distorted bass, loud",
        }
    }
}

/// The lock screen.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Lock {
    /// Whether locking and unlocking can be heard.
    pub(crate) sounds: bool,
    pub(crate) sound_style: SoundStyle,
    /// From 0 to 1.
    pub(crate) sound_volume: f32,
    /// Shown next to the name. Empty for the picture of the account.
    pub(crate) picture: String,
    /// Whether to lock before the computer sleeps.
    pub(crate) before_sleep: bool,
    /// Whether to show the contents of the windows.
    pub(crate) window_pictures: bool,
    /// Whether to show what is playing.
    pub(crate) music: bool,
    /// Whether a finger can replace the password.
    pub(crate) fingerprint: bool,
}

impl Default for Lock {
    fn default() -> Self {
        Self {
            sounds: true,
            sound_style: SoundStyle::default(),
            sound_volume: 0.5,
            picture: String::new(),
            before_sleep: true,
            window_pictures: true,
            music: true,
            fingerprint: true,
        }
    }
}

/// A part of the bar.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Element {
    Apps,
    Notifications,
    Desktops,
    Window,
    Clock,
    Media,
    Tray,
    System,
    ControlCenter,
    Activity,
    KdeConnect,
}

impl Element {
    pub(crate) const ALL: [Self; 11] = [
        Self::Apps,
        Self::Notifications,
        Self::Desktops,
        Self::Window,
        Self::Clock,
        Self::Media,
        Self::Tray,
        Self::System,
        Self::ControlCenter,
        Self::Activity,
        Self::KdeConnect,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Apps => "apps",
            Self::Notifications => "notifications",
            Self::Desktops => "desktops",
            Self::Window => "window",
            Self::Clock => "clock",
            Self::Media => "media",
            Self::Tray => "tray",
            Self::System => "system",
            Self::ControlCenter => "control-center",
            Self::Activity => "activity",
            Self::KdeConnect => "kde-connect",
        }
    }
}

/// What the bars contain, from left to right.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Bar {
    /// Otherwise there are none on any monitor, whatever their own settings are.
    pub(crate) enabled: bool,
    /// How solid the background is, from 0 to 1.
    pub(crate) opacity: f32,
    pub(crate) left: Vec<Element>,
    pub(crate) center: Vec<Element>,
    pub(crate) right: Vec<Element>,
    /// On all monitors.
    pub(crate) hidden: Vec<Element>,
    /// By the name of their connector.
    pub(crate) monitors: BTreeMap<String, BarMonitor>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct BarMonitor {
    pub(crate) enabled: bool,
    /// In addition to those that are hidden everywhere.
    pub(crate) hidden: Vec<Element>,
}

impl Default for BarMonitor {
    fn default() -> Self {
        Self {
            enabled: true,
            hidden: Vec::new(),
        }
    }
}

impl Default for Bar {
    fn default() -> Self {
        let [left, center, right] = [0..4, 4..5, 5..10].map(|range| Element::ALL[range].to_vec());
        Self {
            enabled: true,
            opacity: 0.7,
            left,
            center,
            right,
            hidden: Vec::new(),
            monitors: BTreeMap::new(),
        }
    }
}

impl Bar {
    fn groups(&mut self) -> [&mut Vec<Element>; 3] {
        [&mut self.left, &mut self.center, &mut self.right]
    }

    /// Contains every element exactly once. Those that are in no group are hidden in their
    /// usual one.
    pub(crate) fn completed(&self) -> Self {
        let mut bar = self.clone();
        let mut known = Vec::new();
        for group in bar.groups() {
            group.retain(|element| {
                let is_new = !known.contains(element);
                known.push(*element);
                is_new
            });
        }
        let mut usual = Self::default();
        for (group, usual) in bar.groups().into_iter().zip(usual.groups()) {
            group.extend(usual.iter().filter(|element| !known.contains(element)));
        }
        if !known.contains(&Element::KdeConnect) {
            let position = bar
                .right
                .iter()
                .position(|element| *element == Element::ControlCenter)
                .or_else(|| {
                    bar.right
                        .iter()
                        .position(|element| *element == Element::System)
                        .map(|index| index + 1)
                })
                .unwrap_or(bar.right.len());
            bar.right.insert(position, Element::KdeConnect);
        }
        for element in Element::ALL {
            if !known.contains(&element) && !bar.hidden.contains(&element) {
                bar.hidden.push(element);
            }
        }
        bar
    }

    pub(crate) fn is_hidden(&self, element: Element, monitor: &str) -> bool {
        let special = self.monitors.get(monitor);
        self.hidden.contains(&element)
            || special.is_some_and(|monitor| monitor.hidden.contains(&element))
    }

    pub(crate) fn is_enabled(&self, monitor: &str) -> bool {
        self.enabled && self.monitors.get(monitor).is_none_or(|bar| bar.enabled)
    }

    /// Shows or hides something on one monitor, or on all of them.
    pub(crate) fn toggle(&mut self, element: Element, monitor: Option<&str>) {
        let hidden = match monitor {
            Some(monitor) => &mut self.monitors.entry(monitor.into()).or_default().hidden,
            None => &mut self.hidden,
        };
        if hidden.contains(&element) {
            hidden.retain(|known| *known != element);
        } else {
            hidden.push(element);
        }
    }

    /// Moves something by one position, or into the next group at the end of its own.
    pub(crate) fn shift(&mut self, element: Element, forward: bool) {
        let groups = self.groups();
        let place = groups.iter().enumerate().find_map(|(index, group)| {
            Some((index, group.iter().position(|known| *known == element)?))
        });
        let Some((group, position)) = place else {
            return;
        };
        if forward && position + 1 < groups[group].len() {
            groups[group].swap(position, position + 1);
        } else if !forward && position > 0 {
            groups[group].swap(position, position - 1);
        } else if forward && group + 1 < groups.len() {
            groups[group].remove(position);
            groups[group + 1].insert(0, element);
        } else if !forward && group > 0 {
            groups[group].remove(position);
            groups[group - 1].push(element);
        }
    }
}

/// Shows how busy the computer is behind the windows.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Dashboard {
    /// The names of the connectors of the monitors that show it.
    pub(crate) monitors: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub(crate) struct Notifications {
    pub(crate) do_not_disturb: bool,
}

/// Tells whether a file was changed. `None` if it does not exist.
type Version = Option<(SystemTime, u64)>;

pub(crate) struct Config {
    directory: PathBuf,
    versions: [Version; 2],
    /// Without the changes of the user.
    deployed: Settings,
    settings: Settings,
}

impl Config {
    pub(crate) fn load(directory: PathBuf) -> Self {
        let mut config = Self {
            directory,
            versions: [None; 2],
            deployed: Settings::default(),
            settings: Settings::default(),
        };
        config.read();
        config
    }

    /// The files, and whether the first one exists.
    pub(crate) fn paths(&self) -> ([PathBuf; 2], bool) {
        let paths = [DEPLOYED, CHANGED].map(|name| self.directory.join(name));
        (paths, self.versions[0].is_some())
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Reads the files again if one was changed, and returns whether that changed anything.
    pub(crate) fn reload(&mut self) -> bool {
        if self.current_versions() == self.versions {
            return false;
        }
        let old = self.settings.clone();
        self.read();
        self.settings != old
    }

    fn read(&mut self) {
        self.versions = self.current_versions();
        let layer = |name| {
            read_table(&self.directory.join(name)).unwrap_or_else(|error| {
                eprintln!("rillway: {name} is ignored: {error}");
                Table::new()
            })
        };
        let (deployed, changed) = (layer(DEPLOYED), layer(CHANGED));
        let mut merged = deployed.clone();
        merge(&mut merged, changed);
        // A mistake in one file must not disable the other.
        self.deployed = deployed.try_into().unwrap_or_else(|error| {
            eprintln!("rillway: {DEPLOYED} is ignored: {error}");
            Settings::default()
        });
        self.settings = merged.try_into().unwrap_or_else(|error| {
            eprintln!("rillway: {CHANGED} is ignored: {error}");
            self.deployed.clone()
        });
    }

    /// Saves an image for one monitor, or for all of them.
    pub(crate) fn set_wallpaper(&mut self, image: &Path, monitor: Option<&str>) -> io::Result<()> {
        let image = Some(toml_edit::value(shorten(image)));
        if let Some(monitor) = monitor {
            return self.change(&[(&["wallpaper", "monitors", monitor], image)]);
        }
        // Those from the dotfiles can only be replaced, the others are not needed anymore.
        let deployed = &self.deployed.wallpaper.monitors;
        let monitors: Vec<(String, Option<Item>)> = self
            .settings
            .wallpaper
            .monitors
            .keys()
            .map(|name| {
                let empty = deployed.contains_key(name).then(|| toml_edit::value(""));
                (name.clone(), empty)
            })
            .collect();
        let keys: Vec<[&str; 3]> = monitors
            .iter()
            .map(|(name, _)| ["wallpaper", "monitors", name])
            .collect();
        let mut changes: Vec<(&[&str], Option<Item>)> = vec![(&["wallpaper", "image"], image)];
        for (keys, (_, empty)) in keys.iter().zip(monitors.iter()) {
            changes.push((keys, empty.clone()));
        }
        self.change(&changes)
    }

    fn current_versions(&self) -> [Version; 2] {
        [DEPLOYED, CHANGED].map(|name| {
            let metadata = fs::metadata(self.directory.join(name)).ok()?;
            Some((metadata.modified().ok()?, metadata.len()))
        })
    }

    /// Changes settings in `user.cfg`. `None` returns to the one from `deploy.cfg`.
    pub(crate) fn change(&mut self, changes: &[(&[&str], Option<Item>)]) -> io::Result<()> {
        let path = self.directory.join(CHANGED);
        // Read again, because it may have been edited. Never replaces a file with mistakes.
        let text = read_text(&path)?;
        let mut document: DocumentMut = text.parse().map_err(io::Error::other)?;
        let header = if text.is_empty() { HEADER } else { "" };
        for (keys, value) in changes {
            set(document.as_item_mut(), keys, value.clone())?;
        }
        fs::create_dir_all(&self.directory)?;
        // Dotfiles may have put a link there, which has to stay.
        let path = fs::canonicalize(&path).unwrap_or(path);
        let new = path.with_extension("cfg.new");
        fs::write(&new, format!("{header}{document}"))?;
        fs::rename(new, path)?;
        self.read();
        Ok(())
    }
}

fn read_text(path: &Path) -> io::Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        result => result,
    }
}

fn read_table(path: &Path) -> Result<Table, String> {
    let text = read_text(path).map_err(|error| error.to_string())?;
    text.parse()
        .map_err(|error: toml::de::Error| error.to_string())
}

/// Tables are combined, everything else is replaced.
fn merge(base: &mut Table, changes: Table) {
    for (key, value) in changes {
        match (base.get_mut(&key), value) {
            (Some(toml::Value::Table(base)), toml::Value::Table(value)) => merge(base, value),
            (_, value) => {
                base.insert(key, value);
            }
        }
    }
}

fn set(item: &mut Item, keys: &[&str], value: Option<Item>) -> io::Result<()> {
    let Some((key, rest)) = keys.split_first() else {
        return Ok(());
    };
    let table = item
        .as_table_like_mut()
        .ok_or_else(|| io::Error::other(format!("{key:?} does not belong to a section")))?;
    if !rest.is_empty() {
        if table.get(key).is_none() {
            if value.is_none() {
                return Ok(());
            }
            table.insert(key, toml_edit::table());
        }
        return table
            .get_mut(key)
            .map_or(Ok(()), |item| set(item, rest, value));
    }
    match value {
        Some(value) => table.insert(key, value),
        None => table.remove(key),
    };
    Ok(())
}

/// Finds one of the directories that the XDG specification defines.
fn xdg_directory(variable: &str, fallback: &str) -> Option<PathBuf> {
    env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(home()?.join(fallback)))
}

pub(crate) fn home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

pub(crate) fn config_home() -> Option<PathBuf> {
    xdg_directory("XDG_CONFIG_HOME", ".config")
}

pub(crate) fn cache_home() -> Option<PathBuf> {
    xdg_directory("XDG_CACHE_HOME", ".cache")
}

pub(crate) fn data_home() -> Option<PathBuf> {
    xdg_directory("XDG_DATA_HOME", ".local/share")
}

/// Replaces a leading `~`.
pub(crate) fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix('~'), home()) {
        (Some(""), Some(home)) => home,
        (Some(rest), Some(home)) if rest.starts_with('/') => home.join(&rest[1..]),
        _ => path.into(),
    }
}

/// Writes the home directory as `~`, so that the file works for other users as well.
pub(crate) fn shorten(path: &Path) -> String {
    home()
        .and_then(|home| Some(format!("~/{}", path.strip_prefix(home).ok()?.display())))
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> io::Result<Self> {
            let path =
                env::temp_dir().join(format!("rillway-config-{name}-{}", std::process::id()));
            fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        fn write(&self, name: &str, text: &str) -> io::Result<()> {
            fs::write(self.0.join(name), text)
        }

        fn read(&self, name: &str) -> io::Result<String> {
            fs::read_to_string(self.0.join(name))
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            // Only left behind in the temporary directory.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn user_settings_take_precedence() -> io::Result<()> {
        let directory = Directory::new("precedence")?;
        assert_eq!(
            Config::load(directory.0.clone()).settings(),
            &Settings::default()
        );
        directory.write(
            DEPLOYED,
            "[wallpaper]\nimage = 'a.png'\nduration = 500\n[wallpaper.monitors]\nA = '1'\n",
        )?;
        directory.write(CHANGED, "[wallpaper]\nimage = 'b.png'\nmonitors.B = '2'\n")?;
        let config = Config::load(directory.0.clone());
        let wallpaper = &config.settings().wallpaper;
        assert_eq!(
            (wallpaper.image.as_str(), wallpaper.duration),
            ("b.png", 500)
        );
        assert_eq!(wallpaper.monitors.len(), 2);
        // Not mentioned anywhere.
        assert_eq!(wallpaper.folder, "~/wallpapers");
        Ok(())
    }

    #[test]
    fn mistakes_only_disable_their_own_file() -> io::Result<()> {
        let directory = Directory::new("mistakes")?;
        directory.write(DEPLOYED, "[wallpaper]\nduration = 500\n")?;
        for wrong in ["[wallpaper\n", "[wallpaper]\nduration = 'long'\n"] {
            directory.write(CHANGED, wrong)?;
            let config = Config::load(directory.0.clone());
            assert_eq!(config.settings().wallpaper.duration, 500);
        }
        // It is not replaced either, so that nothing in it gets lost.
        directory.write(CHANGED, "[wallpaper\n")?;
        let mut config = Config::load(directory.0.clone());
        let change: (&[&str], _) = (&["theme", "matugen"], Some(toml_edit::value(false)));
        assert!(config.change(&[change]).is_err());
        assert_eq!(directory.read(CHANGED)?, "[wallpaper\n");
        Ok(())
    }

    #[test]
    fn changes_are_written_to_the_user_file_only() -> io::Result<()> {
        let directory = Directory::new("changes")?;
        let deployed = "[wallpaper]\nimage = 'a.png'\n";
        directory.write(DEPLOYED, deployed)?;
        let mut config = Config::load(directory.0.clone());
        let image: &[&str] = &["wallpaper", "image"];
        let monitor: &[&str] = &["wallpaper", "monitors", "DP-1"];
        config.change(&[
            (image, Some(toml_edit::value("b.png"))),
            (monitor, Some(toml_edit::value("c.png"))),
        ])?;
        assert_eq!(config.settings().wallpaper.image, "b.png");
        assert_eq!(config.settings().wallpaper.monitors["DP-1"], "c.png");
        assert_eq!(directory.read(DEPLOYED)?, deployed);
        assert!(directory.read(CHANGED)?.starts_with(HEADER));

        // Comments of the user stay.
        let text = directory.read(CHANGED)? + "\n# Mine\n[theme]\nmatugen = false\n";
        directory.write(CHANGED, &text)?;
        assert!(config.reload());
        assert!(!config.reload());
        config.change(&[(image, None), (monitor, None)])?;
        assert_eq!(config.settings().wallpaper.image, "a.png");
        assert!(config.settings().wallpaper.monitors.is_empty());
        assert!(!config.settings().theme.matugen);
        assert!(directory.read(CHANGED)?.contains("# Mine\n"));
        Ok(())
    }

    #[test]
    fn wallpapers_for_all_monitors_replace_the_special_ones() -> io::Result<()> {
        let directory = Directory::new("wallpapers")?;
        directory.write(DEPLOYED, "[wallpaper.monitors]\nA = '/a.png'\n")?;
        let mut config = Config::load(directory.0.clone());
        config.set_wallpaper(Path::new("/b.png"), Some("B"))?;
        let monitors = &config.settings().wallpaper.monitors;
        assert_eq!(
            (monitors["A"].as_str(), monitors["B"].as_str()),
            ("/a.png", "/b.png")
        );
        config.set_wallpaper(Path::new("/c.png"), None)?;
        let wallpaper = &config.settings().wallpaper;
        assert_eq!(wallpaper.image, "/c.png");
        assert_eq!(wallpaper.monitors.len(), 1);
        assert_eq!(wallpaper.monitors["A"], "");
        Ok(())
    }

    #[test]
    fn elements_move_through_the_groups() {
        let mut bar = Bar::default();
        bar.shift(Element::Apps, false);
        assert_eq!(bar, Bar::default());
        bar.shift(Element::Window, true);
        assert_eq!(bar.center, [Element::Window, Element::Clock]);
        bar.shift(Element::Window, true);
        assert_eq!(bar.center, [Element::Clock, Element::Window]);
        bar.shift(Element::Window, true);
        assert_eq!(bar.right[..2], [Element::Window, Element::Media]);
        for _ in 0..3 {
            bar.shift(Element::Window, false);
        }
        assert_eq!(bar, Bar::default());
    }

    #[test]
    fn missing_elements_are_hidden_and_others_only_shown_once() {
        let bar = Bar {
            left: vec![Element::Clock, Element::Apps, Element::Clock],
            center: vec![Element::Apps],
            right: Vec::new(),
            ..Bar::default()
        };
        let bar = bar.completed();
        assert_eq!(bar.left[..2], [Element::Clock, Element::Apps]);
        assert_eq!(bar.center, []);
        assert_eq!(bar.hidden.len(), Element::ALL.len() - 2);
        assert_eq!(bar.left.len() + bar.right.len(), Element::ALL.len());
        assert_eq!(bar.completed(), bar);
    }

    #[test]
    fn element_names_are_the_ones_of_the_file() -> Result<(), toml::de::Error> {
        for element in Element::ALL {
            let bar: Bar = toml::from_str(&format!("left = [{:?}]", element.name()))?;
            assert_eq!(bar.left, [element]);
        }
        Ok(())
    }

    #[test]
    fn links_to_dotfiles_stay() -> io::Result<()> {
        let directory = Directory::new("links")?;
        directory.write("target.cfg", "")?;
        std::os::unix::fs::symlink("target.cfg", directory.0.join(CHANGED))?;
        let mut config = Config::load(directory.0.clone());
        let change: (&[&str], _) = (&["theme", "matugen"], Some(toml_edit::value(false)));
        config.change(&[change])?;
        assert!(directory.0.join(CHANGED).is_symlink());
        assert!(directory.read("target.cfg")?.contains("matugen = false"));
        Ok(())
    }

    #[test]
    fn example_contains_the_defaults() {
        let example: Table = include_str!("../deploy.example.cfg").parse().unwrap();
        assert_eq!(example.try_into::<Settings>(), Ok(Settings::default()));
    }

    #[test]
    fn home_is_expanded_and_shortened() {
        let home = home().unwrap();
        assert_eq!(expand("~/a b.png"), home.join("a b.png"));
        assert_eq!(expand("~"), home);
        assert_eq!(expand("~other/a"), PathBuf::from("~other/a"));
        assert_eq!(shorten(&home.join("a b.png")), "~/a b.png");
        assert_eq!(shorten(Path::new("/a")), "/a");
    }
}
