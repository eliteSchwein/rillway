//! Lets the user choose what a program may record.
//!
//! The desktop portal of Hyprland starts `rillway-share-picker`, describes the windows and
//! monitors in environment variables, and reads the choice from the output. The program only
//! passes this on to the bar, which shows the window.

use std::{
    env, error::Error, io::Write, os::unix::process::CommandExt, path::PathBuf, process,
    sync::mpsc::Sender, thread, time::Duration,
};

use image::{RgbaImage, imageops};
use serde::{Deserialize, Serialize};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    ShareTile, ShareWindow,
    apps::AppIcons,
    grid::{Grid, GridKey},
    hyprland, icons,
    ipc::{self, Command, Reply},
    launcher, models,
    snapshot::{self, Pixels, Subject},
    tray::Icon,
};

/// The name under which the portal starts Rillway, because it cannot pass arguments.
pub(crate) const PROGRAM: &str = "rillway-share-picker";
/// Comes with the portal.
const FALLBACK: &str = "hyprland-share-picker";
const ALLOW_RESTORING: &str = "--allow-token";
const WINDOW_LIST: &str = "XDPH_WINDOW_SHARING_LIST";
const SCREEN_LIST: &str = "XDPH_OUTPUT_SHARING_LIST";

pub(crate) const WIDTH: u32 = 1022;
/// The size of the pictures.
const TILE: (u32, u32) = (240, 135);
/// What the tiles are surrounded by.
const FRAME_HEIGHT: u32 = 112;
const ROW_HEIGHT: u32 = TILE.1 + 38;
const MAX_ROWS: u32 = 4;
const ICON_SIZE: u32 = 18;
/// How long a picture may take. The window with the monitors only opens after theirs.
const PATIENCE: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Request {
    windows: Vec<SharedWindow>,
    screens: Vec<SharedScreen>,
    /// Whether the program may record the same thing again without asking. The portal only knows
    /// the default.
    may_restore: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct SharedWindow {
    /// How the portal calls it.
    id: u32,
    class: String,
    title: String,
    /// How Hyprland calls it, or zero if that is unknown.
    address: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
struct SharedScreen {
    name: String,
    /// In logical pixels.
    width: i32,
    height: i32,
}

impl Request {
    fn parse(windows: &str, screens: &str, may_restore: bool) -> Self {
        Self {
            windows: parse_windows(windows),
            screens: parse_screens(screens),
            may_restore,
        }
    }

    pub(crate) fn has_screen(&self, name: &str) -> bool {
        self.screens.iter().any(|screen| screen.name == name)
    }
}

/// Splits off everything before the separator.
fn take_until<'a>(rest: &mut &'a str, separator: &str) -> Option<&'a str> {
    let (value, after) = rest.split_once(separator)?;
    *rest = after;
    Some(value)
}

fn parse_windows(mut list: &str) -> Vec<SharedWindow> {
    let mut windows = Vec::new();
    while let Some(id) = take_until(&mut list, "[HC>]") {
        let (Some(class), Some(title), Some(address)) = (
            take_until(&mut list, "[HT>]"),
            take_until(&mut list, "[HE>]"),
            take_until(&mut list, "[HA>]"),
        ) else {
            break;
        };
        if let Ok(id) = id.parse() {
            windows.push(SharedWindow {
                id,
                class: class.to_owned(),
                title: title.to_owned(),
                address: address.parse().unwrap_or(0),
            });
        }
    }
    windows
}

fn parse_screens(mut list: &str) -> Vec<SharedScreen> {
    let mut screens = Vec::new();
    while let Some(screen) = parse_screen(&mut list) {
        screens.push(screen);
    }
    screens
}

fn parse_screen(list: &mut &str) -> Option<SharedScreen> {
    let length: usize = take_until(list, ":")?.parse().ok()?;
    // The name may contain separators.
    let (name, rest) = list.split_at_checked(length)?;
    *list = rest.strip_prefix(':')?;
    let geometry = take_until(list, ";")?;
    let numbers: Vec<i32> = geometry
        .split(':')
        .map(|number| number.parse().ok())
        .collect::<Option<_>>()?;
    let &[_, _, width, height] = numbers.as_slice() else {
        return None;
    };
    Some(SharedScreen {
        name: name.to_owned(),
        width,
        height,
    })
}

/// What the portal has to read for a choice.
fn answer(choice: &str, may_restore: bool) -> String {
    let flags = if may_restore { "r" } else { "" };
    format!("[SELECTION]{flags}/{choice}")
}

