//! Shows the settings and turns clicks into changes of them.

use std::{collections::HashMap, path::Path};

use slint::{Color, ModelRc, SharedString};
use toml_edit::{Array, Item, Table, value};

use crate::{
    BarRow, FontTile, SchemeTile, SelectOption, SettingsPage, SettingsWindow, TemplateRow,
    avatar::Avatar,
    config::{self, Colors, Config, Element, Mode, Settings, SoundStyle, Transition},
    fonts,
    launcher::Key,
    models,
    palette::Rgb,
    sounds,
    theme::{self, Preview, TEMPLATES},
};

/// The size at first, if the monitor is large enough.
pub(crate) const SIZE: (u32, u32) = (1040, 640);
/// Below it, the settings would no longer fit next to their names.
pub(crate) const MIN_SIZE: (u32, u32) = (580, 552);
struct Page {
    title: &'static str,
    details: &'static str,
    /// What the search finds, besides the title.
    settings: &'static [&'static str],
}

/// In the order of their contents in `settings.slint`.
const PAGES: [Page; 9] = [
    Page {
        title: "Wallpaper",
        details: "Image, folder, animation",
        settings: &["Image", "Folder", "Glitch animation", "Length", "Random"],
    },
    Page {
        title: "Bar",
        details: "Layout, buttons, screens",
        settings: &[
            "Disable all",
            "Background",
            "App menu",
            "Notifications",
            "Desktops",
            "Focused window",
            "Clock",
            "Media controls",
            "Tray",
            "System usage",
            "KDE Connect",
            "Control center",
            "Activity",
            "Screens",
        ],
    },
    Page {
        title: "Dashboard",
        details: "System monitor on a screen",
        settings: &["Full-screen system monitor"],
    },
    Page {
        title: "Monitors",
        details: "Arrangement, resolution, scale",
        settings: &[
            "Arrangement",
            "Resolution",
            "Refresh rate",
            "Scale",
            "Rotation",
            "Mirror",
            "Adaptive sync",
            "VRR",
        ],
    },
    Page {
        title: "Colors",
        details: "Dark mode, scheme, contrast",
        settings: &[
            "Colors of the bar",
            "Dark mode",
            "Light mode",
            "Contrast",
            "Scheme",
        ],
    },
    Page {
        title: "Font",
        details: "Of texts and clocks",
        settings: &["Typeface", "Clocks"],
    },
    Page {
        title: "Lock screen",
        details: "Picture, privacy, sound",
        settings: &[
            "Logo",
            "Picture",
            "Window contents",
            "Music",
            "Fingerprint",
            "Sleep",
            "Sound",
            "Mute",
            "Volume",
        ],
    },
    Page {
        title: "Apps",
        details: "Which ones matugen colors",
        settings: &[
            "Matugen",
            "GTK",
            "Hyprland",
            "Qt",
            "KDE",
            "Kitty",
            "Vencord",
            "Dgop",
            "My templates",
        ],
    },
    Page {
        title: "Config",
        details: "Files, reset, version",
        settings: &["deploy.cfg", "user.cfg", "Reset", "Version"],
    },
];

/// The position of the page with the fonts, whose names can be searched, too.
const FONTS: usize = 5;

impl Page {
    /// Which settings contain the text, or `None` if there is nothing. It has to be in lower case.
    fn find(&self, text: &str) -> Option<String> {
        let contains = |name: &str| name.to_lowercase().contains(text);
        let found: Vec<&str> = self
            .settings
            .iter()
            .copied()
            .filter(|name| contains(name))
            .collect();
        if text.is_empty() || (found.is_empty() && contains(self.title)) {
            Some(self.details.into())
        } else {
            (!found.is_empty()).then(|| found.join(", "))
        }
    }
}

/// The shortest transition and the range above it, in milliseconds.
const DURATIONS: (f32, f32) = (200.0, 2800.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SettingsEvent {
    Matugen(bool),
    Light(bool),
    WallpaperColors(bool),
    /// The sliders, from 0 to 1.
    Contrast(f32),
    Duration(f32),
    /// Contain the position in the list.
    Scheme(usize),
    /// Whether to choose the font of the clocks, instead of the one of the text.
    ClockFont(bool),
    Font(usize),
    Template(usize),
    Glitch(bool),
    /// Returns to the picture of the account.
    RemoveLockPicture,
    WindowPictures(bool),
    Fingerprint(bool),
    LockBeforeSleep(bool),
    LockMusic(bool),
    LockSounds(bool),
    /// Contains the position in `SoundStyle::ALL`.
    SoundStyle(usize),
    LockVolume(f32),
    /// Which bars to change: 0 for all, or a monitor.
    Screen(usize),
    /// Turns the chosen bars on or off.
    ToggleBars,
    BarOpacity(f32),
    /// Contain the position in `Element::ALL`.
    ToggleElement(usize),
    /// The second value is whether to move it to the right.
    MoveElement(usize, bool),
    /// Contains the position among the monitors.
    ToggleDashboard(usize),
    /// Contains the position among all pages.
    Page(usize),
    /// Returns to `deploy.cfg`.
    Reset,
}

/// Settings to write. `None` removes them from `user.cfg`.
pub(crate) type Changes = Vec<(&'static [&'static str], Option<Item>)>;

