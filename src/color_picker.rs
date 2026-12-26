//! Picks the color of a pixel from pictures of the monitors, which cover them meanwhile.

use std::{collections::HashMap, io, thread, time::Duration};

use slint::{Color, Image, Rgb8Pixel, SharedPixelBuffer};
use zbus::{Structure, Variant, block_on, connection::Builder};

use crate::{
    ColorPickerWindow, ColorSample,
    snapshot::{self, Pixels, Subject},
};

const PATIENCE: Duration = Duration::from_secs(2);
const NOTIFICATION_TIMEOUT: Duration = Duration::from_secs(2);
/// The side of the colored square in the notification.
const SWATCH: i32 = 32;

pub(crate) type Picture = SharedPixelBuffer<Rgb8Pixel>;
type Rgb = [u8; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ColorEvent {
    Start,
    Pick(Rgb),
    Cancel,
}

/// Takes pictures of monitors on its own thread. They are given with their names and heights,
/// and those that do not work are left out. Waits first, until other windows have disappeared.
pub(crate) fn take_pictures(
    monitors: Vec<(String, i32)>,
    delay: Duration,
    publish: impl FnOnce(Vec<(String, Picture)>) + Send + 'static,
) -> io::Result<()> {
    thread::Builder::new()
        .name("color picker".into())
        .spawn(move || {
            thread::sleep(delay);
            let (names, subjects): (Vec<String>, Vec<Subject>) = monitors
                .into_iter()
                .map(|(monitor, height)| (monitor.clone(), Subject::TopEdge { monitor, height }))
                .unzip();
            let pictures = snapshot::take(&subjects, PATIENCE).unwrap_or_else(|error| {
                eprintln!("rillway: could not take pictures for the color picker: {error}");
                Vec::new()
            });
            publish(
                names
                    .into_iter()
                    .zip(pictures)
                    .filter_map(|(name, pixels)| Some((name, without_alpha(&pixels?))))
                    .collect(),
            );
        })?;
    Ok(())
}

fn without_alpha(pixels: &Pixels) -> Picture {
    let mut picture = Picture::new(pixels.width, pixels.height);
    let sources = pixels.rgba.as_chunks::<4>().0;
    for (target, &[r, g, b, _]) in picture.make_mut_slice().iter_mut().zip(sources) {
        *target = Rgb8Pixel { r, g, b };
    }
    picture
}

pub(crate) fn connect(
    window: &ColorPickerWindow,
    picture: Picture,
    send: impl Fn(ColorEvent) + Clone + 'static,
) {
    window.set_picture(Image::from_rgb8(picture.clone()));
    window.on_picked({
        let (picture, send) = (picture.clone(), send.clone());
        move |x, y| {
            if let Some(color) = pixel(&picture, x, y) {
                send(ColorEvent::Pick(color));
            }
        }
    });
    window.on_sample(move |x, y| {
        let color = pixel(&picture, x, y).unwrap_or_default();
        let [r, g, b] = color;
        ColorSample {
            color: slint_color(color),
            hex: hex(color).into(),
            channels: format!("{r} {g} {b}").into(),
        }
    });
    window.on_canceled(move || send(ColorEvent::Cancel));
}

fn pixel(picture: &Picture, x: i32, y: i32) -> Option<Rgb> {
    let (x, y) = (u32::try_from(x).ok()?, u32::try_from(y).ok()?);
    if x >= picture.width() || y >= picture.height() {
        return None;
    }
    let index = y as usize * picture.width() as usize + x as usize;
    let Rgb8Pixel { r, g, b } = *picture.as_slice().get(index)?;
    Some([r, g, b])
}

pub(crate) fn hex([r, g, b]: Rgb) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

pub(crate) fn slint_color([r, g, b]: Rgb) -> Color {
    Color::from_rgb_u8(r, g, b)
}

/// Shows a notification with the color, on its own thread because the service can be slow.
pub(crate) fn announce(color: Rgb) {
    let result = thread::Builder::new()
        .name("color notification".into())
        .spawn(move || {
            if let Err(error) = notify(color) {
                eprintln!("rillway: could not announce the color: {error}");
            }
        });
    if let Err(error) = result {
        eprintln!("rillway: could not announce the color: {error}");
    }
}

fn notify(color: Rgb) -> zbus::Result<()> {
    // Width, height, bytes in a row, transparency, bits per channel, channels and the pixels.
    let swatch = color.repeat((SWATCH * SWATCH) as usize);
    let image = Structure::from((SWATCH, SWATCH, SWATCH * 3, false, 8_i32, 3_i32, swatch));
    let hints = HashMap::from([("image-data", Variant::from(image))]);
    let actions: [&str; 0] = [];
    let connection = Builder::session().method_timeout(NOTIFICATION_TIMEOUT);
    let connection = block_on(connection.build())?;
    block_on(connection.call_method(
        Some("org.freedesktop.Notifications"),
        "/org/freedesktop/Notifications",
        Some("org.freedesktop.Notifications"),
        "Notify",
        &(
            "Rillway",
            0_u32,
            "",
            hex(color),
            "Copied to the clipboard",
            &actions[..],
            hints,
            -1_i32,
        ),
    ))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_are_found_only_inside_the_picture() {
        let picture = without_alpha(&Pixels {
            width: 2,
            height: 2,
            rgba: (0..16).collect(),
        });
        assert_eq!(pixel(&picture, 0, 0), Some([0, 1, 2]));
        assert_eq!(pixel(&picture, 1, 1), Some([12, 13, 14]));
        for (x, y) in [(2, 0), (0, 2), (-1, 0), (0, -1)] {
            assert_eq!(pixel(&picture, x, y), None);
        }
    }

    #[test]
    fn colors_are_written_with_six_digits() {
        assert_eq!(hex([255, 10, 0]), "#FF0A00");
    }
}