/// Asks through the bar, and prints its answer for the portal. It prints nothing if the user
/// cancels.
pub(crate) fn run(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let list = |name| env::var_os(name).map(|list| list.to_string_lossy().into_owned());
    let (Some(windows), Some(screens)) = (list(WINDOW_LIST), list(SCREEN_LIST)) else {
        return Err("only the desktop portal of Hyprland can start the share picker".into());
    };
    let may_restore = arguments.iter().any(|argument| argument == ALLOW_RESTORING);
    let request = Request::parse(&windows, &screens, may_restore);
    match ipc::send(Command::Share(request)) {
        Ok(answer) => {
            if !answer.is_empty() {
                writeln!(std::io::stdout(), "{answer}")?;
            }
            Ok(())
        }
        Err(error) => {
            // Sharing the screen should not depend on the bar.
            eprintln!("rillway: {error}; opening {FALLBACK} instead");
            let error = process::Command::new(FALLBACK).args(arguments).exec();
            Err(format!("could not start {FALLBACK}: {error}").into())
        }
    }
}

/// What the window shows besides the names.
pub(crate) enum Update {
    /// The icons of the windows, and the pictures of the monitors. Arrives first.
    Screens(Vec<Option<PathBuf>>, Vec<Option<Picture>>),
    /// Contains the position of the window and `None` if there will be no picture.
    Window(usize, Option<Picture>),
}

type Picture = SharedPixelBuffer<Rgba8Pixel>;

/// Takes the pictures on its own thread. `publish` returns whether they are still wanted.
///
/// The monitors come first, so that the window is not in their pictures.
pub(crate) fn take_pictures(
    request: Request,
    scale: u32,
    publish: impl Fn(Update) -> bool + Send + 'static,
) -> std::io::Result<()> {
    thread::Builder::new()
        .name("share picker".into())
        .spawn(move || {
            let mut icons = AppIcons::new();
            let icons = request
                .windows
                .iter()
                .map(|window| icons.find(&window.class))
                .collect();
            let subjects: Vec<Subject> = request
                .screens
                .iter()
                .map(|screen| Subject::TopEdge {
                    monitor: screen.name.clone(),
                    height: screen.height,
                })
                .collect();
            let screens = take(&subjects)
                .into_iter()
                .map(|pixels| shrink(pixels?, scale))
                .collect();
            if !publish(Update::Screens(icons, screens)) {
                return;
            }
            for (index, window) in request.windows.iter().enumerate() {
                let picture = take_window(window).and_then(|pixels| shrink(pixels, scale));
                if !publish(Update::Window(index, picture)) {
                    return;
                }
            }
        })?;
    Ok(())
}

fn take(subjects: &[Subject]) -> Vec<Option<Pixels>> {
    snapshot::take(subjects, PATIENCE).unwrap_or_else(|error| {
        eprintln!("rillway: could not take pictures for the share picker: {error}");
        vec![None; subjects.len()]
    })
}

/// Returns `None` for windows that must not be shared.
fn take_window(window: &SharedWindow) -> Option<Pixels> {
    if window.address == 0 {
        return None;
    }
    let address = format!("{:#x}", window.address);
    if !hyprland::may_capture(&address) {
        return None;
    }
    take(&[Subject::Window(address)]).pop()?
}

/// Makes a picture fit into a tile.
fn shrink(pixels: Pixels, scale: u32) -> Option<Picture> {
    let (width, height) = fit(
        (pixels.width, pixels.height),
        (TILE.0 * scale, TILE.1 * scale),
    );
    let source = RgbaImage::from_raw(pixels.width, pixels.height, pixels.rgba)?;
    let small = imageops::thumbnail(&source, width, height);
    Some(SharedPixelBuffer::clone_from_slice(&small, width, height))
}

/// Keeps the proportions, and never enlarges.
fn fit((width, height): (u32, u32), room: (u32, u32)) -> (u32, u32) {
    let scale = (room.0 as f32 / width as f32)
        .min(room.1 as f32 / height as f32)
        .min(1.0);
    let scaled = |length: u32| ((length as f32 * scale).round() as u32).max(1);
    (scaled(width), scaled(height))
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Page {
    #[default]
    Windows,
    Screens,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ShareEvent {
    /// Contain the position among the visible tiles.
    Pick(usize),
    Point(usize),
    /// Contains the number of rows.
    Scroll(i32),
    Open(Page),
    /// Starts to select a part of a monitor.
    SelectRegion,
    /// Contains the position of the monitor among those that are selected on.
    PickRegion(usize, ScreenRegion),
    CancelRegion,
    ToggleRestoring,
}

/// In logical pixels of its monitor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScreenRegion {
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) width: i32,
    pub(crate) height: i32,
}

