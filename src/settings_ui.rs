//! Shows the settings and turns clicks into changes of them.

use std::{collections::HashMap, path::Path};

use slint::{Color, ModelRc};
use toml_edit::{Array, Item, value};

use crate::{
    SchemeTile, SettingsPage, SettingsWindow, TemplateRow,
    config::{self, Colors, Config, Mode, Settings, Transition},
    launcher::Key,
    models,
    palette::Rgb,
    theme::{self, Preview, TEMPLATES},
};

/// The size at first, if the monitor is large enough.
pub(crate) const SIZE: (u32, u32) = (1040, 640);
/// Below it, the settings would no longer fit next to their names.
pub(crate) const MIN_SIZE: (u32, u32) = (580, 380);
struct Page {
    title: &'static str,
    details: &'static str,
    /// What the search finds, besides the title.
    settings: &'static [&'static str],
}

/// In the order of their contents in `settings.slint`.
const PAGES: [Page; 5] = [
    Page {
        title: "Wallpaper",
        details: "Image, folder, animation",
        settings: &["Image", "Folder", "Glitch animation", "Length", "Random"],
    },
    Page {
        title: "Colors",
        details: "Dark mode, scheme, contrast",
        settings: &[
            "Bar colors",
            "Dark mode",
            "Light mode",
            "Contrast",
            "Scheme",
        ],
    },
    Page {
        title: "Apps",
        details: "Which ones matugen colors",
        settings: &[
            "Matugen",
            "GTK",
            "Hyprland",
            "Qt",
            "KDE",
            "Kitty",
            "Vencord",
            "Dgop",
            "My templates",
        ],
    },
    Page {
        title: "Notifications",
        details: "Do not disturb",
        settings: &["Do not disturb"],
    },
    Page {
        title: "Config",
        details: "Files, reset, version",
        settings: &["deploy.cfg", "user.cfg", "Reset", "Version"],
    },
];

impl Page {
    /// Which settings contain the text, or `None` if there is nothing. It has to be in lower case.
    fn find(&self, text: &str) -> Option<String> {
        let contains = |name: &str| name.to_lowercase().contains(text);
        let found: Vec<&str> = self
            .settings
            .iter()
            .copied()
            .filter(|name| contains(name))
            .collect();
        if text.is_empty() || (found.is_empty() && contains(self.title)) {
            Some(self.details.into())
        } else {
            (!found.is_empty()).then(|| found.join(", "))
        }
    }
}

/// The shortest transition and the range above it, in milliseconds.
const DURATIONS: (f32, f32) = (200.0, 2800.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SettingsEvent {
    Matugen(bool),
    Light(bool),
    WallpaperColors(bool),
    /// The sliders, from 0 to 1.
    Contrast(f32),
    Duration(f32),
    /// Contain the position in the list.
    Scheme(usize),
    Template(usize),
    Glitch(bool),
    DoNotDisturb(bool),
    EditFolder,
    /// Contains the position among all pages.
    Page(usize),
    /// Returns to `deploy.cfg`.
    Reset,
}

/// Settings to write. `None` removes them from `user.cfg`.
pub(crate) type Changes = Vec<(&'static [&'static str], Option<Item>)>;

#[derive(Default)]
pub(crate) struct SettingsView {
    page: usize,
    query: String,
    /// The folder while it is being edited.
    draft: Option<String>,
    is_draft_wrong: bool,
    previews: HashMap<&'static str, Preview>,
    /// Why the colors could not be changed.
    problem: String,
}

impl SettingsView {
    /// Ends the editing of the folder.
    pub(crate) fn cancel(&mut self) {
        self.draft = None;
        self.is_draft_wrong = false;
    }

    /// Returns whether there was a search to end.
    pub(crate) fn end_search(&mut self) -> bool {
        let was_searching = !self.query.is_empty();
        self.query.clear();
        was_searching
    }

    /// The pages that match the search, with what was found.
    fn matches(&self) -> Vec<(usize, String)> {
        let text = self.query.trim().to_lowercase();
        PAGES
            .iter()
            .enumerate()
            .filter_map(|(index, page)| Some((index, page.find(&text)?)))
            .collect()
    }

