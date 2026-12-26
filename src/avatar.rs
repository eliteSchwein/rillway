//! The picture next to the name of the user on the lock screen.

use std::{
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
};

use image::{
    ImageReader, RgbaImage,
    imageops::{self, FilterType},
};
use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::{auth::User, config};

/// Twice as large as shown on a small screen.
const SIZE: u32 = 176;
/// The part of it that each cut corner takes away.
const CUT: f32 = 12.0 / 88.0;
/// The part of it that stays free on each side of a logo.
const MARGIN: f32 = 8.0 / 88.0;

#[derive(Clone, Debug)]
pub(crate) struct Avatar {
    pub(crate) pixels: SharedPixelBuffer<Rgba8Pixel>,
    /// Whether it is the one from the settings, instead of the one of the account.
    pub(crate) is_chosen: bool,
}

/// Loads the picture for each setting that is sent, and publishes it together with that. There
/// is none if the account has none, either.
pub(crate) fn start(
    user: User,
    publish: impl Fn(String, Option<Avatar>) -> bool + Send + 'static,
) -> io::Result<Sender<String>> {
    let (sender, requests) = mpsc::channel::<String>();
    thread::Builder::new()
        .name("avatar".into())
        .spawn(move || {
            for chosen in requests {
                let avatar = load(&chosen, &user);
                if !publish(chosen, avatar) {
                    return;
                }
            }
        })?;
    Ok(sender)
}

/// Prefers the chosen picture, which can be empty, over the one of the account.
pub(crate) fn load(chosen: &str, user: &User) -> Option<Avatar> {
    if !chosen.is_empty() {
        let path = config::expand(chosen);
        match read(&path) {
            Ok(picture) => {
                return Some(Avatar {
                    pixels: cut(&picture),
                    is_chosen: true,
                });
            }
            Err(error) => eprintln!("rillway: could not read {}: {error}", path.display()),
        }
    }
    let mut paths: Vec<PathBuf> = config::home()
        .map(|home| [home.join(".face"), home.join(".face.icon")])
        .into_iter()
        .flatten()
        .collect();
    paths.push(Path::new("/var/lib/AccountsService/icons").join(&user.name));
    let picture = paths.iter().find_map(|path| read(path).ok())?;
    Some(Avatar {
        pixels: cut(&picture),
        is_chosen: false,
    })
}

fn read(path: &Path) -> image::ImageResult<RgbaImage> {
    // The pictures of accounts have no extension.
    let reader = ImageReader::open(path)?.with_guessed_format()?;
    Ok(reader.decode()?.into_rgba8())
}

/// Returns the picture as a square without two of its corners. Only the middle of photos is
/// used, but all of a logo, which is what transparency tells apart.
fn cut(picture: &RgbaImage) -> SharedPixelBuffer<Rgba8Pixel> {
    let is_logo = picture.pixels().any(|pixel| pixel.0[3] < 255);
    let mut square = if is_logo { fit(picture) } else { fill(picture) };
    let cut = CUT * SIZE as f32;
    for (x, y, pixel) in square.enumerate_pixels_mut() {
        let sum = (x + y) as f32 + 1.0;
        let inside = (sum - cut).min(2.0 * SIZE as f32 - sum - cut);
        let coverage = (inside / 2.0 + 0.5).clamp(0.0, 1.0);
        pixel.0[3] = (f32::from(pixel.0[3]) * coverage) as u8;
    }
    SharedPixelBuffer::clone_from_slice(&square, SIZE, SIZE)
}

fn fill(picture: &RgbaImage) -> RgbaImage {
    let length = picture.width().min(picture.height());
    let (x, y) = (
        (picture.width() - length) / 2,
        (picture.height() - length) / 2,
    );
    let square = imageops::crop_imm(picture, x, y, length, length).to_image();
    imageops::resize(&square, SIZE, SIZE, FilterType::Triangle)
}