impl ScreenRegion {
    pub(crate) fn choice(self, screen: &str) -> String {
        let Self {
            x,
            y,
            width,
            height,
        } = self;
        format!("region:{screen}@{x},{y},{width},{height}")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShareKey {
    Grid(GridKey),
    Edit(launcher::Key),
    SwitchPage,
}

impl ShareKey {
    pub(crate) fn read(symbol: Keysym, text: Option<&str>, ctrl: bool) -> Option<Self> {
        if matches!(symbol, Keysym::Tab | Keysym::ISO_Left_Tab) {
            return Some(Self::SwitchPage);
        }
        GridKey::read(symbol)
            .map(Self::Grid)
            .or_else(|| launcher::Key::read(symbol, text, ctrl).map(Self::Edit))
    }
}

struct Tile {
    title: String,
    /// Is searched, but only the title is shown.
    class: String,
    choice: String,
    icon: Option<Image>,
    picture: Option<Image>,
    is_locked: bool,
}

/// An open question. The program that asked is told that it was canceled if this is dropped
/// without an answer.
pub(crate) struct SharePicker {
    pub(crate) request: Request,
    reply: Sender<Reply>,
    page: Page,
    windows: Vec<Tile>,
    screens: Vec<Tile>,
    /// Only applies to the windows.
    query: String,
    /// The positions of the tiles that match.
    results: Vec<usize>,
    grid: Grid,
}

impl SharePicker {
    pub(crate) fn new(request: Request, reply: Sender<Reply>) -> Self {
        let tile = |title: String, class: &str, choice| Tile {
            title,
            class: class.to_owned(),
            choice,
            icon: None,
            picture: None,
            is_locked: false,
        };
        let windows: Vec<Tile> = request
            .windows
            .iter()
            .map(|window| {
                let title = [&window.title, &window.class]
                    .into_iter()
                    .find(|name| !name.trim().is_empty())
                    .map_or("UNNAMED", |name| name.as_str());
                let title = title.replace(char::is_control, " ");
                tile(title, &window.class, format!("window:{}", window.id))
            })
            .collect();
        let screens = request
            .screens
            .iter()
            .map(|screen| {
                let SharedScreen {
                    name,
                    width,
                    height,
                } = screen;
                let title = format!("{name}  {width} × {height}");
                tile(title, "", format!("screen:{name}"))
            })
            .collect();
        let mut picker = Self {
            request,
            reply,
            page: if windows.is_empty() {
                Page::Screens
            } else {
                Page::Windows
            },
            windows,
            screens,
            query: String::new(),
            results: Vec::new(),
            grid: Grid::default(),
        };
        picker.search();
        picker
    }

    /// Ends the question.
    pub(crate) fn answer(self, choice: String) {
        // The portal may have given up.
        let answer = answer(&choice, self.request.may_restore);
        let _ = self.reply.send(Ok(answer));
    }

    pub(crate) fn fail(self, error: &str) {
        let _ = self.reply.send(Err(error.to_owned()));
    }

    pub(crate) fn update(&mut self, update: Update, scale: u32) {
        match update {
            Update::Screens(paths, pictures) => {
                for (tile, path) in self.windows.iter_mut().zip(paths) {
                    tile.icon =
                        path.and_then(|path| icons::load(&Icon::File(path), ICON_SIZE * scale));
                }
                for (tile, picture) in self.screens.iter_mut().zip(pictures) {
                    tile.is_locked = picture.is_none();
                    tile.picture = picture.map(Image::from_rgba8);
                }
            }
            Update::Window(index, picture) => {
                if let Some(tile) = self.windows.get_mut(index) {
                    tile.is_locked = picture.is_none();
                    tile.picture = picture.map(Image::from_rgba8);
                }
            }
        }
    }

    fn tiles(&self) -> &[Tile] {
        match self.page {
            Page::Windows => &self.windows,
            Page::Screens => &self.screens,
        }
    }

    /// The size for the current page. It stays the same during a search.
    pub(crate) fn size(&mut self, room: u32) -> (u32, u32) {
        let most = (room.saturating_sub(FRAME_HEIGHT) / ROW_HEIGHT).clamp(1, MAX_ROWS);
        let rows = (self.tiles().len().div_ceil(Grid::COLUMNS) as u32).clamp(1, most);
        self.grid.set_visible_rows(rows as usize);
        // Keeps the selection visible.
        self.grid.select(self.grid.selected().unwrap_or(0));
        (WIDTH, FRAME_HEIGHT + rows * ROW_HEIGHT)
    }

    pub(crate) fn open(&mut self, page: Page) {
        self.page = page;
        self.query.clear();
        self.search();
    }

    fn search(&mut self) {
        let query = self.query.to_lowercase();
        self.results = self
            .tiles()
            .iter()
            .enumerate()
            .filter(|(_, tile)| {
                let text = format!("{} {}", tile.title, tile.class).to_lowercase();
                query.split_whitespace().all(|word| text.contains(word))
            })
            .map(|(index, _)| index)
            .collect();
        self.grid.reset(self.results.len(), 0);
    }

    pub(crate) fn toggle_restoring(&mut self) {
        self.request.may_restore = !self.request.may_restore;
    }

    pub(crate) fn scroll(&mut self, rows: i32) {
        self.grid.scroll(rows);
    }

    pub(crate) fn point_at(&mut self, tile: usize) {
        self.grid.point_at(tile);
    }

    /// Returns what to share.
    pub(crate) fn pick(&mut self, tile: usize) -> Option<String> {
        if !self.grid.point_at(tile) {
            return None;
        }
        self.press(ShareKey::Grid(GridKey::Pick))
    }

    /// Returns what to share if that was decided.
    pub(crate) fn press(&mut self, key: ShareKey) -> Option<String> {
        match key {
            ShareKey::Grid(key) => {
                let result = *self.results.get(self.grid.press(key)?)?;
                return Some(self.tiles().get(result)?.choice.clone());
            }
            ShareKey::SwitchPage => self.open(match self.page {
                Page::Windows => Page::Screens,
                Page::Screens => Page::Windows,
            }),
            ShareKey::Edit(key) => {
                // There are too few monitors to search them.
                if self.page == Page::Screens {
                    self.open(Page::Windows);
                }
                key.edit(&mut self.query);
                self.search();
            }
        }
        None
    }

    pub(crate) fn show(&self, window: &ShareWindow) {
        let selected = self.grid.selected();
        let tiles = self
            .grid
            .visible()
            .filter_map(|position| {
                let tile = self.tiles().get(*self.results.get(position)?)?;
                Some(ShareTile {
                    title: tile.title.as_str().into(),
                    has_icon: tile.icon.is_some(),
                    icon: tile.icon.clone().unwrap_or_default(),
                    has_picture: tile.picture.is_some(),
                    picture: tile.picture.clone().unwrap_or_default(),
                    locked: tile.is_locked,
                    selected: selected == Some(position),
                })
            })
            .collect();
        window.set_tiles(models::update(window.get_tiles(), tiles));
        window.set_screens_open(self.page == Page::Screens);
        window.set_window_count(self.windows.len() as i32);
        window.set_screen_count(self.screens.len() as i32);
        window.set_may_restore(self.request.may_restore);
        window.set_query(self.query.as_str().into());
        window.set_position(self.grid.position("").into());
        window.set_first_row(self.grid.first_row() as i32);
        window.set_visible_rows(self.grid.visible_rows() as i32);
        window.set_all_rows(self.grid.rows() as i32);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc::{self, Receiver, TryRecvError};

    use super::*;

    const WINDOWS: &str = "17[HC>]firefox[HT>]News: a; b[HE>]94210[HA>]\
        4294967295[HC>]kitty[HT>][HE>]0[HA>]";
    const SCREENS: &str = "4:DP-3:0:0:3840:2160;5:a:b;c:-1024:0:1024:600;";

    pub(crate) fn request() -> Request {
        Request::parse(WINDOWS, SCREENS, true)
    }

    fn picker() -> (SharePicker, Receiver<Reply>) {
        let (reply, answer) = mpsc::channel();
        let mut picker = SharePicker::new(request(), reply);
        picker.size(1000);
        (picker, answer)
    }

    #[test]
    fn lists_of_the_portal_are_read() {
        let request = request();
        assert_eq!(
            request.windows,
            [
                SharedWindow {
                    id: 17,
                    class: "firefox".into(),
                    title: "News: a; b".into(),
                    address: 94210,
                },
                SharedWindow {
                    id: u32::MAX,
                    class: "kitty".into(),
                    title: "".into(),
                    address: 0,
                },
            ]
        );
        let names: Vec<_> = request
            .screens
            .iter()
            .map(|screen| (screen.name.as_str(), screen.width, screen.height))
            .collect();
        assert_eq!(names, [("DP-3", 3840, 2160), ("a:b;c", 1024, 600)]);
        assert!(request.has_screen("DP-3") && !request.has_screen("DP-4"));
    }

    #[test]
    fn broken_lists_do_not_hide_what_came_before() {
        for rest in ["", "x", "9[HC>]a[HT>]b", "9[HC>]a[HT>]b[HE>]1"] {
            assert_eq!(parse_windows(&format!("{WINDOWS}{rest}")).len(), 2);
        }
        assert_eq!(parse_windows("x[HC>]a[HT>]b[HE>]1[HA>]"), []);
        for rest in [
            "",
            "x",
            "99:DP-1:0:0:1:1;",
            "4:DP-1:0:0:1;",
            "4:DP-1:0:0:1:x;",
            "1:ä:",
        ] {
            assert_eq!(parse_screens(&format!("{SCREENS}{rest}")).len(), 2);
        }
    }

    #[test]
    fn choices_are_written_for_the_portal() {
        assert_eq!(answer("window:17", true), "[SELECTION]r/window:17");
        assert_eq!(answer("screen:DP-3", false), "[SELECTION]/screen:DP-3");
        let region = ScreenRegion {
            x: 0,
            y: 20,
            width: 300,
            height: 40,
        };
        assert_eq!(region.choice("DP-3"), "region:DP-3@0,20,300,40");
    }

    #[test]
    fn restoring_can_be_allowed_and_forbidden() {
        let answered = |toggles: usize| {
            let (mut picker, answer) = picker();
            for _ in 0..toggles {
                picker.toggle_restoring();
            }
            picker.answer("window:17".into());
            answer.try_recv().unwrap().unwrap()
        };
        assert_eq!(answered(0), "[SELECTION]r/window:17");
        assert_eq!(answered(1), "[SELECTION]/window:17");
        assert_eq!(answered(2), "[SELECTION]r/window:17");
    }

    #[test]
    fn windows_and_screens_can_be_chosen() {
        let (mut picker, _answer) = picker();
        let pick = || ShareKey::Grid(GridKey::Pick);
        assert_eq!(picker.press(pick()), Some("window:17".into()));
        assert_eq!(picker.pick(1), Some("window:4294967295".into()));
        assert_eq!(picker.pick(2), None);
        assert_eq!(picker.press(ShareKey::SwitchPage), None);
        assert_eq!(picker.press(pick()), Some("screen:DP-3".into()));
        assert_eq!(picker.pick(1), Some("screen:a:b;c".into()));
    }

    #[test]
    fn typing_searches_the_windows() {
        let (mut picker, _answer) = picker();
        picker.open(Page::Screens);
        let text = |text: &str| ShareKey::Edit(launcher::Key::Text(text.into()));
        assert_eq!(picker.press(text("KIT")), None);
        assert_eq!(picker.page, Page::Windows);
        assert_eq!(picker.results, [1]);
        // Nothing that does not match may be shared.
        picker.press(text("x"));
        assert_eq!(picker.press(ShareKey::Grid(GridKey::Pick)), None);
        picker.press(ShareKey::Edit(launcher::Key::DeleteAll));
        assert_eq!(picker.results, [0, 1]);
    }

    #[test]
    fn a_dropped_question_counts_as_canceled() {
        let (picker, answer) = picker();
        assert_eq!(answer.try_recv(), Err(TryRecvError::Empty));
        drop(picker);
        assert_eq!(answer.try_recv(), Err(TryRecvError::Disconnected));
    }

    #[test]
    fn size_fits_the_contents_and_the_monitor() {
        let (reply, _answer) = mpsc::channel();
        let list: String = (0..30)
            .map(|id| format!("{id}[HC>]a[HT>]b[HE>]1[HA>]"))
            .collect();
        let mut picker = SharePicker::new(Request::parse(&list, SCREENS, false), reply);
        assert_eq!(picker.size(2060), (WIDTH, 804));
        assert_eq!(picker.size(500), (WIDTH, 458));
        assert_eq!(picker.size(0), (WIDTH, 285));
        picker.open(Page::Screens);
        assert_eq!(picker.size(2060), (WIDTH, 285));
    }

    #[test]
    fn pictures_keep_their_proportions() {
        assert_eq!(fit((3840, 2160), (240, 135)), (240, 135));
        assert_eq!(fit((600, 1200), (240, 135)), (68, 135));
        assert_eq!(fit((100, 50), (240, 135)), (100, 50));
        assert_eq!(fit((9000, 1), (240, 135)), (240, 1));
    }
}