#[derive(Default)]
pub(crate) struct SettingsView {
    page: usize,
    query: String,
    /// Why no file or folder could be chosen.
    dialog_problem: String,
    /// The names of the connected ones.
    monitors: Vec<String>,
    /// The position of the one whose bar is changed.
    screen: Option<usize>,
    kde_connect_available: bool,
    /// The families to choose from.
    fonts: &'static [String],
    chooses_clocks: bool,
    previews: HashMap<&'static str, Preview>,
    /// Why the colors could not be changed.
    problem: String,
    /// The picture on the lock screen, once it was loaded.
    avatar: Option<Avatar>,
}

impl SettingsView {
    pub(crate) fn set_kde_connect_available(&mut self, available: bool) -> bool {
        std::mem::replace(&mut self.kde_connect_available, available) != available
    }

    /// Returns whether there was a search to end.
    pub(crate) fn end_search(&mut self) -> bool {
        let was_searching = !self.query.is_empty();
        self.query.clear();
        was_searching
    }

    /// The pages that match the search, with what was found.
    fn matches(&self) -> Vec<(usize, String)> {
        let text = self.query.trim().to_lowercase();
        PAGES
            .iter()
            .enumerate()
            .filter_map(|(index, page)| {
                let details = page.find(&text).or_else(|| {
                    let fonts = self.found_fonts().len();
                    let is_found = index == FONTS && fonts > 0;
                    is_found
                        .then(|| format!("{fonts} {}", if fonts == 1 { "font" } else { "fonts" }))
                })?;
                Some((index, details))
            })
            .collect()
    }

    /// The positions of the fonts whose name contains the search.
    fn found_fonts(&self) -> Vec<usize> {
        let text = self.query.trim().to_lowercase();
        (0..self.fonts.len())
            .filter(|index| self.fonts[*index].to_lowercase().contains(&text))
            .collect()
    }

    /// All of them if the search was for something else.
    fn font_tiles(&self, family: &str) -> Vec<FontTile> {
        let mut shown = self.found_fonts();
        if shown.is_empty() {
            shown = (0..self.fonts.len()).collect();
        }
        shown
            .into_iter()
            .map(|index| FontTile {
                index: index as i32,
                name: self.fonts[index].as_str().into(),
                active: self.fonts[index] == family,
            })
            .collect()
    }

    /// Changes the search, or moves through its results.
    pub(crate) fn search(&mut self, key: &Key) {
        let query = self.query.clone();
        match key {
            Key::Launch => self.query.clear(),
            // Shortcuts would otherwise begin with a space.
            Key::Text(text) if self.query.is_empty() && text.trim().is_empty() => {}
            _ => key.edit(&mut self.query),
        }
        let matches = self.matches();
        let current = matches.iter().position(|(page, _)| *page == self.page);
        let last = matches.len().saturating_sub(1);
        let index = match key {
            Key::Move(rows) => current.unwrap_or(0).saturating_add_signed(*rows).min(last),
            Key::First => 0,
            Key::Last => last,
            // The names of fonts can also contain what is on other pages.
            _ if self.page == FONTS && current.is_some() => return,
            _ if self.query != query && !self.query.is_empty() => 0,
            _ => return,
        };
        if let Some((page, _)) = matches.get(index) {
            self.page = *page;
        }
    }

    pub(crate) fn update_preview(&mut self, scheme: &'static str, preview: Preview) {
        self.previews.insert(scheme, preview);
    }

    pub(crate) fn set_monitors(&mut self, monitors: Vec<String>) {
        if self.monitors != monitors {
            // The positions have changed.
            self.screen = None;
            self.monitors = monitors;
        }
    }

    pub(crate) fn set_fonts(&mut self, fonts: &'static [String]) {
        self.fonts = fonts;
    }

    fn monitor(&self) -> Option<&str> {
        self.monitors.get(self.screen?).map(String::as_str)
    }

    /// Whether the chosen bars are on, a description, and whether that can be changed.
    fn bar_state(&self, bar: &config::Bar) -> (bool, String, bool) {
        if let Some(monitor) = self.monitor() {
            let details = match (bar.enabled, bar.is_enabled(monitor)) {
                (false, _) => "Off on all screens",
                (true, true) => "On",
                (true, false) => "Off on this screen",
            };
            return (bar.is_enabled(monitor), details.into(), bar.enabled);
        }
        let off: Vec<&str> = self
            .monitors
            .iter()
            .map(String::as_str)
            .filter(|monitor| !bar.is_enabled(monitor))
            .collect();
        let details = if !bar.enabled {
            "Off on all screens".into()
        } else if off.is_empty() {
            "On".into()
        } else {
            format!("Off on {}", off.join(", "))
        };
        (bar.enabled, details, true)
    }