fn fit(picture: &RgbaImage) -> RgbaImage {
    let room = SIZE as f32 * (1.0 - 2.0 * MARGIN);
    let scale = room / picture.width().max(picture.height()) as f32;
    let scaled = |length: u32| ((length as f32 * scale).round() as u32).max(1);
    let (width, height) = (scaled(picture.width()), scaled(picture.height()));
    // Transparent pixels can have any color, which must not bleed into their neighbors.
    let mut picture = picture.clone();
    for pixel in picture.pixels_mut() {
        let alpha = u16::from(pixel.0[3]);
        for channel in &mut pixel.0[..3] {
            *channel = (u16::from(*channel) * alpha / 255) as u8;
        }
    }
    let mut small = imageops::resize(&picture, width, height, FilterType::Triangle);
    for pixel in small.pixels_mut() {
        let alpha = u16::from(pixel.0[3]).max(1);
        for channel in &mut pixel.0[..3] {
            *channel = (u16::from(*channel) * 255 / alpha).min(255) as u8;
        }
    }
    let mut square = RgbaImage::new(SIZE, SIZE);
    let (x, y) = ((SIZE - width) / 2, (SIZE - height) / 2);
    imageops::replace(&mut square, &small, x.into(), y.into());
    square
}

#[cfg(test)]
mod tests {
    use image::Rgba;

    use super::*;

    fn pixel(avatar: &SharedPixelBuffer<Rgba8Pixel>, x: u32, y: u32) -> [u8; 4] {
        let pixel = avatar.as_slice()[(y * SIZE + x) as usize];
        [pixel.r, pixel.g, pixel.b, pixel.a]
    }

    #[test]
    fn photos_fill_the_square_except_for_two_corners() {
        let photo = RgbaImage::from_pixel(60, 20, Rgba([10, 20, 30, 255]));
        let avatar = cut(&photo);
        assert_eq!((avatar.width(), avatar.height()), (SIZE, SIZE));
        let last = SIZE - 1;
        assert_eq!(pixel(&avatar, 0, 0)[3], 0);
        assert_eq!(pixel(&avatar, last, last)[3], 0);
        assert_eq!(pixel(&avatar, last, 0), [10, 20, 30, 255]);
        assert_eq!(pixel(&avatar, 0, last), [10, 20, 30, 255]);
    }

    #[test]
    fn logos_are_shown_as_a_whole() {
        // White, with a transparent green in one half of it.
        let logo = RgbaImage::from_fn(80, 20, |x, _| match x {
            0..40 => Rgba([255, 255, 255, 255]),
            _ => Rgba([0, 255, 0, 0]),
        });
        let avatar = cut(&logo);
        let middle = SIZE / 2;
        assert_eq!(pixel(&avatar, 4, middle)[3], 0, "the margin");
        assert_eq!(pixel(&avatar, 24, middle), [255; 4]);
        assert_eq!(pixel(&avatar, 24, middle / 2)[3], 0, "above it");
        assert_eq!(pixel(&avatar, SIZE - 24, middle)[3], 0);
        let edge = (0..SIZE).map(|x| pixel(&avatar, x, middle));
        for [r, g, b, a] in edge.filter(|pixel| pixel[3] > 20) {
            assert!(g.abs_diff(r) < 16 && g.abs_diff(b) < 16, "{r} {g} {b} {a}");
        }
    }

    #[test]
    fn the_chosen_picture_comes_first() -> Result<(), Box<dyn std::error::Error>> {
        let user = User {
            name: "nobody-with-this-name".into(),
            full_name: String::new(),
        };
        let path = std::env::temp_dir().join(format!("rillway-avatar-{}.png", std::process::id()));
        RgbaImage::from_pixel(4, 4, Rgba([1, 2, 3, 255])).save(&path)?;
        let chosen = load(&path.to_string_lossy(), &user);
        std::fs::remove_file(&path)?;
        let chosen = chosen.ok_or("it can be read")?;
        assert!(chosen.is_chosen);
        let middle = SIZE / 2;
        assert_eq!(pixel(&chosen.pixels, middle, middle), [1, 2, 3, 255]);
        // Now that it is gone, at most the one of the account is left.
        let other = load(&path.to_string_lossy(), &user);
        assert!(other.is_none_or(|avatar| !avatar.is_chosen));
        Ok(())
    }
}
