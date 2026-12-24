//! The contents of the windows that show desktops in miniature.

use std::path::PathBuf;

use slint::{Image, Model, ModelRc};

use crate::{
    DesktopOverview, DesktopPreview, OverviewDesktop, OverviewScreen, PreviewTile, hyprland::State,
};

const HEADER_HEIGHT: u32 = 30;
const PREVIEW_WIDTH: u32 = 480;
/// The space around the desktop.
const PREVIEW_MARGIN: u32 = 6;

/// The width of the widest monitor, if there is enough room.
const SCREEN_WIDTH: f32 = 360.0;
/// The space for the number of a desktop.
const LABEL_WIDTH: u32 = 48;
/// The height of the line with the names of the monitors.
const NAMES_HEIGHT: u32 = 20;
const OVERVIEW_GAP: u32 = 10;
const OVERVIEW_MARGIN: u32 = 14;
/// The part of a monitor that is left for bars.
const RESERVED_HEIGHT: u32 = 100;

/// A desktop scaled to a given width.
#[derive(Debug, PartialEq)]
struct Miniature {
    size: (u32, u32),
    /// The last ones are on top.
    windows: Vec<Window>,
}

#[derive(Debug, PartialEq)]
struct Window {
    address: String,
    icon: Option<PathBuf>,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// A window whose picture is wanted, and where to show it.
pub(crate) struct Picture {
    /// The address of the window.
    pub(crate) window: String,
    pub(crate) size: (u32, u32),
    pub(crate) tile: Tile,
}

/// The place of a picture in the interface.
pub(crate) struct Tile {
    tiles: ModelRc<PreviewTile>,
    index: usize,
}

impl Tile {
    pub(crate) fn show_picture(&self, picture: Image) {
        self.change(|tile| {
            tile.picture = picture;
            tile.has_picture = true;
        });
    }

    /// Shows that there will be no picture.
    pub(crate) fn show_locked(&self) {
        self.change(|tile| tile.locked = true);
    }

    fn change(&self, change: impl FnOnce(&mut PreviewTile)) {
        if let Some(mut tile) = self.tiles.row_data(self.index) {
            change(&mut tile);
            self.tiles.set_row_data(self.index, tile);
        }
    }
}

impl Miniature {
    /// Returns `None` if the monitor is unknown.
    fn new(state: &State, monitor: &str, workspace: i32, width: u32) -> Option<Self> {
        let (monitor_width, monitor_height) = state.monitor_size(monitor)?;
        let scale = width as f32 / monitor_width;
        let windows = state
            .windows_on(monitor, workspace)
            .into_iter()
            .map(|window| Window {
                address: window.address.to_owned(),
                icon: window.icon.map(Into::into),
                x: (window.x * scale).round() as i32,
                y: (window.y * scale).round() as i32,
                width: ((window.width * scale).round() as u32).max(1),
                height: ((window.height * scale).round() as u32).max(1),
            })
            .collect();
        Some(Self {
            size: (width, (monitor_height * scale).round() as u32),
            windows,
        })
    }

    fn tiles(&self) -> ModelRc<PreviewTile> {
        let tiles: Vec<PreviewTile> = self
            .windows
            .iter()
            .map(|window| PreviewTile {
                x: window.x as f32,
                y: window.y as f32,
                width: window.width as f32,
                height: window.height as f32,
                // A missing icon only leaves the tile empty.
                icon: window
                    .icon
                    .as_ref()
                    .and_then(|path| Image::load_from_path(path).ok())
                    .unwrap_or_default(),
                ..PreviewTile::default()
            })
            .collect();
        ModelRc::from(tiles.as_slice())
    }

    fn pictures(&self, tiles: &ModelRc<PreviewTile>) -> impl Iterator<Item = Picture> {
        self.windows
            .iter()
            .enumerate()
            .map(|(index, window)| Picture {
                window: window.address.clone(),
                size: (window.width, window.height),
                tile: Tile {
                    tiles: tiles.clone(),
                    index,
                },
            })
    }
}

/// A hidden desktop.
#[derive(Debug, PartialEq)]
pub(crate) struct PreviewView {
    title: String,
    miniature: Miniature,
}

impl PreviewView {
    /// Returns `None` for desktops that are visible anyway or have no windows.
    pub(crate) fn new(state: &State, monitor: &str, workspace: i32) -> Option<Self> {
        if state.is_active(workspace) {
            return None;
        }
        let miniature = Miniature::new(state, monitor, workspace, PREVIEW_WIDTH)?;
        (!miniature.windows.is_empty()).then(|| Self {
            title: format!("DESKTOP {}", State::desktop_number(workspace)),
            miniature,
        })
    }

    pub(crate) fn window_size(&self) -> (u32, u32) {
        let (width, height) = self.miniature.size;
        (
            width + 2 * PREVIEW_MARGIN,
            HEADER_HEIGHT + height + 2 * PREVIEW_MARGIN,
        )
    }