    fn bar_rows(&self, bar: &config::Bar) -> Vec<BarRow> {
        let bar = bar.completed();
        let monitor = self.monitor();
        let groups = [
            ("LEFT", &bar.left),
            ("CENTER", &bar.center),
            ("RIGHT", &bar.right),
        ];
        let mut rows = Vec::new();
        for (group, (heading, elements)) in groups.into_iter().enumerate() {
            for (position, element) in elements.iter().enumerate() {
                let installed = *element != Element::KdeConnect || self.kde_connect_available;
                let is_off = bar.hidden.contains(element);
                let special: Vec<&str> = bar
                    .monitors
                    .iter()
                    .filter(|(_, monitor)| monitor.hidden.contains(element))
                    .map(|(name, _)| name.as_str())
                    .collect();
                let (title, details) = describe(*element);
                let details = match monitor {
                    _ if !installed => "KDE Connect is not installed".into(),
                    Some(_) if is_off => "Off on all screens".into(),
                    None if !is_off && !special.is_empty() => {
                        format!("Off on {}", special.join(", "))
                    }
                    _ => details.to_owned(),
                };
                let is_last = group == 2 && position + 1 == elements.len();
                rows.push(BarRow {
                    element: Element::ALL
                        .iter()
                        .position(|known| known == element)
                        .unwrap_or_default() as i32,
                    heading: if position == 0 { heading } else { "" }.into(),
                    name: title.into(),
                    details: details.into(),
                    active: installed && !bar.is_hidden(*element, monitor.unwrap_or_default()),
                    available: installed && (monitor.is_none() || !is_off),
                    // The order is the same everywhere.
                    can_move_left: installed && monitor.is_none() && (group > 0 || position > 0),
                    can_move_right: installed && monitor.is_none() && !is_last,
                });
            }
        }
        rows
    }

    pub(crate) fn set_problem(&mut self, problem: String) {
        self.problem = problem;
    }

    pub(crate) fn set_avatar(&mut self, avatar: Option<Avatar>) {
        self.avatar = avatar;
    }

    pub(crate) fn set_dialog_problem(&mut self, problem: String) {
        self.dialog_problem = problem;
    }

