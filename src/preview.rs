//! The contents of the window that lists what is open on a desktop.

use std::path::PathBuf;

use slint::ModelRc;

use crate::{DesktopPreview, PreviewRow, hyprland::State, icons, tray::Icon, tray_ui::ICON_SIZE};

pub(crate) const PREVIEW_WIDTH: u32 = 300;
const HEADER_HEIGHT: u32 = 30;
const ROW_HEIGHT: u32 = 28;
/// The space around the rows.
const MARGIN: u32 = 6;
const MAX_ROWS: usize = 8;

#[derive(Debug, PartialEq)]
pub(crate) struct PreviewView {
    title: String,
    windows: Vec<(String, Option<PathBuf>)>,
    /// How many windows do not fit.
    rest: usize,
}

impl PreviewView {
    /// Returns `None` for desktops that are visible anyway or have no windows.
    pub(crate) fn new(state: &State, workspace: i32) -> Option<Self> {
        if state.is_active(workspace) {
            return None;
        }
        let mut windows: Vec<_> = state
            .windows_on(workspace)
            .into_iter()
            .map(|window| (window.name.to_owned(), window.icon.map(Into::into)))
            .collect();
        if windows.is_empty() {
            return None;
        }
        let rest = match windows.len() {
            0..=MAX_ROWS => 0,
            // The last row is needed for the number.
            count => count - (MAX_ROWS - 1),
        };
        windows.truncate(windows.len() - rest);
        Some(Self {
            title: format!("DESKTOP {}", State::desktop_number(workspace)),
            windows,
            rest,
        })
    }

    pub(crate) fn height(&self) -> u32 {
        let rows = self.windows.len() + usize::from(self.rest > 0);
        HEADER_HEIGHT + rows as u32 * ROW_HEIGHT + 2 * MARGIN
    }

    pub(crate) fn show(&self, preview: &DesktopPreview, scale: u32) {
        let windows = self.windows.iter().map(|(name, icon)| PreviewRow {
            name: name.into(),
            icon: icon
                .as_ref()
                .and_then(|path| icons::load(&Icon::File(path.clone()), ICON_SIZE * scale))
                .unwrap_or_default(),
            is_rest: false,
        });
        let rest = (self.rest > 0).then(|| PreviewRow {
            name: format!("+{} more", self.rest).into(),
            is_rest: true,
            ..PreviewRow::default()
        });
        let rows: Vec<PreviewRow> = windows.chain(rest).collect();
        preview.set_header_height(HEADER_HEIGHT as f32);
        preview.set_row_height(ROW_HEIGHT as f32);
        preview.set_margin(MARGIN as f32);
        preview.set_desktop_title(self.title.as_str().into());
        preview.set_rows(ModelRc::from(rows.as_slice()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hyprland::tests::state;

    #[test]
    fn only_hidden_desktops_with_windows_have_a_preview() {
        let state = state();
        let view = PreviewView::new(&state, 12).unwrap();
        assert_eq!(view.title, "DESKTOP 2");
        assert_eq!((view.windows.len(), view.rest), (2, 0));
        assert_eq!(view.height(), 30 + 2 * 28 + 12);
        assert_eq!(PreviewView::new(&state, 13), None);
        assert_eq!(PreviewView::new(&state, 14), None);
    }
}