    /// Changes the search, or moves through its results.
    pub(crate) fn search(&mut self, key: &Key) {
        let query = self.query.clone();
        match key {
            Key::Launch => self.query.clear(),
            // Shortcuts would otherwise begin with a space.
            Key::Text(text) if self.query.is_empty() && text.trim().is_empty() => {}
            _ => key.edit(&mut self.query),
        }
        let matches = self.matches();
        let current = matches.iter().position(|(page, _)| *page == self.page);
        let last = matches.len().saturating_sub(1);
        let index = match key {
            Key::Move(rows) => current.unwrap_or(0).saturating_add_signed(*rows).min(last),
            Key::First => 0,
            Key::Last => last,
            _ if self.query != query && !self.query.is_empty() => 0,
            _ => return,
        };
        if let Some((page, _)) = matches.get(index) {
            self.page = *page;
        }
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.draft.is_some()
    }

    pub(crate) fn update_preview(&mut self, scheme: &'static str, preview: Preview) {
        self.previews.insert(scheme, preview);
    }

    pub(crate) fn set_problem(&mut self, problem: String) {
        self.problem = problem;
    }

    /// Edits the folder, and returns the change once it is confirmed.
    pub(crate) fn press(&mut self, key: &Key) -> Changes {
        let Some(draft) = &mut self.draft else {
            return Vec::new();
        };
        self.is_draft_wrong = false;
        if *key != Key::Launch {
            key.edit(draft);
            return Vec::new();
        }
        let folder = draft.trim().to_owned();
        if !config::expand(&folder).is_dir() {
            self.is_draft_wrong = true;
            return Vec::new();
        }
        self.cancel();
        vec![(&["wallpaper", "folder"], Some(value(folder)))]
    }

