//! What the lock screen shows: the panel with the password, and the parts of the desktop.

use std::{
    collections::HashMap,
    error::Error,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use chrono::{DateTime, Local};
use slint::{
    ComponentHandle, Image, ModelRc, PhysicalSize, SharedString, VecModel,
    platform::{
        WindowEvent, set_platform,
        software_renderer::{MinimalSoftwareWindow, PremultipliedRgbaColor},
    },
};

use crate::{
    LockFinger, LockIcon, LockLabel, LockPanel, LockPlate, LockTile, Theme,
    auth::User,
    avatar,
    battery::{self, State as BatteryState},
    config::{Colors as ColorSource, Settings},
    fingerprint::Finger,
    fonts::{self, Fonts},
    hyprland::{self, State},
    lock_gl::{Colors, Content, Layer, Painter},
    lock_scene::{self, Area, LABEL_SIZE, PANEL_SIZE, WINDOW_LEVELS},
    look::Look,
    media::{Artwork, Media, Players},
    models,
    panel::{BAR_HEIGHT, SlintPlatform, Windows},
    radio,
    snapshot::{self, Subject},
    system::{Snapshot, Wifi},
    theme,
    wallpaper::Wallpapers,
    wallpaper_gl::{Renderer, Texture},
};

/// How long to wait for pictures of the desktop. Locking is more important than showing it.
const PATIENCE: Duration = Duration::from_millis(600);
/// How many pixels of the stand-in for a locked window belong to one of its design.
const PLATE_SCALE: f32 = 2.0;
/// The size of the cover of the music. Wide ones are larger than what is visible.
const COVER_SIZE: f32 = 112.0;

/// Creates the parts of the interface.
pub(crate) struct Studio {
    windows: Windows,
    look: Option<Look>,
    fonts: Fonts,
}

impl Studio {
    /// Can only be called once.
    pub(crate) fn new(settings: &Settings) -> Result<Self, Box<dyn Error>> {
        let windows = Windows::default();
        set_platform(Box::new(SlintPlatform(windows.clone())))?;
        let look = match settings.theme.colors {
            ColorSource::Wallpaper => {
                theme::last_scheme().and_then(|scheme| Look::from_scheme(&scheme))
            }
            ColorSource::Cyberpunk => None,
        };
        fonts::prefer_colored_emojis();
        let fonts = Fonts::find(&settings.font);
        Ok(Self {
            windows,
            look,
            fonts,
        })
    }

    fn open(
        &self,
        component: &impl ComponentHandle,
        theme: &Theme,
    ) -> Result<Rc<MinimalSoftwareWindow>, Box<dyn Error>> {
        let look = self.look.clone().unwrap_or_else(|| Look::read(theme));
        look.with_fonts(self.fonts.clone()).apply(theme);
        component.show()?;
        let window = self.windows.borrow_mut().pop();
        window.ok_or_else(|| "Slint did not create a window".into())
    }

    fn panel(&self, unit: f32) -> Result<Panel, Box<dyn Error>> {
        let ui = LockPanel::new()?;
        let window = self.open(&ui, &ui.global::<Theme>())?;
        let size = scaled(PANEL_SIZE, unit);
        resize(&window, size, unit);
        ui.set_digits(ModelRc::new(VecModel::<SharedString>::default()));
        ui.set_tiles(ModelRc::new(VecModel::<LockTile>::default()));
        Ok(Panel {
            unit,
            ui,
            window,
            size,
            texture: None,
        })
    }

    pub(crate) fn colors(&self) -> Result<Colors, Box<dyn Error>> {
        let ui = LockLabel::new()?;
        let theme = ui.global::<Theme>();
        self.open(&ui, &theme)?;
        let rgb = |color: slint::Color| {
            [color.red(), color.green(), color.blue()].map(|part| f32::from(part) / 255.0)
        };
        Ok(Colors {
            ink: rgb(theme.get_ink()),
            warm: rgb(theme.get_red()),
            cold: rgb(theme.get_cyan()),
        })
    }

    pub(crate) fn labels(
        &self,
        renderer: &Renderer,
        names: &[Name],
        unit: f32,
    ) -> Result<Vec<Texture>, Box<dyn Error>> {
        let ui = LockLabel::new()?;
        let window = self.open(&ui, &ui.global::<Theme>())?;
        let size = scaled(LABEL_SIZE, unit);
        resize(&window, size, unit);
        names
            .iter()
            .map(|name| {
                ui.set_text(name.text.as_str().into());
                ui.set_locked(name.is_locked);
                window.request_redraw();
                let pixels = draw(&window, size).ok_or("a label was not drawn")?;
                renderer.upload(size.0, size.1, &pixels)
            })
            .collect()
    }

    /// Stands in for a window. `size` is in pixels of a screen with 1920 x 1080 pixels.
    fn plate(
        &self,
        renderer: &Renderer,
        size: (f32, f32),
        icon: Option<&Path>,
    ) -> Result<Texture, Box<dyn Error>> {
        let ui = LockPlate::new()?;
        let window = self.open(&ui, &ui.global::<Theme>())?;
        if let Some(icon) = icon.and_then(|path| Image::load_from_path(path).ok()) {
            ui.set_app_icon(icon);
        }
        let size = scaled(size, 1.0);
        resize(&window, size, PLATE_SCALE);
        let pixels = draw(&window, size).ok_or("a window was not drawn")?;
        renderer.upload(size.0, size.1, &pixels)
    }
}

/// The size in pixels.
fn scaled(size: (f32, f32), unit: f32) -> (u32, u32) {
    let scale = |length: f32| ((length * unit).round() as u32).max(1);
    (scale(size.0), scale(size.1))
}

fn resize(window: &MinimalSoftwareWindow, size: (u32, u32), scale_factor: f32) {
    window.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor });
    window.set_size(PhysicalSize::new(size.0, size.1));
}