    /// Returns the pictures that are missing.
    pub(crate) fn show(&self, preview: &DesktopPreview) -> Vec<Picture> {
        let tiles = self.miniature.tiles();
        preview.set_header_height(HEADER_HEIGHT as f32);
        preview.set_margin(PREVIEW_MARGIN as f32);
        preview.set_desktop_title(self.title.as_str().into());
        preview.set_tiles(tiles.clone());
        self.miniature.pictures(&tiles).collect()
    }
}

/// All desktops, each across all monitors.
#[derive(Debug, PartialEq)]
pub(crate) struct OverviewView {
    rows: Vec<Row>,
}

#[derive(Debug, PartialEq)]
struct Row {
    number: i32,
    /// The workspace on the monitor that shows the overview. The others follow it.
    workspace: i32,
    active: bool,
    screens: Vec<Screen>,
}

/// The part of a desktop on one monitor.
#[derive(Debug, PartialEq)]
struct Screen {
    monitor: String,
    x: u32,
    miniature: Miniature,
}

impl OverviewView {
    /// Returns `None` if the monitor that shows the overview has no desktops.
    pub(crate) fn new(state: &State, monitor: &str) -> Option<Self> {
        let (room_width, room_height) = state.monitor_size(monitor)?;
        // The name, size and desktops of each monitor.
        let monitors: Vec<_> = state
            .monitor_names()
            .into_iter()
            .filter_map(|name| {
                let desktops = state.desktops(name);
                (!desktops.is_empty()).then_some((name, state.monitor_size(name)?, desktops))
            })
            .collect();
        let (_, _, own) = monitors.iter().find(|(name, ..)| *name == monitor)?;

        // A desktop is in use if it is on any monitor.
        let mut numbers: Vec<i32> = monitors
            .iter()
            .flat_map(|(_, _, desktops)| desktops.iter().map(|desktop| desktop.number))
            .collect();
        numbers.sort_unstable();
        numbers.dedup();

        let count = numbers.len() as u32;
        let gaps = (monitors.len() as u32 - 1) * OVERVIEW_GAP;
        let width_left = room_width - (2 * OVERVIEW_MARGIN + LABEL_WIDTH + gaps) as f32;
        let height_left = room_height - (RESERVED_HEIGHT + Self::height(count, 0)) as f32;
        let widths = monitors.iter().map(|(_, size, _)| size.0);
        let heights = monitors.iter().map(|(_, size, _)| size.1);
        // The same for all monitors, so that their sizes can be compared.
        let scale = (SCREEN_WIDTH / widths.clone().fold(1.0, f32::max))
            .min(width_left / widths.sum::<f32>())
            .min(height_left / count as f32 / heights.fold(1.0, f32::max));
        if scale <= 0.0 {
            return None;
        }

        let rows = numbers
            .into_iter()
            .filter_map(|number| {
                let mut x = 0;
                let mut screens = Vec::new();
                for (name, size, desktops) in &monitors {
                    // Rounding down keeps the sum within the room.
                    let width = ((size.0 * scale) as u32).max(1);
                    let workspace = desktops.first()?.sibling(number);
                    screens.push(Screen {
                        monitor: (*name).to_owned(),
                        x,
                        miniature: Miniature::new(state, name, workspace, width)?,
                    });
                    x += width + OVERVIEW_GAP;
                }
                Some(Row {
                    number,
                    workspace: own.first()?.sibling(number),
                    active: own
                        .iter()
                        .any(|desktop| desktop.number == number && desktop.active),
                    screens,
                })
            })
            .collect();
        Some(Self { rows })
    }

    /// The height of the window for a number of rows.
    fn height(rows: u32, row_height: u32) -> u32 {
        let gaps = rows.saturating_sub(1) * OVERVIEW_GAP;
        HEADER_HEIGHT + NAMES_HEIGHT + rows * row_height + gaps + OVERVIEW_MARGIN * 3 / 2
    }

    fn row_height(&self) -> u32 {
        self.screens()
            .map(|screen| screen.miniature.size.1)
            .max()
            .unwrap_or_default()
    }

    /// The screens of any row, because their sizes are the same in all of them.
    fn screens(&self) -> impl Iterator<Item = &Screen> {
        self.rows.iter().take(1).flat_map(|row| &row.screens)
    }

    pub(crate) fn window_size(&self) -> (u32, u32) {
        let width = self
            .screens()
            .last()
            .map_or(0, |screen| screen.x + screen.miniature.size.0);
        (
            2 * OVERVIEW_MARGIN + LABEL_WIDTH + width,
            Self::height(self.rows.len() as u32, self.row_height()),
        )
    }