    pub(crate) fn handle(&mut self, event: SettingsEvent, settings: &Settings) -> Changes {
        // A click elsewhere ends it without a change.
        self.cancel();
        let (keys, value): (&'static [&'static str], Item) = match event {
            SettingsEvent::Matugen(is_on) => (&["theme", "matugen"], value(is_on)),
            SettingsEvent::Light(is_light) => {
                let mode = if is_light { Mode::Light } else { Mode::Dark };
                (&["theme", "mode"], value(mode.name()))
            }
            SettingsEvent::WallpaperColors(is_on) => {
                let colors = if is_on {
                    Colors::Wallpaper
                } else {
                    Colors::Cyberpunk
                };
                (&["theme", "colors"], value(colors.name()))
            }
            SettingsEvent::Contrast(position) => {
                // Steps of a tenth, written without the errors of binary fractions.
                let tenths = (f64::from(position) * 20.0).round() - 10.0;
                (&["theme", "contrast"], value(tenths / 10.0))
            }
            SettingsEvent::Duration(position) => {
                let duration = DURATIONS.0 + DURATIONS.1 * position;
                let rounded = (duration / 100.0).round() as i64 * 100;
                (&["wallpaper", "duration"], value(rounded))
            }
            SettingsEvent::Scheme(index) => {
                let Some(scheme) = theme::SCHEMES.get(index) else {
                    return Vec::new();
                };
                (&["theme", "scheme"], value(*scheme))
            }
            SettingsEvent::Template(index) => match TEMPLATES.get(index) {
                Some(template) => (
                    &["theme", "templates"],
                    value(toggle(&settings.theme.templates, template.name)),
                ),
                // Follows the ones of Rillway.
                None => (
                    &["theme", "user-templates"],
                    value(!settings.theme.user_templates),
                ),
            },
            SettingsEvent::Glitch(is_on) => {
                let transition = if is_on {
                    Transition::Glitch
                } else {
                    Transition::None
                };
                (&["wallpaper", "transition"], value(transition.name()))
            }
            SettingsEvent::DoNotDisturb(is_on) => {
                (&["notifications", "do-not-disturb"], value(is_on))
            }
            SettingsEvent::EditFolder => {
                self.draft = Some(settings.wallpaper.folder.clone());
                return Vec::new();
            }
            SettingsEvent::Page(page) => {
                if page < PAGES.len() {
                    self.page = page;
                }
                return Vec::new();
            }
            SettingsEvent::Reset => {
                // The wallpaper itself stays, because it is not changed here.
                return vec![
                    (&["theme"], None),
                    (&["notifications"], None),
                    (&["wallpaper", "folder"], None),
                    (&["wallpaper", "transition"], None),
                    (&["wallpaper", "duration"], None),
                ];
            }
        };
        vec![(keys, Some(value))]
    }

    pub(crate) fn show(&self, window: &SettingsWindow, config: &Config) {
        let settings = config.settings();
        let pages = self
            .matches()
            .into_iter()
            .map(|(index, details)| SettingsPage {
                index: index as i32,
                title: PAGES[index].title.into(),
                details: details.into(),
                active: index == self.page,
            })
            .collect();
        window.set_pages(models::update(window.get_pages(), pages));
        window.set_page(self.page as i32);
        window.set_page_title(PAGES[self.page].title.into());
        window.set_query(self.query.as_str().into());

        let theme = &settings.theme;
        window.set_matugen(theme.matugen);
        window.set_light(theme.mode == Mode::Light);
        window.set_wallpaper_colors(theme.colors == Colors::Wallpaper);
        window.set_contrast(((theme.contrast as f32 + 1.0) / 2.0).clamp(0.0, 1.0));
        window.set_contrast_text(contrast_text(theme.contrast).into());
        window.set_problem(self.problem.as_str().into());

        let schemes = theme::SCHEMES
            .iter()
            .map(|scheme| SchemeTile {
                name: scheme
                    .trim_start_matches("scheme-")
                    .replace('-', " ")
                    .to_uppercase()
                    .into(),
                active: theme.scheme == *scheme,
                colors: self
                    .previews
                    .get(scheme)
                    .map_or_else(ModelRc::default, |preview| {
                        let colors: Vec<Color> = preview.iter().copied().map(color).collect();
                        ModelRc::from(colors.as_slice())
                    }),
            })
            .collect::<Vec<_>>();
        window.set_schemes(ModelRc::from(schemes.as_slice()));

        let mut rows: Vec<TemplateRow> = TEMPLATES
            .iter()
            .map(|template| TemplateRow {
                name: template.title.into(),
                active: theme.templates.iter().any(|name| name == template.name),
                available: template.is_available(),
            })
            .collect();
        rows.push(TemplateRow {
            name: "My templates".into(),
            active: theme.user_templates,
            available: theme::has_user_templates(),
        });
        window.set_templates(models::update(window.get_templates(), rows));

        let wallpaper = &settings.wallpaper;
        window.set_glitch(wallpaper.transition == Transition::Glitch);
        window.set_duration(
            ((wallpaper.duration as f32 - DURATIONS.0) / DURATIONS.1).clamp(0.0, 1.0),
        );
        window.set_duration_text(format!("{:.1} s", wallpaper.duration as f32 / 1000.0).into());
        let name = Path::new(&wallpaper.image).file_stem().unwrap_or_default();
        window.set_image_name(name.to_string_lossy().as_ref().into());
        window.set_editing(self.is_editing());
        window.set_folder_wrong(self.is_draft_wrong);
        window.set_folder(self.draft.as_ref().unwrap_or(&wallpaper.folder).into());
        let special = wallpaper
            .monitors
            .values()
            .filter(|image| !image.is_empty());
        window.set_special_monitors(special.count() as i32);
        window.set_do_not_disturb(settings.notifications.do_not_disturb);
        let ([deployed, changed], has_deployed) = config.paths();
        window.set_deployed_path(config::shorten(&deployed).into());
        window.set_has_deployed(has_deployed);
        window.set_changed_path(config::shorten(&changed).into());
        window.set_version(env!("CARGO_PKG_VERSION").into());
    }
}

/// Only a real change has a sign.
fn contrast_text(contrast: f64) -> String {
    if contrast.abs() < 0.05 {
        "0.0".into()
    } else {
        format!("{contrast:+.1}")
    }
}

fn color(rgb: Rgb) -> Color {
    let [r, g, b] = rgb.bytes();
    Color::from_rgb_u8(r, g, b)
}