/// Returns `None` if nothing has changed since the last time.
fn draw(window: &MinimalSoftwareWindow, size: (u32, u32)) -> Option<Vec<u8>> {
    let mut drawn = None;
    window.draw_if_needed(|renderer| {
        let mut pixels = vec![PremultipliedRgbaColor::default(); (size.0 * size.1) as usize];
        renderer.render(&mut pixels, size.0 as usize);
        let bytes = pixels
            .iter()
            .flat_map(|pixel| [pixel.red, pixel.green, pixel.blue, pixel.alpha]);
        drawn = Some(bytes.collect());
    });
    drawn
}

/// What the panels show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Facts {
    pub(crate) now: DateTime<Local>,
    pub(crate) since: DateTime<Local>,
    pub(crate) password_length: usize,
    pub(crate) is_checking: bool,
    pub(crate) is_accepted: bool,
    pub(crate) caps_lock: bool,
    /// Why the last password was not accepted.
    pub(crate) problem: String,
    pub(crate) failures: i32,
    pub(crate) tiles: Vec<LockTile>,
    pub(crate) finger: Finger,
    /// From 0 to 1, for the reader that waits.
    pub(crate) pulse: f32,
    pub(crate) music: Option<Music>,
}

/// What a media player is playing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Music {
    player: String,
    application: String,
    title: String,
    artist: String,
    is_playing: bool,
}

impl Music {
    /// Something that was paused before the screen was locked does not matter. `shown` stays when
    /// it is paused.
    pub(crate) fn find(players: &Players, shown: Option<&Self>) -> Option<Self> {
        let is_shown = |media: &&Media| {
            media.playing || shown.is_some_and(|shown| shown.player == media.player)
        };
        let media = players.current().filter(is_shown)?;
        Some(Self {
            player: media.player.clone(),
            application: media.application.clone(),
            title: media.title.clone(),
            artist: media.artist.clone(),
            is_playing: media.playing,
        })
    }
}

