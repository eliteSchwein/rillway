//! Shows the focused window in a bar.

use std::time::Duration;

use slint::{ComponentHandle, Image, Timer, TimerMode};

use crate::{TopBar, hyprland::FocusedWindow, icons, tray::Icon, tray_ui::ICON_SIZE};

/// Longer than the fade-out in `top-bar.slint`, so that nothing is left of the previous
/// application when the next one takes its place.
const FADE_OUT: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(crate) struct FocusView {
    /// The class and icon scale of the application that is shown or about to be.
    app: Option<(String, u32)>,
    icon: Image,
    /// Runs while the previous application fades out.
    switch: Timer,
}

impl FocusView {
    pub(crate) fn show(&mut self, bar: &TopBar, window: Option<FocusedWindow>, scale: u32) {
        let Some(window) = window else {
            if self.switch.running() {
                // The bar still has the contents of the previous application.
                self.switch.stop();
                self.app = None;
            }
            // Keeps the contents, which are still visible while they fade out.
            bar.set_window_switching(false);
            bar.set_window_focused(false);
            return;
        };

        let is_other_app = self
            .app
            .as_ref()
            .is_some_and(|(class, _)| class != window.class);
        let app = (window.class.to_owned(), scale);
        if self.app.as_ref() != Some(&app) {
            self.icon = window
                .icon
                .and_then(|path| icons::load(&Icon::File(path.to_owned()), ICON_SIZE * scale))
                .unwrap_or_default();
            self.app = Some(app);
        }

        let (name, icon) = (window.name.into(), self.icon.clone());
        let update = {
            let bar = bar.as_weak();
            move || {
                if let Some(bar) = bar.upgrade() {
                    bar.set_focused_window(name);
                    bar.set_focused_icon(icon);
                    bar.set_window_switching(false);
                }
            }
        };
        if self.switch.running() || (is_other_app && bar.get_window_focused()) {
            bar.set_window_switching(true);
            let mut update = Some(update);
            self.switch.start(TimerMode::SingleShot, FADE_OUT, move || {
                if let Some(update) = update.take() {
                    update();
                }
            });
        } else {
            update();
        }
        bar.set_window_focused(true);
    }
}