/// Adds the name to the list or removes it.
fn toggle(names: &[String], name: &str) -> Array {
    let is_added = !names.iter().any(|known| known == name);
    names
        .iter()
        .map(String::as_str)
        .filter(|known| *known != name)
        .chain(is_added.then_some(name))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(event: SettingsEvent) -> (String, String) {
        let changes = SettingsView::default().handle(event, &Settings::default());
        assert_eq!(changes.len(), 1);
        let (keys, value) = &changes[0];
        let value = value.as_ref().map(ToString::to_string);
        (keys.join("."), value.unwrap_or_default().trim().to_owned())
    }

    #[test]
    fn clicks_become_settings() {
        for (event, key, value) in [
            (SettingsEvent::Light(true), "theme.mode", "\"light\""),
            (SettingsEvent::Contrast(0.0), "theme.contrast", "-1.0"),
            (SettingsEvent::Contrast(0.66), "theme.contrast", "0.3"),
            (SettingsEvent::Duration(0.0), "wallpaper.duration", "200"),
            (SettingsEvent::Duration(1.0), "wallpaper.duration", "3000"),
            (
                SettingsEvent::Glitch(false),
                "wallpaper.transition",
                "\"none\"",
            ),
            (
                SettingsEvent::Template(TEMPLATES.len()),
                "theme.user-templates",
                "false",
            ),
        ] {
            assert_eq!(change(event), (key.into(), value.into()));
        }
        let mut view = SettingsView::default();
        let unknown = SettingsEvent::Scheme(theme::SCHEMES.len());
        assert!(view.handle(unknown, &Settings::default()).is_empty());
    }

    #[test]
    fn neutral_contrast_has_no_sign() {
        assert_eq!(contrast_text(-0.0), "0.0");
        assert_eq!(contrast_text(0.3), "+0.3");
        assert_eq!(contrast_text(-1.0), "-1.0");
    }

    #[test]
    fn search_finds_settings_and_moves_through_them() {
        let mut view = SettingsView::default();
        let pages = |view: &SettingsView| -> Vec<usize> {
            view.matches().iter().map(|(page, _)| *page).collect()
        };
        assert_eq!(pages(&view), [0, 1, 2, 3, 4]);
        view.search(&Key::Text(" ".into()));
        assert!(!view.end_search());
        view.search(&Key::Text("MODE".into()));
        assert_eq!(view.matches(), [(1, "Dark mode, Light mode".into())]);
        assert_eq!(view.page, 1);
        view.search(&Key::Text("x".into()));
        assert!(pages(&view).is_empty());
        // The page stays if there is nothing.
        assert_eq!(view.page, 1);
        view.search(&Key::Move(1));
        assert_eq!(view.page, 1);
        assert!(view.end_search());
        view.search(&Key::Move(1));
        assert_eq!(view.page, 2);
        view.search(&Key::Last);
        view.search(&Key::Move(1));
        assert_eq!(view.page, 4);
        // The search ends, but not the page that was found.
        view.search(&Key::Text("wall".into()));
        view.search(&Key::Launch);
        assert_eq!((view.page, view.query.as_str()), (0, ""));
    }

    #[test]
    fn templates_can_be_removed_and_added() {
        let names = ["gtk".to_owned(), "kitty".to_owned()];
        assert_eq!(toggle(&names, "gtk").to_string(), "[\"kitty\"]");
        assert_eq!(
            toggle(&names[..1], "kitty").to_string(),
            "[\"gtk\", \"kitty\"]"
        );
    }

    #[test]
    fn folder_has_to_exist() {
        let mut view = SettingsView::default();
        let settings = Settings::default();
        assert!(view.handle(SettingsEvent::EditFolder, &settings).is_empty());
        view.press(&Key::DeleteAll);
        view.press(&Key::Text("/does/not/exist".into()));
        assert!(view.press(&Key::Launch).is_empty());
        assert!(view.is_editing() && view.is_draft_wrong);
        view.press(&Key::DeleteAll);
        view.press(&Key::Text("/tmp".into()));
        assert_eq!(view.press(&Key::Launch).len(), 1);
        assert!(!view.is_editing());
        // Anything else ends it.
        view.handle(SettingsEvent::EditFolder, &settings);
        view.handle(SettingsEvent::Matugen(false), &settings);
        assert!(!view.is_editing());
    }
}