/// The panel in one resolution, for all screens that need it.
struct Panel {
    unit: f32,
    ui: LockPanel,
    window: Rc<MinimalSoftwareWindow>,
    size: (u32, u32),
    texture: Option<Texture>,
}

pub(crate) struct Panels {
    user: User,
    avatar: Option<Image>,
    cover: Option<Artwork>,
    panels: Vec<Panel>,
}

impl Panels {
    pub(crate) fn new(user: User, picture: &str) -> Self {
        let avatar = avatar::load(picture, &user);
        Self {
            avatar: avatar.map(|avatar| Image::from_rgba8(avatar.pixels)),
            user,
            cover: None,
            panels: Vec::new(),
        }
    }

    /// Prepares the panel for a resolution.
    pub(crate) fn add(
        &mut self,
        studio: &Studio,
        unit: f32,
        facts: &Facts,
    ) -> Result<(), Box<dyn Error>> {
        if self.panels.iter().any(|panel| panel.unit == unit) {
            return Ok(());
        }
        let panel = studio.panel(unit)?;
        panel
            .ui
            .set_user(self.user.shown_name().to_uppercase().into());
        panel.ui.set_initial(self.user.initial().into());
        if let Some(avatar) = &self.avatar {
            panel.ui.set_picture(avatar.clone());
            panel.ui.set_has_picture(true);
        }
        panel.show_cover(self.cover.as_ref());
        panel.show(facts);
        self.panels.push(panel);
        Ok(())
    }

    pub(crate) fn show(&self, facts: &Facts) {
        for panel in &self.panels {
            panel.show(facts);
        }
    }

    /// Of the music.
    pub(crate) fn show_cover(&mut self, cover: Option<Artwork>) {
        self.cover = cover;
        for panel in &self.panels {
            panel.show_cover(self.cover.as_ref());
        }
    }

    /// Draws the panels that have changed, and returns whether there were any.
    pub(crate) fn update(&mut self, renderer: &Renderer) -> Result<bool, Box<dyn Error>> {
        let mut has_changed = false;
        for panel in &mut self.panels {
            if let Some(pixels) = draw(&panel.window, panel.size) {
                panel.texture = Some(renderer.upload(panel.size.0, panel.size.1, &pixels)?);
                has_changed = true;
            }
        }
        Ok(has_changed)
    }

    pub(crate) fn is_moving(&self) -> bool {
        self.panels
            .iter()
            .any(|panel| panel.window.has_active_animations())
    }

    pub(crate) fn texture(&self, unit: f32) -> Option<&Texture> {
        self.panels
            .iter()
            .find(|panel| panel.unit == unit)?
            .texture
            .as_ref()
    }
}

impl Panel {
    fn show_cover(&self, cover: Option<&Artwork>) {
        let size = (COVER_SIZE * self.unit).ceil() as u32;
        let image = cover.and_then(|pixels| radio::scale_artwork(pixels, size));
        self.ui.set_has_cover(image.is_some());
        self.ui.set_cover(image.unwrap_or_default());
    }

