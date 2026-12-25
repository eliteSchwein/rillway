//! Shows which applications are recording and which updates are available.

use std::sync::mpsc::Sender;

use crate::{
    ActivityKind, ActivityRow, ActivityWindow, TopBar, UpdateRow,
    activity::{Kind, Usage},
    models,
    updates::{Package, Updates},
};

/// Has room for a long list. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (460, 640);

#[derive(Default)]
pub(crate) struct ActivityView {
    pub(crate) usages: Vec<Usage>,
    /// `None` on systems where it is unknown.
    pub(crate) updates: Option<Updates>,
}

pub(crate) fn connect(window: &ActivityWindow, requests: &Sender<()>) {
    let requests = requests.clone();
    window.on_check(move || {
        if requests.send(()).is_err() {
            eprintln!("rillway: the search for updates has stopped");
        }
    });
}

impl ActivityView {
    pub(crate) fn show_on_bar(&self, bar: &TopBar) {
        let uses = |kind| self.usages.iter().any(|usage| usage.kind == kind);
        bar.set_microphone_used(uses(Kind::Microphone));
        bar.set_camera_used(uses(Kind::Camera));
        bar.set_screen_used(uses(Kind::Screen));
        bar.set_update_count(self.updates.as_ref().map_or(0, Updates::count) as i32);
    }

    pub(crate) fn show(&self, window: &ActivityWindow) {
        let usages = self
            .usages
            .iter()
            .map(|usage| {
                let (kind, label) = match usage.kind {
                    Kind::Microphone => (ActivityKind::Microphone, "MICROPHONE"),
                    Kind::Camera => (ActivityKind::Camera, "CAMERA"),
                    Kind::Screen => (ActivityKind::Screen, "SCREEN SHARING"),
                };
                ActivityRow {
                    kind,
                    name: usage.application.to_uppercase().into(),
                    detail: match usage.device.as_str() {
                        "" => label.into(),
                        device => format!("{label}  /  {device}").into(),
                    },
                }
            })
            .collect();
        window.set_usages(models::update(window.get_usages(), usages));

        window.set_has_updates(self.updates.is_some());
        let Some(updates) = &self.updates else {
            return;
        };
        let row = |package: &Package, is_aur| UpdateRow {
            name: package.name.as_str().into(),
            installed: package.installed.as_str().into(),
            available: package.available.as_str().into(),
            is_aur,
        };
        let official = updates.official.iter().map(|package| row(package, false));
        let aur = updates.aur.iter().map(|package| row(package, true));
        window.set_updates(models::update(
            window.get_updates(),
            official.chain(aur).collect(),
        ));
        window.set_checking(updates.is_checking);
        window.set_problem(updates.problem.unwrap_or_default().into());
        window.set_checked(updates.checked.map_or_else(Default::default, |time| {
            time.format("%H:%M").to_string().into()
        }));
    }
}