    pub(crate) fn handle(&mut self, event: SettingsEvent, settings: &Settings) -> Changes {
        let (keys, value): (&'static [&'static str], Item) = match event {
            SettingsEvent::Matugen(is_on) => (&["theme", "matugen"], value(is_on)),
            SettingsEvent::Light(is_light) => {
                let mode = if is_light { Mode::Light } else { Mode::Dark };
                (&["theme", "mode"], value(mode.name()))
            }
            SettingsEvent::WallpaperColors(is_on) => {
                let colors = if is_on {
                    Colors::Wallpaper
                } else {
                    Colors::Cyberpunk
                };
                (&["theme", "colors"], value(colors.name()))
            }
            SettingsEvent::Contrast(position) => {
                // Steps of a tenth, written without the errors of binary fractions.
                let tenths = (f64::from(position) * 20.0).round() - 10.0;
                (&["theme", "contrast"], value(tenths / 10.0))
            }
            SettingsEvent::Duration(position) => {
                let duration = DURATIONS.0 + DURATIONS.1 * position;
                let rounded = (duration / 100.0).round() as i64 * 100;
                (&["wallpaper", "duration"], value(rounded))
            }
            SettingsEvent::Scheme(index) => {
                let Some(scheme) = theme::SCHEMES.get(index) else {
                    return Vec::new();
                };
                (&["theme", "scheme"], value(*scheme))
            }
            SettingsEvent::ClockFont(is_clock) => {
                self.chooses_clocks = is_clock;
                return Vec::new();
            }
            SettingsEvent::Font(index) => {
                let Some(family) = self.fonts.get(index) else {
                    return Vec::new();
                };
                if self.chooses_clocks {
                    (&["font", "clocks"], value(family))
                } else {
                    (&["font", "family"], value(family))
                }
            }
            SettingsEvent::Template(index) => match TEMPLATES.get(index) {
                Some(template) => (
                    &["theme", "templates"],
                    value(toggle(&settings.theme.templates, template.name)),
                ),
                // Follows the ones of Rillway.
                None => (
                    &["theme", "user-templates"],
                    value(!settings.theme.user_templates),
                ),
            },
            SettingsEvent::Glitch(is_on) => {
                let transition = if is_on {
                    Transition::Glitch
                } else {
                    Transition::None
                };
                (&["wallpaper", "transition"], value(transition.name()))
            }
            // Also hides one from `deploy.cfg`.
            SettingsEvent::RemoveLockPicture => (&["lock", "picture"], value("")),
            SettingsEvent::WindowPictures(is_on) => (&["lock", "window-pictures"], value(is_on)),
            SettingsEvent::Fingerprint(is_on) => (&["lock", "fingerprint"], value(is_on)),
            SettingsEvent::LockBeforeSleep(is_on) => (&["lock", "before-sleep"], value(is_on)),
            SettingsEvent::LockMusic(is_on) => (&["lock", "music"], value(is_on)),
            SettingsEvent::LockSounds(is_on) => (&["lock", "sounds"], value(is_on)),
            SettingsEvent::SoundStyle(index) => {
                let Some(style) = SoundStyle::ALL.get(index) else {
                    return Vec::new();
                };
                (&["lock", "sound-style"], value(style.name()))
            }
            SettingsEvent::LockVolume(position) => {
                // Steps of 5 %, written without the errors of binary fractions.
                let steps = (f64::from(position) * 20.0).round();
                (&["lock", "sound-volume"], value(steps / 20.0))
            }
            SettingsEvent::Screen(index) => {
                self.screen = index.checked_sub(1);
                return Vec::new();
            }
            SettingsEvent::ToggleBars => {
                let mut bar = settings.bar.clone();
                let Some(monitor) = self.monitor() else {
                    return vec![(&["bar", "enabled"], Some(value(!bar.enabled)))];
                };
                let special = bar.monitors.entry(monitor.into()).or_default();
                special.enabled = !special.enabled;
                (&["bar", "monitors"], save_monitors(&bar))
            }
            SettingsEvent::BarOpacity(position) => {
                // Steps of 5 %, written without the errors of binary fractions.
                let steps = (f64::from(position) * 20.0).round();
                (&["bar", "opacity"], value(steps / 20.0))
            }
            SettingsEvent::ToggleElement(index) => {
                let Some(&element) = Element::ALL.get(index) else {
                    return Vec::new();
                };
                if element == Element::KdeConnect && !self.kde_connect_available {
                    return Vec::new();
                }
                let mut bar = settings.bar.completed();
                let Some(monitor) = self.monitor() else {
                    bar.toggle(element, None);
                    return save_bar(&bar);
                };
                bar.toggle(element, Some(monitor));
                (&["bar", "monitors"], save_monitors(&bar))
            }
            SettingsEvent::MoveElement(index, forward) => {
                let Some(element) = Element::ALL.get(index) else {
                    return Vec::new();
                };
                let mut bar = settings.bar.completed();
                bar.shift(*element, forward);
                return save_bar(&bar);
            }
            SettingsEvent::ToggleDashboard(index) => {
                let Some(monitor) = self.monitors.get(index) else {
                    return Vec::new();
                };
                let monitors = toggle(&settings.dashboard.monitors, monitor);
                (&["dashboard", "monitors"], value(monitors))
            }
            SettingsEvent::Page(page) => {
                self.dialog_problem.clear();
                if page < PAGES.len() {
                    self.page = page;
                }
                return Vec::new();
            }
            SettingsEvent::Reset => {
                // The wallpaper itself stays, because it is not changed here.
                return vec![
                    (&["bar"], None),
                    (&["dashboard"], None),
                    (&["tray"], None),
                    (&["theme"], None),
                    (&["font"], None),
                    (&["notifications"], None),
                    (&["lock"], None),
                    (&["wallpaper", "folder"], None),
                    (&["wallpaper", "transition"], None),
                    (&["wallpaper", "duration"], None),
                ];
            }
        };
        vec![(keys, Some(value))]
    }

    pub(crate) fn show(&self, window: &SettingsWindow, config: &Config) {
        let settings = config.settings();
        let pages = self
            .matches()
            .into_iter()
            .map(|(index, details)| SettingsPage {
                index: index as i32,
                title: PAGES[index].title.into(),
                details: details.into(),
                active: index == self.page,
            })
            .collect();
        window.set_pages(models::update(window.get_pages(), pages));
        window.set_page(self.page as i32);
        window.set_page_title(PAGES[self.page].title.into());
        window.set_query(self.query.as_str().into());

        let theme = &settings.theme;
        window.set_matugen(theme.matugen);
        window.set_light(theme.mode == Mode::Light);
        window.set_wallpaper_colors(theme.colors == Colors::Wallpaper);
        window.set_contrast(((theme.contrast as f32 + 1.0) / 2.0).clamp(0.0, 1.0));
        window.set_contrast_text(contrast_text(theme.contrast).into());
        window.set_problem(self.problem.as_str().into());

        let schemes = theme::SCHEMES
            .iter()
            .map(|scheme| SchemeTile {
                name: scheme
                    .trim_start_matches("scheme-")
                    .replace('-', " ")
                    .to_uppercase()
                    .into(),
                active: theme.scheme == *scheme,
                colors: self
                    .previews
                    .get(scheme)
                    .map_or_else(ModelRc::default, |preview| {
                        let colors: Vec<Color> = preview.iter().copied().map(color).collect();
                        ModelRc::from(colors.as_slice())
                    }),
            })
            .collect::<Vec<_>>();
        window.set_schemes(ModelRc::from(schemes.as_slice()));

        let family = if self.chooses_clocks {
            &settings.font.clocks
        } else {
            &settings.font.family
        };
        window.set_clock_fonts(self.chooses_clocks);
        window.set_font_name(family.as_str().into());
        window.set_has_font(fonts::is_installed(family));
        let fonts = self.font_tiles(family);
        window.set_fonts(models::update(window.get_fonts(), fonts));

        let mut rows: Vec<TemplateRow> = TEMPLATES
            .iter()
            .map(|template| TemplateRow {
                name: template.title.into(),
                active: theme.templates.iter().any(|name| name == template.name),
                available: template.is_available(),
            })
            .collect();
        rows.push(TemplateRow {
            name: "My templates".into(),
            active: theme.user_templates,
            available: theme::has_user_templates(),
        });
        window.set_templates(models::update(window.get_templates(), rows));

        let wallpaper = &settings.wallpaper;
        window.set_glitch(wallpaper.transition == Transition::Glitch);
        window.set_duration(
            ((wallpaper.duration as f32 - DURATIONS.0) / DURATIONS.1).clamp(0.0, 1.0),
        );
        window.set_duration_text(format!("{:.1} s", wallpaper.duration as f32 / 1000.0).into());
        let name = Path::new(&wallpaper.image).file_stem().unwrap_or_default();
        window.set_image_name(name.to_string_lossy().as_ref().into());
        window.set_folder(wallpaper.folder.as_str().into());
        window.set_dialog_problem(self.dialog_problem.as_str().into());
        let lock = &settings.lock;
        window.set_own_lock_picture(!lock.picture.is_empty());
        window.set_lock_picture_name(
            config::expand(&lock.picture)
                .file_name()
                .map_or_else(SharedString::default, |name| {
                    name.to_string_lossy().as_ref().into()
                }),
        );
        window.set_lock_picture_works(
            lock.picture.is_empty() || self.avatar.as_ref().is_none_or(|avatar| avatar.is_chosen),
        );
        window.set_window_pictures(lock.window_pictures);
        window.set_lock_music(lock.music);
        window.set_fingerprint(lock.fingerprint);
        window.set_lock_before_sleep(lock.before_sleep);
        window.set_lock_sounds(lock.sounds);
        window.set_can_play_sounds(sounds::is_audible(lock));
        let styles = SoundStyle::ALL.map(|style| SelectOption {
            name: style.name().to_uppercase().into(),
            details: style.details().into(),
        });
        window.set_sound_styles(models::update(window.get_sound_styles(), styles.into()));
        let style = SoundStyle::ALL
            .iter()
            .position(|style| *style == lock.sound_style);
        window.set_sound_style(style.unwrap_or_default() as i32);
        let volume = lock.sound_volume.clamp(0.0, 1.0);
        window.set_lock_volume(volume);
        window.set_lock_volume_text(if volume > 0.0 {
            format!("{:.0}%", volume * 100.0).into()
        } else {
            "OFF".into()
        });
        let special = wallpaper
            .monitors
            .values()
            .filter(|image| !image.is_empty());
        window.set_special_monitors(special.count() as i32);
        let screens: Vec<SharedString> = std::iter::once("ALL")
            .chain(self.monitors.iter().map(String::as_str))
            .map(SharedString::from)
            .collect();
        window.set_screens(models::update(window.get_screens(), screens));
        window.set_screen(self.screen.map_or(0, |screen| screen as i32 + 1));
        let dashboards = self
            .monitors
            .iter()
            .map(|monitor| settings.dashboard.monitors.contains(monitor))
            .collect();
        window.set_dashboards(models::update(window.get_dashboards(), dashboards));
        let (bars_on, bars_details, can_toggle) = self.bar_state(&settings.bar);
        window.set_bars_on(bars_on);
        window.set_bars_details(bars_details.into());
        window.set_can_toggle_bars(can_toggle);
        let opacity = settings.bar.opacity.clamp(0.0, 1.0);
        window.set_bar_opacity(opacity);
        window.set_bar_opacity_text(format!("{:.0}%", opacity * 100.0).into());
        let rows = self.bar_rows(&settings.bar);
        window.set_bar_rows(models::update(window.get_bar_rows(), rows));
        let ([deployed, changed], has_deployed) = config.paths();
        window.set_deployed_path(config::shorten(&deployed).into());
        window.set_has_deployed(has_deployed);
        window.set_changed_path(config::shorten(&changed).into());
        window.set_version(env!("CARGO_PKG_VERSION").into());
    }
}