    fn show(&self, facts: &Facts) {
        let ui = &self.ui;
        let date = facts.now.format("%A / %d-%m-%Y").to_string();
        ui.set_date(date.to_uppercase().into());
        let digits: Vec<SharedString> = facts
            .now
            .format("%H%M%S")
            .to_string()
            .chars()
            .map(|digit| digit.to_string().into())
            .collect();
        models::update(ui.get_digits(), digits);
        ui.set_since(facts.since.format("LOCKED SINCE %H:%M").to_string().into());
        ui.set_password_length(i32::try_from(facts.password_length).unwrap_or(i32::MAX));
        ui.set_checking(facts.is_checking);
        ui.set_accepted(facts.is_accepted);
        ui.set_caps_lock(facts.caps_lock);
        ui.set_problem(facts.problem.as_str().into());
        ui.set_failures(facts.failures);
        models::update(ui.get_tiles(), facts.tiles.clone());
        let (finger, hint) = match facts.finger {
            Finger::Absent => (LockFinger::Absent, ""),
            Finger::Waiting => (LockFinger::Waiting, ""),
            Finger::Unclear(hint) => (LockFinger::Unclear, hint),
            Finger::Wrong => (LockFinger::Wrong, "UNKNOWN FINGER"),
            Finger::Blocked => (LockFinger::Blocked, "USE THE PASSWORD"),
            Finger::Accepted => (LockFinger::Accepted, ""),
        };
        ui.set_finger(finger);
        ui.set_finger_hint(hint.into());
        ui.set_pulse(facts.pulse);
        ui.set_has_music(facts.music.is_some());
        if let Some(music) = &facts.music {
            ui.set_music_playing(music.is_playing);
            ui.set_music_player(music.application.to_uppercase().into());
            ui.set_music_title(music.title.as_str().into());
            ui.set_music_artist(music.artist.as_str().into());
        }
    }
}

/// The small tiles below the password.
pub(crate) fn tiles(snapshot: &Snapshot) -> Vec<LockTile> {
    let tile = |icon, text: String, warns| LockTile {
        icon,
        text: text.into(),
        warns,
    };
    let mut tiles = vec![match (&snapshot.wifi, snapshot.wired) {
        (_, Some(true)) => tile(LockIcon::Ethernet, "ONLINE".into(), false),
        (Some(Wifi::Connected { signal }), _) => {
            let signal = signal.map_or("ONLINE".into(), |signal| format!("{signal}%"));
            tile(LockIcon::Wifi, signal, false)
        }
        _ => tile(LockIcon::Wifi, "OFFLINE".into(), false),
    }];
    if let Some(output) = &snapshot.output {
        tiles.push(if output.muted {
            tile(LockIcon::SpeakerMuted, "MUTE".into(), false)
        } else {
            tile(LockIcon::Speaker, format!("{}%", output.percent), false)
        });
    }
    tiles.extend(battery::visible(&snapshot.batteries).map(|battery| {
        let icon = match battery.state {
            BatteryState::Charging => LockIcon::BatteryCharging,
            _ => LockIcon::Battery,
        };
        tile(icon, format!("{}%", battery.percent), battery.is_low())
    }));
    tiles
}

/// What the label of a level says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Name {
    pub(crate) text: String,
    pub(crate) is_locked: bool,
}

impl Name {
    fn new(text: &str) -> Self {
        Self {
            text: text.into(),
            is_locked: false,
        }
    }
}

/// What was on a monitor when the screen was locked.
#[derive(Default)]
pub(crate) struct Desktop {
    parts: Vec<Part>,
    /// One for each level.
    pub(crate) names: Vec<Name>,
}

struct Part {
    level: usize,
    /// As a share of the monitor. `None` covers all of it.
    area: Option<Area>,
    content: Content,
}

impl Desktop {
    /// The parts for a screen with this many pixels.
    pub(crate) fn layers(&self, size: (i32, i32)) -> Vec<Layer> {
        let (width, height) = (size.0 as f32, size.1 as f32);
        self.parts
            .iter()
            .map(|part| {
                let area = part.area.unwrap_or(Area {
                    x: 0.0,
                    y: 0.0,
                    width: 1.0,
                    height: 1.0,
                });
                Layer {
                    level: part.level,
                    area: Area {
                        x: (area.x * width).round(),
                        y: (area.y * height).round(),
                        width: (area.width * width).round().max(1.0),
                        height: (area.height * height).round().max(1.0),
                    },
                    content: part.content.clone(),
                }
            })
            .collect()
    }
}

/// Finds out what is on the monitors.
pub(crate) struct Photographer<'a> {
    pub(crate) studio: &'a Studio,
    pub(crate) renderer: &'a Renderer,
    pub(crate) painter: &'a Painter,
    pub(crate) settings: &'a Settings,
    pub(crate) wallpapers: HashMap<PathBuf, Option<Rc<Texture>>>,
}

