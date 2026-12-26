//! Lets the user pick a wallpaper.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{
    WallpaperPicker, WallpaperTile,
    config::Colors,
    grid::{Grid, GridKey},
    models,
    thumbnails::{SIZE as TILE, Update},
};

pub(crate) const WIDTH: u32 = 894;
/// What the tiles are surrounded by.
const FRAME_HEIGHT: u32 = 118;
const ROW_HEIGHT: u32 = TILE.1 + 10;
const MAX_ROWS: u32 = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PickerEvent {
    /// Contain the position among the visible images.
    Pick(usize),
    Point(usize),
    /// Contains the number of rows.
    Scroll(i32),
    Random,
    /// Whether to change only the monitor with the picker.
    Restrict(bool),
    UseColors(Colors),
    Key(GridKey),
}

#[derive(Default)]
pub(crate) struct Picker {
    images: Vec<PathBuf>,
    thumbnails: HashMap<PathBuf, Image>,
    grid: Grid,
    /// The name of the monitor on which the picker is open.
    monitor: String,
    is_restricted: bool,
}

impl Picker {
    /// Returns the size that fits into the given height.
    pub(crate) fn open(&mut self, monitor: &str, is_restricted: bool, height: u32) -> (u32, u32) {
        let rows = (height.saturating_sub(FRAME_HEIGHT) / ROW_HEIGHT).clamp(1, MAX_ROWS);
        self.grid.set_visible_rows(rows as usize);
        self.monitor = monitor.into();
        self.is_restricted = is_restricted;
        (WIDTH, FRAME_HEIGHT + rows * ROW_HEIGHT)
    }

    /// The monitor to change, or `None` for all of them.
    pub(crate) fn monitor(&self) -> Option<&str> {
        self.is_restricted.then_some(self.monitor.as_str())
    }

    pub(crate) fn restrict(&mut self, is_restricted: bool) {
        self.is_restricted = is_restricted;
    }

    pub(crate) fn update(&mut self, update: Update) {
        match update {
            Update::Images(images) => {
                let selected = self.selected().cloned();
                self.thumbnails.retain(|path, _| images.contains(path));
                self.images = images;
                self.select_image(selected.as_deref());
            }
            Update::Thumbnail(path, pixels) => {
                let pixels =
                    SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&pixels, TILE.0, TILE.1);
                self.thumbnails.insert(path, Image::from_rgba8(pixels));
            }
        }
    }

    fn selected(&self) -> Option<&PathBuf> {
        self.images.get(self.grid.selected()?)
    }

    /// Selects the given image, or the first one if it is not there.
    pub(crate) fn select_image(&mut self, image: Option<&Path>) {
        let position = |image| self.images.iter().position(|path| path == image);
        let selected = image.and_then(position).unwrap_or(0);
        self.grid.reset(self.images.len(), selected);
    }

    pub(crate) fn scroll(&mut self, rows: i32) {
        self.grid.scroll(rows);
    }

    pub(crate) fn point_at(&mut self, tile: usize) {
        self.grid.point_at(tile);
    }

    /// Returns the image if one was picked.
    pub(crate) fn press(&mut self, key: GridKey) -> Option<PathBuf> {
        self.images.get(self.grid.press(key)?).cloned()
    }

    pub(crate) fn show(&self, window: &WallpaperPicker, current: Option<&Path>, colors: Colors) {
        let selected = self.selected();
        let visible = self.grid.visible();
        let tiles = self
            .images
            .iter()
            .skip(visible.start)
            .take(visible.len())
            .map(|path| {
                let thumbnail = self.thumbnails.get(path);
                WallpaperTile {
                    name: name(path).into(),
                    has_picture: thumbnail.is_some(),
                    picture: thumbnail.cloned().unwrap_or_default(),
                    selected: selected == Some(path),
                    active: current == Some(path),
                }
            })
            .collect();
        window.set_tiles(models::update(window.get_tiles(), tiles));
        window.set_selected_name(selected.map(|path| name(path)).unwrap_or_default().into());
        window.set_position(self.grid.position("NO IMAGES").into());
        window.set_monitor(self.monitor.as_str().into());
        window.set_restricted(self.is_restricted);
        window.set_wallpaper_colors(colors == Colors::Wallpaper);
        window.set_first_row(self.grid.first_row() as i32);
        window.set_visible_rows(self.grid.visible_rows() as i32);
        window.set_all_rows(self.grid.rows() as i32);
    }
}

fn name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Picks any image but the current one.
pub(crate) fn random(images: &[PathBuf], current: Option<&Path>) -> Option<PathBuf> {
    let others: Vec<&PathBuf> = images
        .iter()
        .filter(|path| Some(path.as_path()) != current)
        .collect();
    // Nobody has to be surprised by more than the time.
    let time = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |time| time.subsec_micros());
    let index = (time as usize).checked_rem(others.len())?;
    others.get(index).map(|path| path.to_path_buf())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn picker(count: usize) -> Picker {
        let mut picker = Picker::default();
        picker.open("DP-1", false, 600);
        picker.update(Update::Images(
            (0..count)
                .map(|index| format!("/{index}.png").into())
                .collect(),
        ));
        picker
    }

    #[test]
    fn size_fits_the_monitor() {
        let mut picker = Picker::default();
        assert_eq!(picker.open("", false, 2060), (894, 626));
        assert_eq!(picker.open("", false, 500), (894, 499));
        assert_eq!(picker.open("", false, 10), (894, 245));
    }

    #[test]
    fn selected_image_survives_changes_of_the_folder() {
        let mut picker = picker(9);
        picker.select_image(Some(Path::new("/5.png")));
        picker.update(Update::Images(vec!["/0.png".into(), "/5.png".into()]));
        assert_eq!(picker.selected(), Some(&"/5.png".into()));
        picker.update(Update::Images(Vec::new()));
        assert_eq!(picker.press(GridKey::Pick), None);
    }

    #[test]
    fn random_images_are_different() {
        let images: Vec<PathBuf> = vec!["/a".into(), "/b".into()];
        let current = Some(Path::new("/a"));
        assert_eq!(random(&images, current), Some("/b".into()));
        assert_eq!(random(&images[..1], current), None);
        assert!(random(&images, None).is_some());
    }
}