    /// Returns the pictures that are missing.
    pub(crate) fn show(&self, overview: &DesktopOverview) -> Vec<Picture> {
        let mut pictures = Vec::new();
        let desktops: Vec<OverviewDesktop> = self
            .rows
            .iter()
            .map(|row| {
                let screens: Vec<OverviewScreen> = row
                    .screens
                    .iter()
                    .map(|screen| {
                        let tiles = screen.miniature.tiles();
                        pictures.extend(screen.miniature.pictures(&tiles));
                        OverviewScreen {
                            x: screen.x as f32,
                            width: screen.miniature.size.0 as f32,
                            height: screen.miniature.size.1 as f32,
                            monitor: screen.monitor.as_str().into(),
                            tiles,
                        }
                    })
                    .collect();
                OverviewDesktop {
                    number: row.number,
                    workspace: row.workspace,
                    active: row.active,
                    screens: ModelRc::from(screens.as_slice()),
                }
            })
            .collect();
        overview.set_row_height(self.row_height() as f32);
        overview.set_label_width(LABEL_WIDTH as f32);
        overview.set_names_height(NAMES_HEIGHT as f32);
        overview.set_gap(OVERVIEW_GAP as f32);
        overview.set_header_height(HEADER_HEIGHT as f32);
        overview.set_margin(OVERVIEW_MARGIN as f32);
        overview.set_desktops(ModelRc::from(desktops.as_slice()));
        pictures
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hyprland::tests::state;

    #[test]
    fn hidden_desktops_with_windows_are_shown_in_miniature() {
        let state = state();
        let view = PreviewView::new(&state, "DP-5", 12).unwrap();
        assert_eq!(view.title, "DESKTOP 2");
        assert_eq!(view.window_size(), (492, 30 + 270 + 12));
        // Relative to the monitor, the last used window on top.
        let places: Vec<_> = view
            .miniature
            .windows
            .iter()
            .map(|window| (window.x, window.y, window.width, window.height))
            .collect();
        assert_eq!(places, [(0, 0, 240, 270), (240, 10, 240, 260)]);

        for workspace in [13, 14] {
            assert_eq!(PreviewView::new(&state, "DP-5", workspace), None);
        }
        assert_eq!(PreviewView::new(&state, "unknown", 12), None);
    }

    #[test]
    fn pictures_know_their_tile() {
        let view = PreviewView::new(&state(), "DP-5", 12).unwrap();
        let tiles = view.miniature.tiles();
        let pictures: Vec<_> = view.miniature.pictures(&tiles).collect();
        assert_eq!(pictures[1].window, "0x2");
        assert_eq!(pictures[1].size, (240, 260));

        pictures[0].tile.show_picture(Image::default());
        pictures[1].tile.show_locked();
        let shown: Vec<_> = tiles
            .iter()
            .map(|tile| (tile.has_picture, tile.locked))
            .collect();
        assert_eq!(shown, [(true, false), (false, true)]);
    }

    #[test]
    fn overview_rows_span_all_monitors() {
        let state = state();
        let view = OverviewView::new(&state, "DP-5").unwrap();
        let monitors = state.monitor_names();
        // Number 8 is active on another monitor, and number 10 has a window on this one.
        let numbers: Vec<_> = view.rows.iter().map(|row| row.number).collect();
        assert_eq!(numbers, [1, 2, 3, 4, 5, 8, 10]);
        for row in &view.rows {
            assert_eq!(row.workspace, 10 + row.number);
            assert_eq!(row.active, row.workspace == 13);
            let shown = row.screens.iter().map(|screen| screen.monitor.as_str());
            assert!(
                shown.eq(monitors
                    .iter()
                    .copied()
                    .filter(|name| !state.desktops(name).is_empty()))
            );
        }
        // Visible and empty desktops are included as well.
        let windows: Vec<_> = view
            .rows
            .iter()
            .map(|row| {
                let screens = row.screens.iter();
                screens
                    .filter(|screen| screen.monitor == "DP-5")
                    .map(|screen| screen.miniature.windows.len())
                    .sum::<usize>()
            })
            .collect();
        assert_eq!(windows[..5], [0, 2, 1, 0, 0]);
        assert_eq!(OverviewView::new(&state, "unknown"), None);
    }

    #[test]
    fn overview_fits_on_every_monitor() {
        let state = state();
        for monitor in state.monitor_names() {
            let Some(view) = OverviewView::new(&state, monitor) else {
                assert!(state.desktops(monitor).is_empty());
                continue;
            };
            let (width, height) = view.window_size();
            let room = state.monitor_size(monitor).unwrap();
            assert!(width as f32 <= room.0, "{monitor}: {width} wide");
            assert!(
                (height + RESERVED_HEIGHT) as f32 <= room.1 + view.rows.len() as f32,
                "{monitor}: {height} high"
            );
        }
    }
}
