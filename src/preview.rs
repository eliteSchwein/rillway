//! The contents of the window that shows a hidden desktop in miniature.

use std::path::PathBuf;

use slint::{Image, Model, ModelRc};

use crate::{DesktopPreview, PreviewTile, hyprland::State};

const WIDTH: u32 = 480;
const HEADER_HEIGHT: u32 = 30;
/// The space around the desktop.
const MARGIN: u32 = 6;

#[derive(Debug, PartialEq)]
pub(crate) struct PreviewView {
    title: String,
    /// The size of the miniature.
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

impl PreviewView {
    /// Returns `None` for desktops that are visible anyway or have no windows.
    pub(crate) fn new(state: &State, monitor: &str, workspace: i32) -> Option<Self> {
        if state.is_active(workspace) {
            return None;
        }
        let (width, height) = state.monitor_size(monitor)?;
        let scale = WIDTH as f32 / width;
        let windows: Vec<Window> = state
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
        (!windows.is_empty()).then(|| Self {
            title: format!("DESKTOP {}", State::desktop_number(workspace)),
            size: (WIDTH, (height * scale).round() as u32),
            windows,
        })
    }

    pub(crate) fn window_size(&self) -> (u32, u32) {
        let (width, height) = self.size;
        (width + 2 * MARGIN, HEADER_HEIGHT + height + 2 * MARGIN)
    }

    /// The address and size of every window, to take its picture.
    pub(crate) fn pictures(&self) -> impl Iterator<Item = (&str, (u32, u32))> {
        self.windows
            .iter()
            .map(|window| (window.address.as_str(), (window.width, window.height)))
    }

    pub(crate) fn show(&self, preview: &DesktopPreview) {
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
        preview.set_header_height(HEADER_HEIGHT as f32);
        preview.set_margin(MARGIN as f32);
        preview.set_desktop_title(self.title.as_str().into());
        preview.set_tiles(ModelRc::from(tiles.as_slice()));
    }

    pub(crate) fn show_picture(&self, preview: &DesktopPreview, address: &str, picture: Image) {
        self.change_tile(preview, address, |tile| {
            tile.picture = picture;
            tile.has_picture = true;
        });
    }

    /// Shows that there will be no picture of a window.
    pub(crate) fn show_locked(&self, preview: &DesktopPreview, address: &str) {
        self.change_tile(preview, address, |tile| tile.locked = true);
    }

    fn change_tile(
        &self,
        preview: &DesktopPreview,
        address: &str,
        change: impl FnOnce(&mut PreviewTile),
    ) {
        let tiles = preview.get_tiles();
        let index = self
            .windows
            .iter()
            .position(|window| window.address == address);
        if let Some((index, mut tile)) =
            index.and_then(|index| Some((index, tiles.row_data(index)?)))
        {
            change(&mut tile);
            tiles.set_row_data(index, tile);
        }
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
            .windows
            .iter()
            .map(|window| (window.x, window.y, window.width, window.height))
            .collect();
        assert_eq!(places, [(0, 0, 240, 270), (240, 10, 240, 260)]);
        let pictures: Vec<_> = view.pictures().collect();
        assert_eq!(pictures[1], ("0x2", (240, 260)));

        for workspace in [13, 14] {
            assert_eq!(PreviewView::new(&state, "DP-5", workspace), None);
        }
        assert_eq!(PreviewView::new(&state, "unknown", 12), None);
    }
}
