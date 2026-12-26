//! Fills whole screens with the measurements of the system window, a clock and what is playing.

use crate::{DashboardWindow, media::Media, status::Status};

/// The size that the contents are made for.
const DESIGN_SIZE: (f32, f32) = (1024.0, 600.0);

/// How much to enlarge the contents. Bigger screens get larger text, but also more room. On
/// smaller ones, everything shrinks until it fits.
pub(crate) fn zoom((width, height): (u32, u32)) -> f32 {
    let fit = (width as f32 / DESIGN_SIZE.0).min(height as f32 / DESIGN_SIZE.1);
    // A surface can be empty for a moment while its monitor changes.
    if fit < 1.0 { fit.max(0.1) } else { fit.sqrt() }
}

pub(crate) fn show_time(window: &DashboardWindow, status: &Status) {
    let time = |format| status.time().format(format).to_string().to_uppercase();
    window.set_hours(time("%H:%M").into());
    window.set_seconds(time("%S").into());
    window.set_weekday(time("%A").into());
    window.set_date(time("%d %b %Y").into());
}

pub(crate) fn show_media(window: &DashboardWindow, media: Option<&Media>) {
    window.set_has_media(media.is_some());
    if let Some(media) = media {
        window.set_media_playing(media.playing);
        window.set_media(describe(&media.title, &media.artist).into());
    }
}

fn describe(title: &str, artist: &str) -> String {
    match (title, artist) {
        (title, "") => title.into(),
        ("", artist) => artist.into(),
        (title, artist) => format!("{title}  /  {artist}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contents_fit_every_screen() {
        assert_eq!(zoom((1024, 600)), 1.0);
        assert_eq!(zoom((512, 600)), 0.5);
        assert!(zoom((0, 0)) > 0.0);
        for (width, height) in [(3840, 2160), (1080, 1920), (3440, 1440), (800, 480)] {
            let zoom = zoom((width, height));
            assert!(width as f32 / zoom >= DESIGN_SIZE.0 - 0.1);
            assert!(height as f32 / zoom >= DESIGN_SIZE.1 - 0.1);
        }
    }

    #[test]
    fn missing_artists_leave_no_separator() {
        assert_eq!(describe("Title", "Artist"), "Title  /  Artist");
        assert_eq!(describe("Title", ""), "Title");
        assert_eq!(describe("", "Artist"), "Artist");
    }
}