/// Only a real change has a sign.
fn contrast_text(contrast: f64) -> String {
    if contrast.abs() < 0.05 {
        "0.0".into()
    } else {
        format!("{contrast:+.1}")
    }
}

fn describe(element: Element) -> (&'static str, &'static str) {
    match element {
        Element::Apps => ("App menu", "Opens the launcher"),
        Element::Notifications => ("Notifications", "The bell and how many there are"),
        Element::Desktops => ("Desktops", "Switches between them"),
        Element::Window => ("Focused window", "Its icon and title"),
        Element::Clock => ("Clock", "With the date, opens the calendar"),
        Element::Media => ("Media controls", "While something is playing"),
        Element::Tray => ("Tray", "The icons of applications"),
        Element::System => ("System usage", "Processor, memory, graphics, battery"),
        Element::ControlCenter => ("Control center", "Network, Bluetooth and volume"),
        Element::Activity => ("Activity", "Recordings and updates"),
        Element::KdeConnect => ("KDE Connect", "Paired devices and battery status"),
    }
}

fn names(elements: &[Element]) -> Item {
    let names: Array = elements.iter().map(|element| element.name()).collect();
    value(names)
}

/// All of them together, because an element can be new in its group.
fn save_bar(bar: &config::Bar) -> Changes {
    vec![
        (&["bar", "left"], Some(names(&bar.left))),
        (&["bar", "center"], Some(names(&bar.center))),
        (&["bar", "right"], Some(names(&bar.right))),
        (&["bar", "hidden"], Some(names(&bar.hidden))),
    ]
}

