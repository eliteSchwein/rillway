//! Finds the icons of applications through their desktop entries.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use crate::icons::{IconFinder, data_directories};

pub(crate) struct AppIcons {
    icons: IconFinder,
    directories: Vec<PathBuf>,
    /// The answers for the classes of all open windows.
    known: HashMap<String, Option<PathBuf>>,
}

impl AppIcons {
    pub(crate) fn new() -> Self {
        Self {
            icons: IconFinder::new(),
            directories: data_directories()
                .into_iter()
                .map(|directory| directory.join("applications"))
                .collect(),
            known: HashMap::new(),
        }
    }

    /// `class` is the name that a window reports for its application.
    pub(crate) fn find(&mut self, class: &str) -> Option<PathBuf> {
        if let Some(icon) = self.known.get(class) {
            return icon.clone();
        }
        let icon = icon_name(&self.directories, class)
            .into_iter()
            // Steam names the icons of games after their number.
            .chain(
                class
                    .strip_prefix("steam_app_")
                    .map(|number| format!("steam_icon_{number}")),
            )
            .chain([class.to_owned(), class.to_lowercase()])
            .filter(|name| !name.is_empty())
            .find_map(|name| self.icons.find(&name, None));
        self.known.insert(class.to_owned(), icon.clone());
        icon
    }

    /// `name` is the name or the path of an icon.
    pub(crate) fn find_name(&self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        self.icons.find(name, None)
    }

    /// Forgets all other classes, so that an application that was installed or updated
    /// meanwhile gets its icon when it is opened again.
    pub(crate) fn retain(&mut self, is_open: impl Fn(&str) -> bool) {
        self.known.retain(|class, _| is_open(class));
    }
}

/// How well a desktop entry fits a window, best last.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
enum Match {
    /// `dolphin` for `org.kde.dolphin.desktop`.
    LastPart,
    FileName,
    /// The entry names the class itself.
    Class,
}

fn icon_name(directories: &[PathBuf], class: &str) -> Option<String> {
    let mut best: Option<(Match, String)> = None;
    for path in directories
        .iter()
        .flat_map(|directory| desktop_entries(directory))
    {
        let Ok(entry) = fs::read_to_string(&path) else {
            continue;
        };
        let (Some(icon), window_class) = parse_entry(&entry) else {
            continue;
        };
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let last_part = name.rsplit('.').next().unwrap_or_default();
        let quality = if window_class.is_some_and(|other| other.eq_ignore_ascii_case(class)) {
            Match::Class
        } else if name.eq_ignore_ascii_case(class) {
            Match::FileName
        } else if last_part.eq_ignore_ascii_case(class) {
            Match::LastPart
        } else {
            continue;
        };
        // Earlier directories take precedence.
        if best.as_ref().is_none_or(|(best, _)| quality > *best) {
            best = Some((quality, icon.to_owned()));
        }
    }
    best.map(|(_, icon)| icon)
}

/// Includes subdirectories, which some applications use for their entries.
pub(crate) fn desktop_entries(directory: &Path) -> Vec<PathBuf> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        // Does not follow links to directories, which could form a loop.
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            entries.extend(desktop_entries(&path));
        } else if path
            .extension()
            .is_some_and(|extension| extension == "desktop")
        {
            entries.push(path);
        }
    }
    entries.sort();
    entries
}

/// Returns the icon and the window class.
fn parse_entry(entry: &str) -> (Option<&str>, Option<&str>) {
    let (mut icon, mut class) = (None, None);
    let mut is_main_section = false;
    for line in entry.lines().map(str::trim) {
        if line.starts_with('[') {
            is_main_section = line == "[Desktop Entry]";
        } else if is_main_section && let Some((key, value)) = line.split_once('=') {
            let value = Some(value.trim()).filter(|value| !value.is_empty());
            match key.trim() {
                "Icon" => icon = value,
                "StartupWMClass" => class = value,
                _ => {}
            }
        }
    }
    (icon, class)
}

#[cfg(test)]
mod tests {
    use std::{env, io};

    use super::*;

    #[test]
    fn entries_are_matched_by_class_then_name() -> io::Result<()> {
        let root = env::temp_dir().join(format!("rillway-apps-{}", std::process::id()));
        let (user, system) = (root.join("user"), root.join("system"));
        fs::create_dir_all(user.join("nested"))?;
        fs::create_dir_all(&system)?;
        let write = |path: PathBuf, icon: &str, extra: &str| {
            fs::write(path, format!("[Desktop Entry]\nIcon={icon}\n{extra}"))
        };
        write(user.join("editor.desktop"), "user-editor", "")?;
        write(system.join("editor.desktop"), "system-editor", "")?;
        write(system.join("org.kde.files.desktop"), "files", "")?;
        write(
            user.join("nested/ide-1.desktop"),
            "ide",
            "StartupWMClass=Vendor-IDE\n[Desktop Action new]\nIcon=wrong\n",
        )?;
        write(system.join("vendor-ide.desktop"), "less-specific", "")?;

        let directories = [user, system, root.join("missing")];
        let find = |class| icon_name(&directories, class);
        assert_eq!(find("Editor").as_deref(), Some("user-editor"));
        assert_eq!(find("files").as_deref(), Some("files"));
        assert_eq!(find("vendor-ide").as_deref(), Some("ide"));
        assert_eq!(find("unknown"), None);
        assert_eq!(find(""), None);
        fs::remove_dir_all(root)
    }
}
