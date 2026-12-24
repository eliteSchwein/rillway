//! The contents of the windows that show desktops in miniature.

use std::path::PathBuf;

use slint::{Image, Model, ModelRc};

use crate::{DesktopOverview, DesktopPreview, OverviewDesktop, PreviewTile, hyprland::State};

const HEADER_HEIGHT: u32 = 30;
const PREVIEW_WIDTH: u32 = 480;
/// The space around the desktop.
const PREVIEW_MARGIN: u32 = 6;

const CARD_WIDTH: u32 = 360;
const LABEL_HEIGHT: u32 = 24;
const COLUMNS: u32 = 5;
const CARD_GAP: u32 = 10;
const OVERVIEW_MARGIN: u32 = 14;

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

/// All desktops of a monitor.
#[derive(Debug, PartialEq)]
pub(crate) struct OverviewView {
    /// The size of each miniature.
    size: (u32, u32),
    cards: Vec<Card>,
}

#[derive(Debug, PartialEq)]
struct Card {
    number: i32,
    workspace: i32,
    active: bool,
    miniature: Miniature,
}

impl OverviewView {
    /// Returns `None` if the monitor has no desktops.
    pub(crate) fn new(state: &State, monitor: &str) -> Option<Self> {
        let (monitor_width, _) = state.monitor_size(monitor)?;
        let spacing = 2 * OVERVIEW_MARGIN + (COLUMNS - 1) * CARD_GAP;
        // Small monitors get smaller cards.
        let room = (monitor_width as u32).saturating_sub(spacing) / COLUMNS;
        let width = room.clamp(1, CARD_WIDTH);
        let cards: Vec<Card> = state
            .desktops(monitor)
            .into_iter()
            .filter_map(|desktop| {
                Some(Card {
                    number: desktop.number,
                    workspace: desktop.workspace,
                    active: desktop.active,
                    miniature: Miniature::new(state, monitor, desktop.workspace, width)?,
                })
            })
            .collect();
        let size = cards.first()?.miniature.size;
        Some(Self { size, cards })
    }

    pub(crate) fn window_size(&self) -> (u32, u32) {
        let count = self.cards.len() as u32;
        let (columns, rows) = (count.min(COLUMNS), count.div_ceil(COLUMNS));
        let length = |count: u32, card: u32| count * (card + CARD_GAP) - CARD_GAP;
        (
            length(columns, self.size.0) + 2 * OVERVIEW_MARGIN,
            HEADER_HEIGHT + length(rows, LABEL_HEIGHT + self.size.1) + 2 * OVERVIEW_MARGIN,
        )
    }

    /// Returns the pictures that are missing.
    pub(crate) fn show(&self, overview: &DesktopOverview) -> Vec<Picture> {
        let mut pictures = Vec::new();
        let desktops: Vec<OverviewDesktop> = self
            .cards
            .iter()
            .map(|card| {
                let tiles = card.miniature.tiles();
                pictures.extend(card.miniature.pictures(&tiles));
                OverviewDesktop {
                    number: card.number,
                    workspace: card.workspace,
                    active: card.active,
                    tiles,
                }
            })
            .collect();
        overview.set_columns(COLUMNS as i32);
        overview.set_card_width(self.size.0 as f32);
        overview.set_card_height((LABEL_HEIGHT + self.size.1) as f32);
        overview.set_label_height(LABEL_HEIGHT as f32);
        overview.set_gap(CARD_GAP as f32);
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
    fn overview_contains_all_desktops_of_a_monitor() {
        let state = state();
        let view = OverviewView::new(&state, "DP-5").unwrap();
        let expected: Vec<_> = state
            .desktops("DP-5")
            .iter()
            .map(|desktop| (desktop.number, desktop.workspace, desktop.active))
            .collect();
        let cards: Vec<_> = view
            .cards
            .iter()
            .map(|card| (card.number, card.workspace, card.active))
            .collect();
        assert!(cards.len() >= 5);
        assert_eq!(cards, expected);
        // Visible and empty desktops are included as well.
        let windows: Vec<_> = view
            .cards
            .iter()
            .map(|card| card.miniature.windows.len())
            .collect();
        assert_eq!(windows[..5], [0, 2, 1, 0, 0]);
        assert_eq!(OverviewView::new(&state, "unknown"), None);
    }

    #[test]
    fn overview_fits_on_its_monitor() {
        let miniature = || Miniature {
            size: (360, 203),
            windows: Vec::new(),
        };
        let cards = |count| OverviewView {
            size: (360, 203),
            cards: (1..=count)
                .map(|number| Card {
                    number,
                    workspace: number,
                    active: false,
                    miniature: miniature(),
                })
                .collect(),
        };
        assert_eq!(cards(5).window_size(), (1868, 30 + 227 + 28));
        // The sixth one starts another row.
        assert_eq!(cards(6).window_size(), (1868, 30 + 2 * 227 + 10 + 28));

        // 1080 pixels wide because it is rotated.
        let small = OverviewView::new(&state(), "HDMI-A-3").unwrap();
        assert!(small.window_size().0 <= 1080);
    }
}