/// A window on one of the visible desktops.
struct VisibleWindow<'a> {
    address: &'a str,
    name: String,
    icon: Option<&'a Path>,
    /// As a share of the monitor.
    area: Area,
    /// In pixels of a screen with 1920 x 1080 pixels.
    size: (f32, f32),
}

impl Photographer<'_> {
    /// Problems only make parts of the desktop disappear. The bar cannot be seen anymore if the
    /// session `is_locked` already.
    pub(crate) fn take(
        &mut self,
        monitors: &[String],
        is_locked: bool,
    ) -> HashMap<String, Desktop> {
        let state = hyprland::read().unwrap_or_default();
        let windows: Vec<Vec<VisibleWindow>> = monitors
            .iter()
            .map(|monitor| visible_windows(&state, monitor))
            .collect();
        let mut subjects = Vec::new();
        for (monitor, windows) in monitors.iter().zip(&windows) {
            if !is_locked && self.settings.bar.is_enabled(monitor) {
                subjects.push(Subject::TopEdge {
                    monitor: monitor.clone(),
                    height: BAR_HEIGHT as i32,
                });
            }
            if self.settings.lock.window_pictures {
                subjects.extend(
                    windows
                        .iter()
                        .filter(|window| hyprland::may_capture(window.address))
                        .map(|window| Subject::Window(window.address.into())),
                );
            }
        }
        let pictures = snapshot::take(&subjects, PATIENCE).unwrap_or_else(|error| {
            eprintln!("rillway: the lock screen shows no windows: {error}");
            Vec::new()
        });
        let mut textures: Vec<(Subject, Rc<Texture>)> = subjects
            .into_iter()
            .zip(pictures)
            .filter_map(|(subject, pixels)| {
                let pixels = pixels?;
                let texture = self
                    .renderer
                    .upload(pixels.width, pixels.height, &pixels.rgba)
                    .inspect_err(|error| eprintln!("rillway: a picture is unusable: {error}"))
                    .ok()?;
                self.painter.sharpen(&texture);
                Some((subject, Rc::new(texture)))
            })
            .collect();
        let mut find = |wanted: &Subject| {
            let index = textures.iter().position(|(subject, _)| subject == wanted)?;
            Some(textures.swap_remove(index).1)
        };
        monitors
            .iter()
            .zip(windows)
            .map(|(monitor, windows)| {
                let mut desktop = self.wallpaper(monitor);
                self.add_windows(&mut desktop, &windows, &mut find);
                let edge = find(&Subject::TopEdge {
                    monitor: monitor.clone(),
                    height: BAR_HEIGHT as i32,
                });
                if let (Some(texture), Some((_, height))) = (edge, state.monitor_size(monitor)) {
                    desktop.parts.push(Part {
                        level: desktop.names.len(),
                        area: Some(Area {
                            x: 0.0,
                            y: 0.0,
                            width: 1.0,
                            height: BAR_HEIGHT as f32 / height,
                        }),
                        content: Content::Bar(texture),
                    });
                    desktop.names.push(Name::new("BAR"));
                }
                (monitor.clone(), desktop)
            })
            .collect()
    }

    /// The desktop without any windows, for monitors that are connected later.
    pub(crate) fn wallpaper(&mut self, monitor: &str) -> Desktop {
        let wallpapers = Wallpapers::new(&self.settings.wallpaper)
            .excluding_dashboards(&self.settings.dashboard.monitors);
        let texture = wallpapers.background_for(monitor).and_then(|path| {
            let load = || {
                let texture = self
                    .renderer
                    .load(path)
                    .inspect_err(|error| {
                        eprintln!("rillway: could not show {}: {error}", path.display());
                    })
                    .ok()?;
                self.painter.sharpen(&texture);
                Some(Rc::new(texture))
            };
            self.wallpapers
                .entry(path.to_path_buf())
                .or_insert_with(load)
                .clone()
        });
        Desktop {
            parts: texture
                .map(|texture| Part {
                    level: 0,
                    area: None,
                    content: Content::Wallpaper(texture),
                })
                .into_iter()
                .collect(),
            names: vec![Name::new("WALLPAPER")],
        }
    }

    fn add_windows(
        &self,
        desktop: &mut Desktop,
        windows: &[VisibleWindow],
        find: &mut impl FnMut(&Subject) -> Option<Rc<Texture>>,
    ) {
        for (index, window) in windows.iter().enumerate() {
            let picture = find(&Subject::Window(window.address.into()));
            let is_denied = picture.is_none();
            let texture = picture.or_else(|| {
                self.studio
                    .plate(self.renderer, window.size, window.icon)
                    .inspect(|texture| self.painter.sharpen(texture))
                    .inspect_err(|error| eprintln!("rillway: a window is missing: {error}"))
                    .map(Rc::new)
                    .ok()
            });
            let Some(texture) = texture else {
                continue;
            };
            let level = window_level(index, windows.len());
            let name = Name {
                text: window.name.clone(),
                is_locked: is_denied,
            };
            // The newest window of a level is on top and gives it the name.
            match desktop.names.get_mut(level) {
                Some(shown) => *shown = name,
                None => desktop.names.push(name),
            }
            desktop.parts.push(Part {
                level: level.min(desktop.names.len() - 1),
                area: Some(window.area),
                content: Content::Window(texture, is_denied),
            });
        }
    }
}

