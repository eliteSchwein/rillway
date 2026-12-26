//! Lets the user pick a wallpaper.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::SystemTime,
};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    WallpaperPicker, WallpaperTile,
    config::Colors,
    models,
    thumbnails::{SIZE as TILE, Update},
};

pub(crate) const WIDTH: u32 = 894;
const COLUMNS: usize = 4;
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
    Key(PickerKey),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PickerKey {
    /// Contains the number of images.
    Move(i32),
    MoveRows(i32),
    First,
    Last,
    Pick,
}

impl PickerKey {
    pub(crate) fn read(symbol: Keysym) -> Option<Self> {
        Some(match symbol {
            Keysym::Left | Keysym::KP_Left => Self::Move(-1),
            Keysym::Right | Keysym::KP_Right => Self::Move(1),
            Keysym::Up | Keysym::KP_Up => Self::MoveRows(-1),
            Keysym::Down | Keysym::KP_Down => Self::MoveRows(1),
            Keysym::Page_Up | Keysym::KP_Page_Up => Self::MoveRows(-3),
            Keysym::Page_Down | Keysym::KP_Page_Down => Self::MoveRows(3),
            Keysym::Home | Keysym::KP_Home => Self::First,
            Keysym::End | Keysym::KP_End => Self::Last,
            Keysym::Return | Keysym::KP_Enter => Self::Pick,
            _ => return None,
        })
    }
}

#[derive(Default)]
pub(crate) struct Picker {
    images: Vec<PathBuf>,
    thumbnails: HashMap<PathBuf, Image>,
    selected: usize,
    first_row: usize,
    visible_rows: usize,
    /// The name of the monitor on which the picker is open.
    monitor: String,
    is_restricted: bool,
}

impl Picker {
    /// Returns the size that fits into the given height.
    pub(crate) fn open(&mut self, monitor: &str, is_restricted: bool, height: u32) -> (u32, u32) {
        let rows = (height.saturating_sub(FRAME_HEIGHT) / ROW_HEIGHT).clamp(1, MAX_ROWS);
        self.visible_rows = rows as usize;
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
                let selected = self.images.get(self.selected).cloned();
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

    /// Selects the given image, or the first one if it is not there.
    pub(crate) fn select_image(&mut self, image: Option<&Path>) {
        let position = |image| self.images.iter().position(|path| path == image);
        self.select(image.and_then(position).unwrap_or(0));
    }

    fn select(&mut self, index: usize) {
        self.selected = index.min(self.images.len().saturating_sub(1));
        let row = self.selected / COLUMNS;
        let last_first = (row + 1).saturating_sub(self.visible_rows);
        self.first_row = self.first_row.clamp(last_first, row);
    }

    pub(crate) fn scroll(&mut self, rows: i32) {
        let hidden = self
            .images
            .len()
            .div_ceil(COLUMNS)
            .saturating_sub(self.visible_rows);
        self.first_row = add(self.first_row, rows).min(hidden);
    }

    pub(crate) fn point_at(&mut self, tile: usize) {
        let index = self.first_row * COLUMNS + tile;
        if index < self.images.len() {
            self.selected = index;
        }
    }

    /// Returns the image if one was picked.
    pub(crate) fn press(&mut self, key: PickerKey) -> Option<PathBuf> {
        match key {
            PickerKey::Move(images) => self.select(add(self.selected, images)),
            PickerKey::MoveRows(rows) => {
                let index = add(self.selected, rows * COLUMNS as i32);
                // Stays in its column at the top, and reaches the last image at the bottom.
                if rows > 0 || self.selected >= COLUMNS {
                    self.select(index);
                }
            }
            PickerKey::First => self.select(0),
            PickerKey::Last => self.select(usize::MAX),
            PickerKey::Pick => return self.images.get(self.selected).cloned(),
        }
        None
    }

    pub(crate) fn show(&self, window: &WallpaperPicker, current: Option<&Path>, colors: Colors) {
        let start = self.first_row * COLUMNS;
        let tiles = self
            .images
            .iter()
            .enumerate()
            .skip(start)
            .take(self.visible_rows * COLUMNS)
            .map(|(index, path)| {
                let thumbnail = self.thumbnails.get(path);
                WallpaperTile {
                    name: name(path).into(),
                    has_picture: thumbnail.is_some(),
                    picture: thumbnail.cloned().unwrap_or_default(),
                    selected: index == self.selected,
                    active: current == Some(path),
                }
            })
            .collect();
        window.set_tiles(models::update(window.get_tiles(), tiles));
        let selected = self.images.get(self.selected);
        window.set_selected_name(selected.map(|path| name(path)).unwrap_or_default().into());
        window.set_position(match self.images.len() {
            0 => "NO IMAGES".into(),
            count => format!("{} / {count}", self.selected + 1).into(),
        });
        window.set_monitor(self.monitor.as_str().into());
        window.set_restricted(self.is_restricted);
        window.set_wallpaper_colors(colors == Colors::Wallpaper);
        window.set_first_row(self.first_row as i32);
        window.set_visible_rows(self.visible_rows as i32);
        window.set_all_rows(self.images.len().div_ceil(COLUMNS) as i32);
    }
}

fn name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn add(value: usize, change: i32) -> usize {
    let amount = change.unsigned_abs() as usize;
    if change < 0 {
        value.saturating_sub(amount)
    } else {
        value.saturating_add(amount)
    }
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
    fn selection_moves_and_stays_visible() {
        let mut picker = picker(19);
        assert_eq!(picker.visible_rows, 3);
        assert_eq!(picker.press(PickerKey::MoveRows(-1)), None);
        assert_eq!(picker.selected, 0);
        picker.press(PickerKey::MoveRows(3));
        assert_eq!((picker.selected, picker.first_row), (12, 1));
        picker.press(PickerKey::MoveRows(3));
        // There is nothing further down.
        assert_eq!((picker.selected, picker.first_row), (18, 2));
        picker.press(PickerKey::First);
        assert_eq!((picker.selected, picker.first_row), (0, 0));
        picker.scroll(9);
        assert_eq!(picker.first_row, 2);
        picker.point_at(11);
        // The last row is not full.
        assert_eq!(picker.selected, 0);
        picker.point_at(1);
        assert_eq!(picker.press(PickerKey::Pick), Some("/9.png".into()));
    }

    #[test]
    fn selected_image_survives_changes_of_the_folder() {
        let mut picker = picker(9);
        picker.select_image(Some(Path::new("/5.png")));
        picker.update(Update::Images(vec!["/0.png".into(), "/5.png".into()]));
        assert_eq!(picker.selected, 1);
        picker.update(Update::Images(Vec::new()));
        assert_eq!(picker.press(PickerKey::Pick), None);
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