/// Also contains monitors without anything, which would otherwise keep what `deploy.cfg` hides.
fn save_monitors(bar: &config::Bar) -> Item {
    let mut monitors = Table::new();
    monitors.set_implicit(true);
    for (name, monitor) in &bar.monitors {
        let mut table = Table::new();
        table.insert("enabled", value(monitor.enabled));
        table.insert("hidden", names(&monitor.hidden));
        monitors.insert(name, Item::Table(table));
    }
    Item::Table(monitors)
}

fn color(rgb: Rgb) -> Color {
    let [r, g, b] = rgb.bytes();
    Color::from_rgb_u8(r, g, b)
}

/// Adds the name to the list or removes it.
fn toggle(names: &[String], name: &str) -> Array {
    let is_added = !names.iter().any(|known| known == name);
    names
        .iter()
        .map(String::as_str)
        .filter(|known| *known != name)
        .chain(is_added.then_some(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;

    fn change(event: SettingsEvent) -> (String, String) {
        let changes = SettingsView::default().handle(event, &Settings::default());
        assert_eq!(changes.len(), 1);
        let (keys, value) = &changes[0];
        let value = value.as_ref().map(ToString::to_string);
        (keys.join("."), value.unwrap_or_default().trim().to_owned())
    }

    #[test]
    fn clicks_become_settings() {
        for (event, key, value) in [
            (SettingsEvent::RemoveLockPicture, "lock.picture", "\"\""),
            (
                SettingsEvent::Fingerprint(false),
                "lock.fingerprint",
                "false",
            ),
            (SettingsEvent::LockMusic(false), "lock.music", "false"),
            (SettingsEvent::LockSounds(false), "lock.sounds", "false"),
            (
                SettingsEvent::SoundStyle(9),
                "lock.sound-style",
                "\"street\"",
            ),
            (SettingsEvent::LockVolume(0.0), "lock.sound-volume", "0.0"),
            (SettingsEvent::LockVolume(0.71), "lock.sound-volume", "0.7"),
            (SettingsEvent::Light(true), "theme.mode", "\"light\""),
            (SettingsEvent::Contrast(0.0), "theme.contrast", "-1.0"),
            (SettingsEvent::Contrast(0.66), "theme.contrast", "0.3"),
            (SettingsEvent::BarOpacity(0.34), "bar.opacity", "0.35"),
            (SettingsEvent::Duration(0.0), "wallpaper.duration", "200"),
            (SettingsEvent::Duration(1.0), "wallpaper.duration", "3000"),
            (
                SettingsEvent::Glitch(false),
                "wallpaper.transition",
                "\"none\"",
            ),
            (
                SettingsEvent::Template(TEMPLATES.len()),
                "theme.user-templates",
                "false",
            ),
        ] {
            assert_eq!(change(event), (key.into(), value.into()));
        }
        let mut view = SettingsView::default();
        let unknown = SettingsEvent::Scheme(theme::SCHEMES.len());
        assert!(view.handle(unknown, &Settings::default()).is_empty());
    }

    #[test]
    fn neutral_contrast_has_no_sign() {
        assert_eq!(contrast_text(-0.0), "0.0");
        assert_eq!(contrast_text(0.3), "+0.3");
        assert_eq!(contrast_text(-1.0), "-1.0");
    }

    #[test]
    fn search_finds_fonts() {
        static NAMES: LazyLock<Vec<String>> = LazyLock::new(|| {
            ["Rillway Tech", "Fira Code", "Glitch Mono"]
                .map(String::from)
                .into()
        });
        let mut view = SettingsView::default();
        view.set_fonts(&NAMES);
        let names = |view: &SettingsView| -> Vec<String> {
            let tiles = view.font_tiles("Fira Code");
            assert!(
                tiles
                    .iter()
                    .all(|tile| tile.active == (tile.name == "Fira Code"))
            );
            tiles.iter().map(|tile| tile.name.to_string()).collect()
        };
        assert_eq!(names(&view), *NAMES);
        view.search(&Key::Text("fira".into()));
        assert_eq!(view.matches(), [(FONTS, "1 font".to_owned())]);
        assert_eq!(view.page, FONTS);
        assert_eq!(names(&view), ["Fira Code"]);
        // The position is the one among all fonts.
        assert_eq!(view.font_tiles("")[0].index, 1);
        view.end_search();
        // Also found on another page, but this one stays.
        view.search(&Key::Text("glitch".into()));
        assert_eq!(view.matches().len(), 2);
        assert_eq!(view.page, FONTS);
        view.search(&Key::Text("x".into()));
        assert_eq!(names(&view), *NAMES, "nothing was found");

        let settings = Settings::default();
        let changes = view.handle(SettingsEvent::Font(2), &settings);
        assert_eq!(changes[0].0, ["font", "family"]);
        let family = changes[0].1.as_ref().and_then(Item::as_str);
        assert_eq!(family, Some("Glitch Mono"));
        assert!(view.handle(SettingsEvent::Font(3), &settings).is_empty());
        assert!(
            view.handle(SettingsEvent::ClockFont(true), &settings)
                .is_empty()
        );
        let changes = view.handle(SettingsEvent::Font(2), &settings);
        assert_eq!(changes[0].0, ["font", "clocks"]);
    }

    #[test]
    fn search_finds_settings_and_moves_through_them() {
        let mut view = SettingsView::default();
        let pages = |view: &SettingsView| -> Vec<usize> {
            view.matches().iter().map(|(page, _)| *page).collect()
        };
        assert_eq!(pages(&view), [0, 1, 2, 3, 4, 5, 6, 7, 8]);
        view.search(&Key::Text(" ".into()));
        assert!(!view.end_search());
        view.search(&Key::Text("MODE".into()));
        assert_eq!(view.matches(), [(4, "Dark mode, Light mode".into())]);
        assert_eq!(view.page, 4);
        view.search(&Key::Text("x".into()));
        assert!(pages(&view).is_empty());
        // The page stays if there is nothing.
        assert_eq!(view.page, 4);
        view.search(&Key::Move(1));
        assert_eq!(view.page, 4);
        assert!(view.end_search());
        view.search(&Key::Move(1));
        assert_eq!(view.page, 5);
        view.search(&Key::Last);
        view.search(&Key::Move(1));
        assert_eq!(view.page, 8);
        // The search ends, but not the page that was found.
        view.search(&Key::Text("wall".into()));
        view.search(&Key::Launch);
        assert_eq!((view.page, view.query.as_str()), (0, ""));
    }

    #[test]
    fn elements_can_be_hidden_on_one_screen() {
        let mut view = SettingsView::default();
        view.set_monitors(vec!["DP-1".into(), "DP-2".into()]);
        let mut settings = Settings::default();
        settings.bar.toggle(Element::Clock, None);
        let row = |view: &SettingsView, settings: &Settings, name: &str| {
            let rows = view.bar_rows(&settings.bar);
            rows.into_iter().find(|row| row.name == name)
        };
        let apps = row(&view, &settings, "App menu").unwrap();
        assert!(apps.active && !apps.can_move_left && apps.can_move_right);
        assert_eq!(apps.heading, "LEFT");

        view.handle(SettingsEvent::Screen(2), &settings);
        let changes = view.handle(SettingsEvent::ToggleElement(0), &settings);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].0, ["bar", "monitors"]);
        let monitors = changes[0].1.as_ref().unwrap();
        assert_eq!(monitors["DP-2"]["hidden"].to_string(), "[\"apps\"]");
        settings.bar.toggle(Element::Apps, Some("DP-2"));
        let apps = row(&view, &settings, "App menu").unwrap();
        assert!(!apps.active && apps.available && !apps.can_move_right);
        // Cannot be shown on one screen only.
        assert!(!row(&view, &settings, "Clock").unwrap().available);

        view.handle(SettingsEvent::Screen(0), &settings);
        let apps = row(&view, &settings, "App menu").unwrap();
        assert!(apps.active && apps.details == "Off on DP-2");
        // Another monitor is not mixed up with the chosen one.
        view.handle(SettingsEvent::Screen(2), &settings);
        view.set_monitors(vec!["DP-1".into()]);
        assert_eq!(view.monitor(), None);
    }

    #[test]
    fn kde_connect_can_only_be_enabled_when_installed() {
        let mut view = SettingsView::default();
        let mut settings = Settings::default();
        let row = |view: &SettingsView, settings: &Settings| {
            view.bar_rows(&settings.bar)
                .into_iter()
                .find(|row| row.name == "KDE Connect")
                .unwrap()
        };
        let missing = row(&view, &settings);
        let toggle = SettingsEvent::ToggleElement(missing.element as usize);
        assert!(!missing.active && !missing.available);
        assert!(view.handle(toggle, &settings).is_empty());

        view.set_kde_connect_available(true);
        let installed = row(&view, &settings);
        assert!(!installed.active && installed.available);
        assert!(!view.handle(toggle, &settings).is_empty());

        settings.bar = settings.bar.completed();
        settings.bar.toggle(Element::KdeConnect, None);
        assert!(row(&view, &settings).active);
        view.set_kde_connect_available(false);
        let removed = row(&view, &settings);
        assert!(!removed.active && !removed.available);
    }

    #[test]
    fn dashboards_belong_to_screens() {
        let mut view = SettingsView::default();
        view.set_monitors(vec!["DP-1".into(), "DP-2".into()]);
        let mut settings = Settings::default();
        // This one is not connected, and must not be forgotten.
        settings.dashboard.monitors = vec!["HDMI-A-1".into()];
        let mut toggled = |index| {
            let changes = view.handle(SettingsEvent::ToggleDashboard(index), &settings);
            changes.first().map(|(keys, value)| {
                assert_eq!(*keys, ["dashboard", "monitors"]);
                value.as_ref().map(ToString::to_string)
            })
        };
        assert_eq!(toggled(1), Some(Some("[\"HDMI-A-1\", \"DP-2\"]".into())));
        assert_eq!(toggled(2), None);
    }

    #[test]
    fn bars_can_be_turned_off_together_or_alone() {
        let mut view = SettingsView::default();
        view.set_monitors(vec!["DP-1".into(), "DP-2".into()]);
        let mut settings = Settings::default();
        let changes = view.handle(SettingsEvent::ToggleBars, &settings);
        assert_eq!(changes[0].0, ["bar", "enabled"]);
        assert_eq!(changes[0].1.as_ref().unwrap().as_bool(), Some(false));

        view.handle(SettingsEvent::Screen(2), &settings);
        let changes = view.handle(SettingsEvent::ToggleBars, &settings);
        let monitors = changes[0].1.as_ref().unwrap();
        assert_eq!(monitors["DP-2"]["enabled"].as_bool(), Some(false));
        settings
            .bar
            .monitors
            .entry("DP-2".into())
            .or_default()
            .enabled = false;
        let state = view.bar_state(&settings.bar);
        assert_eq!(state, (false, "Off on this screen".into(), true));
        view.handle(SettingsEvent::Screen(0), &settings);
        let state = view.bar_state(&settings.bar);
        assert_eq!(state, (true, "Off on DP-2".into(), true));
        // A single one cannot be turned on while all are off.
        settings.bar.enabled = false;
        view.handle(SettingsEvent::Screen(1), &settings);
        assert!(!view.bar_state(&settings.bar).2);
    }

    #[test]
    fn bar_changes_survive_the_file() -> std::io::Result<()> {
        let name = format!("rillway-settings-bar-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        let mut config = Config::load(directory.clone());
        let mut view = SettingsView::default();
        view.set_monitors(vec!["DP-1".into(), "HDMI-A-3".into()]);
        for event in [
            SettingsEvent::MoveElement(3, true),
            SettingsEvent::ToggleElement(4),
            SettingsEvent::Screen(2),
            SettingsEvent::ToggleElement(0),
            SettingsEvent::ToggleElement(6),
            SettingsEvent::ToggleElement(6),
            // Keeps what was chosen for the screen.
            SettingsEvent::Screen(0),
            SettingsEvent::ToggleElement(4),
        ] {
            let changes = view.handle(event, config.settings());
            config.change(&changes)?;
        }
        let bar = Config::load(directory.clone()).settings().bar.clone();
        std::fs::remove_dir_all(directory)?;
        assert_eq!(bar.center, [Element::Window, Element::Clock]);
        assert_eq!(bar.hidden, [Element::KdeConnect]);
        assert_eq!(bar.monitors["HDMI-A-3"].hidden, [Element::Apps]);
        Ok(())
    }

    #[test]
    fn templates_can_be_removed_and_added() {
        let names = ["gtk".to_owned(), "kitty".to_owned()];
        assert_eq!(toggle(&names, "gtk").to_string(), "[\"kitty\"]");
        assert_eq!(
            toggle(&names[..1], "kitty").to_string(),
            "[\"gtk\", \"kitty\"]"
        );
    }
}