/// The level of a window, counted from the one that was not used for the longest time. The
/// wallpaper is below all of them.
fn window_level(index: usize, count: usize) -> usize {
    1 + index.saturating_sub(count.saturating_sub(WINDOW_LEVELS))
}

fn visible_windows<'a>(state: &'a State, monitor: &str) -> Vec<VisibleWindow<'a>> {
    let (Some((width, height)), Some(workspace)) =
        (state.monitor_size(monitor), state.active_workspace(monitor))
    else {
        return Vec::new();
    };
    let unit = lock_scene::unit(width, height);
    state
        .windows_on(monitor, workspace)
        .into_iter()
        .filter(|window| window.width > 0.0 && window.height > 0.0)
        .map(|window| VisibleWindow {
            address: window.address,
            name: application_name(window.class),
            icon: window.icon,
            area: Area {
                x: window.x / width,
                y: window.y / height,
                width: window.width / width,
                height: window.height / height,
            },
            size: (window.width / unit, window.height / unit),
        })
        .collect()
}

/// Turns `org.kde.dolphin` into `DOLPHIN`.
fn application_name(class: &str) -> String {
    let name = class
        .rsplit('.')
        .find(|part| !part.is_empty() && *part != "desktop")
        .unwrap_or("WINDOW");
    name.to_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        lock_gl::Scene,
        lock_scene::{Layout, Pose},
        wallpaper_gl::tests::{offscreen, render_with},
    };

    #[test]
    fn applications_have_short_names() {
        assert_eq!(application_name("kitty"), "KITTY");
        assert_eq!(application_name("org.kde.dolphin"), "DOLPHIN");
        assert_eq!(application_name("org.telegram.desktop"), "TELEGRAM");
        assert_eq!(application_name(""), "WINDOW");
    }

    #[test]
    fn old_windows_share_the_lowest_level() {
        let levels =
            |count| -> Vec<usize> { (0..count).map(|index| window_level(index, count)).collect() };
        assert_eq!(levels(3), [1, 2, 3]);
        assert_eq!(levels(9), [1, 1, 1, 2, 3, 4, 5, 6, 7]);
    }

    #[test]
    fn tiles_tell_what_matters() {
        let texts = |snapshot: &Snapshot| -> Vec<String> {
            let tiles = tiles(snapshot).into_iter();
            tiles.map(|tile| tile.text.to_string()).collect()
        };
        assert_eq!(texts(&Snapshot::default()), ["OFFLINE"]);
        let mut snapshot = Snapshot {
            wifi: Some(Wifi::Connected { signal: Some(70) }),
            batteries: vec![
                crate::battery::tests::battery("BAT0", BatteryState::Charging, 5, 10, 1),
                crate::battery::tests::battery("BAT1", BatteryState::Discharging, 1, 10, 1),
            ],
            ..Snapshot::default()
        };
        assert_eq!(texts(&snapshot), ["70%", "50%", "10%"]);
        let tiles = tiles(&snapshot);
        assert_eq!(tiles[1].icon, LockIcon::BatteryCharging);
        assert_eq!((tiles[1].warns, tiles[2].warns), (false, true));

        snapshot.batteries[1].state = BatteryState::Idle;
        assert_eq!(texts(&snapshot), ["70%", "50%"]);
    }

    #[test]
    fn only_music_that_was_playing_is_shown() {
        use crate::media::tests::player;
        let players = |playing| Players {
            list: vec![player("one", playing)],
            selected: 0,
        };
        assert_eq!(Music::find(&Players::default(), None), None);
        assert_eq!(Music::find(&players(false), None), None);
        let playing = Music::find(&players(true), None).unwrap();
        assert!(playing.is_playing);
        // Stays when it is paused, unlike another one.
        let paused = Music::find(&players(false), Some(&playing)).unwrap();
        assert!(!paused.is_playing);
        let other = Players {
            list: vec![player("two", false)],
            selected: 0,
        };
        assert_eq!(Music::find(&other, Some(&playing)), None);
    }

    /// A desktop with two windows that share a level each, of which one is locked.
    fn desktop(studio: &Studio, renderer: &Renderer, painter: &Painter) -> Desktop {
        let plain = |color: [u8; 4]| Rc::new(renderer.upload(8, 8, &color.repeat(64)).unwrap());
        let area = |x| {
            Some(Area {
                x,
                y: 0.05,
                width: 0.48,
                height: 0.9,
            })
        };
        let plate = studio.plate(renderer, (460.0, 480.0), None).unwrap();
        painter.sharpen(&plate);
        let parts = [
            (0, None, Content::Wallpaper(plain([40, 60, 90, 255]))),
            (
                1,
                area(0.01),
                Content::Window(plain([0, 200, 0, 255]), false),
            ),
            (2, area(0.51), Content::Window(Rc::new(plate), true)),
        ];
        Desktop {
            parts: parts
                .into_iter()
                .map(|(level, area, content)| Part {
                    level,
                    area,
                    content,
                })
                .collect(),
            names: vec![
                Name::new("WALLPAPER"),
                Name::new("KITTY"),
                Name {
                    text: "VESKTOP".into(),
                    is_locked: true,
                },
            ],
        }
    }

    #[test]
    fn the_desktop_turns_into_the_lock_screen() {
        let Some(renderer) = offscreen() else {
            eprintln!("skipped: there is no graphics driver for drawing without a screen");
            return;
        };
        let studio = Studio::new(&Settings::default()).unwrap();
        let painter = Painter::new(&renderer, studio.colors().unwrap()).unwrap();
        let desktop = desktop(&studio, &renderer, &painter);
        let user = User {
            name: "jane".into(),
            full_name: "Jane Doe".into(),
        };
        let mut facts = Facts::default();
        let mut panels = Panels::new(user, "");
        let size = (960, 540);
        let layout = Layout::new(size, 1.0, desktop.names.len());
        let labels = studio
            .labels(&renderer, &desktop.names, layout.unit)
            .unwrap();
        panels.add(&studio, layout.unit, &facts).unwrap();
        assert!(panels.update(&renderer).unwrap());
        assert!(!panels.update(&renderer).unwrap());
        let layers = desktop.layers(size);
        let render_at = |panels: &Panels, progress, time| {
            let scene = Scene {
                layout: &layout,
                pose: Pose::new(progress),
                layers: &layers,
                labels: &labels,
                panel: panels.texture(layout.unit),
                tick: 3.0,
                time,
            };
            render_with(&renderer, size, || painter.paint(size, &scene))
        };
        let render = |panels: &Panels, progress| render_at(panels, progress, 1.0);
        let pixel = |image: &[u8], x: i32, y: i32| {
            let start = ((y * size.0 + x) * 4) as usize;
            [image[start], image[start + 1], image[start + 2]]
        };
        // At first, everything is where it was.
        let first = render(&panels, 0.0);
        assert_eq!(pixel(&first, 200, 200), [0, 200, 0]);
        for corner in [(0, 0), (959, 0), (0, 539), (959, 539)] {
            assert_eq!(pixel(&first, corner.0, corner.1), [40, 60, 90]);
        }
        let last = render(&panels, 1.0);
        assert!(last.chunks(4).any(|pixel| pixel[1] > 180 && pixel[0] < 20));
        assert_ne!(pixel(&last, 200, 200), [0, 200, 0]);

        // The warning on the locked window and the grid move, but not the other window.
        let later = render_at(&panels, 1.0, 1.7);
        let middle = |layer: &Layer| {
            let corners = layout.corners(&layer.area, layer.level, &Pose::new(1.0));
            let x = (corners[0].0 + corners[3].0) / 2.0;
            (x as i32, ((corners[0].1 + corners[3].1) / 2.0) as i32)
        };
        let moved = |(x, y): (i32, i32), reach: i32| {
            let places =
                (y - reach..y + reach).flat_map(|y| (x - reach..x + reach).map(move |x| (x, y)));
            places
                .filter(|(x, y)| pixel(&later, *x, *y) != pixel(&last, *x, *y))
                .count()
        };
        assert_eq!(moved(middle(&layers[1]), 20), 0);
        assert!(moved(middle(&layers[2]), 20) > 50);
        // Above the panel is only the grid.
        assert!(moved((200, 50), 40) > 20);
        // It starts again without a jump.
        let (end, start) = (
            render_at(&panels, 1.0, 59.99),
            render_at(&panels, 1.0, 60.01),
        );
        let jumped = (0..100 * size.0)
            .filter(|index| {
                let (x, y) = (index % size.0, index / size.0);
                let (end, start) = (pixel(&end, x, y), pixel(&start, x, y));
                end.iter()
                    .zip(start)
                    .any(|(end, start)| end.abs_diff(start) > 60)
            })
            .count();
        assert!(jumped < 20, "{jumped} pixels jumped");

        // So does the music, once.
        let players = Players {
            list: vec![crate::media::tests::media("Title")],
            selected: 0,
        };
        facts.music = Music::find(&players, None);
        panels.show(&facts);
        assert!(panels.update(&renderer).unwrap());
        panels.show_cover(Some(Artwork::clone_from_slice(
            &[0, 0, 255, 255].repeat(4),
            2,
            2,
        )));
        assert!(panels.update(&renderer).unwrap());
        let with_music = render(&panels, 1.0);
        let is_blue = |pixel: &[u8]| pixel[2] > 240 && pixel[0] < 15 && pixel[1] < 15;
        assert!(with_music.chunks(4).filter(|pixel| is_blue(pixel)).count() > 400);
        let last = with_music;

        // The password only changes the panel.
        facts.password_length = 5;
        panels.show(&facts);
        assert!(panels.update(&renderer).unwrap());
        let typed = render(&panels, 1.0);
        let changed: Vec<usize> = (0..typed.len() / 4)
            .filter(|index| typed[index * 4..][..4] != last[index * 4..][..4])
            .collect();
        assert!(!changed.is_empty());
        assert!(changed.iter().all(|index| index % 960 < 400));
    }
}
