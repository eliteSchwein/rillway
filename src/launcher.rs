//! Finds, searches and starts applications.

use std::{
    collections::{HashMap, HashSet},
    env, fs, io,
    ops::Range,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Sender},
    thread,
};

use serde::Serialize;
use slint::Image;
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    AppLauncher, LauncherRow,
    apps::desktop_entries,
    icons::{self, IconFinder, data_directories},
    models,
    tray::Icon,
};

/// How large the window is, and how many rows fit into it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Layout {
    pub(crate) size: (u32, u32),
    rows: usize,
}

impl Layout {
    /// Below the bar.
    pub(crate) const FULL: Self = Self {
        size: (460, 502),
        rows: VISIBLE_ROWS,
    };
    /// Next to the pointer. Lower by the height of the missing rows in `launcher.slint`.
    pub(crate) const COMPACT: Self = Self {
        size: (420, 456),
        rows: 7,
    };
}

const VISIBLE_ROWS: usize = 8;
/// Matches the icon size in `launcher.slint`.
const ICON_SIZE: u32 = 28;
/// How to run a program in the first terminal that is installed.
const TERMINALS: [(&str, Option<&str>); 7] = [
    ("xdg-terminal-exec", None),
    ("kitty", None),
    ("foot", None),
    ("ghostty", Some("-e")),
    ("alacritty", Some("-e")),
    ("wezterm", Some("-e")),
    ("konsole", Some("-e")),
];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct App {
    /// The name of its desktop entry.
    pub(crate) id: String,
    pub(crate) name: String,
    /// What kind of application it is.
    pub(crate) detail: String,
    pub(crate) categories: Vec<String>,
    pub(crate) keywords: Vec<String>,
    pub(crate) icon: String,
    pub(crate) command: Vec<String>,
    pub(crate) directory: Option<PathBuf>,
    pub(crate) in_terminal: bool,
}

/// Everything that takes long to read.
pub(crate) struct Catalog {
    apps: Vec<App>,
    icons: IconFinder,
    launches: HashMap<String, u32>,
}

/// Reads the applications now and whenever the returned sender asks for it.
pub(crate) fn start(publish: impl Fn(Catalog) -> bool + Send + 'static) -> io::Result<Sender<()>> {
    let (sender, requests) = mpsc::channel();
    thread::Builder::new()
        .name("applications".into())
        .spawn(move || {
            loop {
                let catalog = Catalog {
                    apps: installed_apps(),
                    icons: IconFinder::new(),
                    launches: read_launches().unwrap_or_default(),
                };
                if !publish(catalog) || requests.recv().is_err() {
                    return;
                }
            }
        })?;
    Ok(sender)
}

pub(crate) fn installed_apps() -> Vec<App> {
    read_apps(&application_directories())
}

/// The one of the user comes first.
pub(crate) fn application_directories() -> Vec<PathBuf> {
    data_directories()
        .into_iter()
        .map(|directory| directory.join("applications"))
        .collect()
}

fn read_apps(directories: &[PathBuf]) -> Vec<App> {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|name| env::var(name).ok())
        .find(|locale| !locale.is_empty())
        .unwrap_or_default();
    let desktop = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let mut known = HashSet::new();
    let mut apps = Vec::new();
    for directory in directories {
        for path in desktop_entries(directory) {
            let id = path
                .strip_prefix(directory)
                .unwrap_or(&path)
                .with_extension("")
                .to_string_lossy()
                .replace('/', "-");
            // Earlier directories take precedence, also to hide an application.
            if known.insert(id.clone())
                && let Ok(entry) = fs::read_to_string(&path)
            {
                apps.extend(parse_app(id, &path, &entry, &locale, &desktop));
            }
        }
    }
    apps
}

/// Returns `None` for entries that should not be shown.
fn parse_app(id: String, path: &Path, entry: &str, locale: &str, desktop: &str) -> Option<App> {
    let mut values = HashMap::new();
    for line in entry
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
    {
        if let Some((key, value)) = line.split_once('=') {
            values.insert(key.trim(), value.trim());
        }
    }
    let is_true = |key| values.get(key) == Some(&"true");
    let lists_desktop = |key| {
        let names = values.get(key)?;
        Some(
            names
                .split(';')
                .any(|name| !name.is_empty() && desktop.split(':').any(|other| other == name)),
        )
    };
    if values
        .get("Type")
        .is_some_and(|kind| *kind != "Application")
        || is_true("NoDisplay")
        || is_true("Hidden")
        || lists_desktop("OnlyShowIn") == Some(false)
        || lists_desktop("NotShowIn") == Some(true)
        || values
            .get("TryExec")
            .is_some_and(|program| !program.is_empty() && !is_installed(program))
    {
        return None;
    }

    // From "de_AT.UTF-8@euro", first "de_AT" and then "de".
    let territory = locale.split(['.', '@']).next().unwrap_or_default();
    let language = territory.split('_').next().unwrap_or_default();
    let text = |key: &str| {
        [territory, language]
            .into_iter()
            .find_map(|locale| values.get(format!("{key}[{locale}]").as_str()))
            .or_else(|| values.get(key))
            .map(|text| unescape(text))
            .unwrap_or_default()
    };
    let name = text("Name");
    let icon = text("Icon");
    let command = expand(
        split_command(&unescape(values.get("Exec")?))?,
        &name,
        &icon,
        path,
    );
    if name.is_empty() || command.is_empty() {
        return None;
    }
    let detail = [text("GenericName"), text("Comment")]
        .into_iter()
        .find(|detail| !detail.is_empty() && *detail != name)
        .unwrap_or_default();
    Some(App {
        id,
        name,
        detail,
        categories: values
            .get("Categories")
            .map(|categories| categories.split(';').map(str::to_owned).collect())
            .unwrap_or_default(),
        keywords: text("Keywords")
            .split(';')
            .filter(|keyword| !keyword.is_empty())
            .map(str::to_lowercase)
            .collect(),
        icon,
        command,
        directory: values
            .get("Path")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        in_terminal: is_true("Terminal"),
    })
}

fn unescape(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            plain.push(character);
            continue;
        }
        match characters.next() {
            Some('s') => plain.push(' '),
            Some('n') => plain.push('\n'),
            Some('t') => plain.push('\t'),
            Some('r') => plain.push('\r'),
            Some('\\') => plain.push('\\'),
            // Belongs to the quoting of a command.
            Some(other) => plain.extend(['\\', other]),
            None => plain.push('\\'),
        }
    }
    plain
}

/// Returns `None` if a quote is not closed.
fn split_command(command: &str) -> Option<Vec<String>> {
    let mut arguments = Vec::new();
    let mut current: Option<String> = None;
    let mut is_quoted = false;
    let mut characters = command.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                is_quoted = !is_quoted;
                // Quotes can also surround an empty argument.
                current.get_or_insert_default();
            }
            '\\' => current.get_or_insert_default().push(characters.next()?),
            ' ' | '\t' | '\n' if !is_quoted => arguments.extend(current.take()),
            _ => current.get_or_insert_default().push(character),
        }
    }
    arguments.extend(current);
    (!is_quoted).then_some(arguments)
}

/// Replaces the field codes. Those for files are left out, because none are opened.
fn expand(arguments: Vec<String>, name: &str, icon: &str, entry: &Path) -> Vec<String> {
    let mut expanded = Vec::new();
    for argument in arguments {
        if argument == "%i" {
            if !icon.is_empty() {
                expanded.extend(["--icon".to_owned(), icon.to_owned()]);
            }
            continue;
        }
        let mut result = String::new();
        let mut has_code = false;
        let mut characters = argument.chars();
        while let Some(character) = characters.next() {
            if character != '%' {
                result.push(character);
                continue;
            }
            has_code = true;
            match characters.next() {
                Some('%') => result.push('%'),
                Some('c') => result.push_str(name),
                Some('k') => result.push_str(&entry.to_string_lossy()),
                _ => {}
            }
        }
        if !(has_code && result.is_empty()) {
            expanded.push(result);
        }
    }
    expanded
}

fn is_installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|path| path.join(program).is_file()))
}

/// How well an application fits, best first. Returns `None` unless every word is found.
fn rank(app: &App, query: &str) -> Option<u32> {
    let name = app.name.to_lowercase();
    let detail = app.detail.to_lowercase();
    let program = app
        .command
        .first()
        .and_then(|program| program.rsplit('/').next())
        .unwrap_or_default()
        .to_lowercase();
    let starts_word = |text: &str, word: &str| {
        text.split(|character: char| !character.is_alphanumeric())
            .any(|start| start.starts_with(word))
    };
    query.split_whitespace().try_fold(0, |sum, word| {
        let rank = if name.starts_with(word) {
            0
        } else if starts_word(&name, word) {
            1
        } else if name.contains(word) {
            2
        } else if program.starts_with(word)
            || starts_word(&detail, word)
            || app.keywords.iter().any(|other| starts_word(other, word))
        {
            3
        } else if is_abbreviation(&name, word) {
            4
        } else {
            return None;
        };
        Some(sum + rank)
    })
}

/// Whether all letters occur in this order from the start, such as "ffx" in "firefox".
fn is_abbreviation(text: &str, letters: &str) -> bool {
    let mut characters = text.chars();
    letters.chars().count() > 1
        && text.chars().next() == letters.chars().next()
        && letters
            .chars()
            .all(|letter| characters.any(|character| character == letter))
}

/// What a key does in the launcher.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Key {
    Text(String),
    DeleteCharacter,
    DeleteWord,
    DeleteAll,
    /// Moves the selection by this many rows.
    Move(isize),
    First,
    Last,
    Launch,
}

impl Key {
    /// Changes a text whose end is the cursor. Other keys do nothing.
    pub(crate) fn edit(&self, edited: &mut String) {
        match self {
            Self::Text(text) => edited.push_str(text),
            Self::DeleteCharacter => {
                edited.pop();
            }
            Self::DeleteWord => {
                let end = edited
                    .trim_end()
                    .rfind(char::is_whitespace)
                    .map_or(0, |space| space + 1);
                edited.truncate(end);
            }
            Self::DeleteAll => edited.clear(),
            Self::Move(_) | Self::First | Self::Last | Self::Launch => {}
        }
    }

    pub(crate) fn read(symbol: Keysym, text: Option<&str>, ctrl: bool) -> Option<Self> {
        let page = VISIBLE_ROWS as isize;
        Some(match symbol {
            Keysym::Up | Keysym::KP_Up | Keysym::ISO_Left_Tab => Self::Move(-1),
            Keysym::Down | Keysym::KP_Down | Keysym::Tab => Self::Move(1),
            Keysym::Page_Up | Keysym::KP_Page_Up => Self::Move(-page),
            Keysym::Page_Down | Keysym::KP_Page_Down => Self::Move(page),
            Keysym::Home | Keysym::KP_Home => Self::First,
            Keysym::End | Keysym::KP_End => Self::Last,
            Keysym::Return | Keysym::KP_Enter => Self::Launch,
            Keysym::BackSpace if ctrl => Self::DeleteWord,
            Keysym::BackSpace => Self::DeleteCharacter,
            Keysym::w if ctrl => Self::DeleteWord,
            Keysym::u if ctrl => Self::DeleteAll,
            _ if ctrl => return None,
            _ => {
                let text: String = text?.chars().filter(|text| !text.is_control()).collect();
                if text.is_empty() {
                    return None;
                }
                Self::Text(text)
            }
        })
    }
}

#[derive(Default)]
pub(crate) struct Launcher {
    apps: Vec<App>,
    /// `None` until the applications were read.
    icons: Option<IconFinder>,
    /// By name and size. Loading them again on every key would be too slow.
    images: HashMap<(String, u32), Option<Image>>,
    launches: HashMap<String, u32>,
    query: String,
    /// The positions of the matching applications, best first.
    results: Vec<usize>,
    selection: Selection,
}

/// Which row of a list is selected, and which ones are visible.
pub(crate) struct Selection {
    count: usize,
    /// How many are visible at once.
    rows: usize,
    selected: usize,
    first_visible: usize,
}

impl Default for Selection {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Selection {
    pub(crate) fn new(count: usize) -> Self {
        Self::with_rows(count, VISIBLE_ROWS)
    }

    fn with_rows(count: usize, rows: usize) -> Self {
        Self {
            count,
            rows,
            selected: 0,
            first_visible: 0,
        }
    }

    pub(crate) fn position(&self) -> usize {
        self.selected
    }

    pub(crate) fn first_visible(&self) -> usize {
        self.first_visible
    }

    pub(crate) fn visible(&self) -> Range<usize> {
        self.first_visible..self.count.min(self.first_visible + self.rows)
    }

    pub(crate) fn select(&mut self, position: usize) {
        self.selected = position.min(self.count.saturating_sub(1));
        self.first_visible = self
            .first_visible
            .min(self.selected)
            .max((self.selected + 1).saturating_sub(self.rows));
    }

    /// Goes back to where it was, as far as the list still reaches.
    pub(crate) fn restore(&mut self, position: usize, first_visible: usize) {
        self.first_visible = first_visible.min(self.count.saturating_sub(self.rows));
        self.select(position);
    }

    /// Selects one of the visible rows.
    pub(crate) fn select_row(&mut self, row: usize) {
        self.select(self.first_visible + row);
    }

    /// Moves the list without the selection leaving the visible part.
    pub(crate) fn scroll(&mut self, rows: isize) {
        let last = self.count.saturating_sub(self.rows);
        self.first_visible = self.first_visible.saturating_add_signed(rows).min(last);
        self.selected = self
            .selected
            .clamp(self.first_visible, self.first_visible + self.rows - 1)
            .min(self.count.saturating_sub(1));
    }

    /// Other keys than those that move it do nothing.
    pub(crate) fn handle(&mut self, key: &Key) {
        match key {
            Key::Move(rows) => {
                // A page must not skip rows where fewer of them are visible.
                let page = self.rows as isize;
                let rows = (*rows).clamp(-page, page);
                self.select(self.selected.saturating_add_signed(rows));
            }
            Key::First => self.select(0),
            Key::Last => self.select(usize::MAX),
            Key::Text(_)
            | Key::DeleteCharacter
            | Key::DeleteWord
            | Key::DeleteAll
            | Key::Launch => {}
        }
    }

    pub(crate) fn show(&self, window: &AppLauncher) {
        window.set_visible_rows(i32::try_from(self.rows).unwrap_or(i32::MAX));
        window.set_found(i32::try_from(self.count).unwrap_or(i32::MAX));
        window.set_first_visible(i32::try_from(self.first_visible).unwrap_or(i32::MAX));
    }
}

impl Launcher {
    pub(crate) fn update(&mut self, catalog: Catalog) {
        // The best match stays selected, even if it is another one now.
        let selected = self
            .selected_app()
            .filter(|_| self.selection.position() > 0)
            .map(|app| app.id.clone());
        if self.apps != catalog.apps {
            // An updated application can have another icon.
            self.images.clear();
        }
        self.apps = catalog.apps;
        self.icons = Some(catalog.icons);
        self.launches = catalog.launches;
        self.search();
        let position = self
            .results
            .iter()
            .position(|&app| Some(&self.apps[app].id) == selected.as_ref());
        self.selection.select(position.unwrap_or(0));
    }

    /// Starts over in a window with this layout.
    pub(crate) fn open(&mut self, layout: Layout) {
        self.selection.rows = layout.rows;
        self.reset();
    }

    fn reset(&mut self) {
        self.query.clear();
        self.search();
    }

    fn search(&mut self) {
        let query = self.query.to_lowercase();
        let mut results: Vec<(u32, usize)> = self
            .apps
            .iter()
            .enumerate()
            .filter_map(|(index, app)| Some((rank(app, &query)?, index)))
            .collect();
        results.sort_by_cached_key(|&(rank, index)| {
            let app = &self.apps[index];
            let launches = self.launches.get(&app.id).copied().unwrap_or(0);
            (rank, u32::MAX - launches, app.name.to_lowercase())
        });
        self.results = results.into_iter().map(|(_, index)| index).collect();
        self.selection = Selection::with_rows(self.results.len(), self.selection.rows);
    }

    fn selected_app(&self) -> Option<&App> {
        self.apps.get(*self.results.get(self.selection.position())?)
    }

    /// Selects one of the visible rows.
    pub(crate) fn select_row(&mut self, row: usize) {
        self.selection.select_row(row);
    }

    pub(crate) fn scroll(&mut self, rows: isize) {
        self.selection.scroll(rows);
    }

    /// Returns whether the selected application should be started.
    pub(crate) fn handle(&mut self, key: Key) -> bool {
        match key {
            Key::Text(_) | Key::DeleteCharacter | Key::DeleteWord => {
                key.edit(&mut self.query);
                self.search();
            }
            Key::DeleteAll => self.reset(),
            Key::Move(_) | Key::First | Key::Last => self.selection.handle(&key),
            Key::Launch => return true,
        }
        false
    }

    /// Starts the selected application. Returns whether there is one.
    pub(crate) fn launch(&mut self) -> bool {
        let Some(app) = self.selected_app().cloned() else {
            return false;
        };
        *self.launches.entry(app.id.clone()).or_default() += 1;
        let launches = self.launches.clone();
        let result = thread::Builder::new()
            .name("application".into())
            .spawn(move || {
                if let Err(error) = write_launches(&launches) {
                    eprintln!("rillway: could not remember the started application: {error}");
                }
                if let Err(error) = run(&app) {
                    eprintln!("rillway: could not start {}: {error}", app.name);
                }
            });
        if let Err(error) = result {
            eprintln!("rillway: could not start an application: {error}");
        }
        true
    }

    /// `scale` is the one of the output that shows the window.
    pub(crate) fn show(&mut self, window: &AppLauncher, scale: u32) {
        let rows: Vec<LauncherRow> = self
            .selection
            .visible()
            .map(|position| {
                let app = &self.apps[self.results[position]];
                let icon = self
                    .images
                    .entry((app.icon.clone(), scale))
                    .or_insert_with(|| {
                        let path = self.icons.as_ref()?.find(&app.icon, None)?;
                        icons::load(&Icon::File(path), ICON_SIZE * scale)
                    })
                    .clone();
                LauncherRow {
                    name: app.name.as_str().into(),
                    detail: app.detail.as_str().into(),
                    has_icon: icon.is_some(),
                    icon: icon.unwrap_or_default(),
                    is_file: false,
                    selected: position == self.selection.position(),
                }
            })
            .collect();
        window.set_rows(models::update(window.get_rows(), rows));
        window.set_query(self.query.as_str().into());
        self.selection.show(window);
        window.set_loading(self.icons.is_none());
    }
}

/// Starts an application and waits until it ends, so that it does not remain as a zombie.
pub(crate) fn run(app: &App) -> io::Result<()> {
    let mut command = Vec::new();
    if app.in_terminal {
        let (terminal, option) = TERMINALS
            .into_iter()
            .find(|(terminal, _)| is_installed(terminal))
            .ok_or_else(|| io::Error::other("no terminal is installed"))?;
        command.extend([Some(terminal), option].into_iter().flatten());
    }
    command.extend(app.command.iter().map(String::as_str));
    if !command.first().is_some_and(|program| is_installed(program)) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the program is not installed",
        ));
    }
    let directory = app
        .directory
        .clone()
        .or_else(|| env::var_os("HOME").map(PathBuf::from))
        .filter(|directory| directory.is_dir());

    let prefix = scope("--slice=app.slice");
    let mut arguments = prefix.iter().chain(&command);
    let program = arguments
        .next()
        .ok_or_else(|| io::Error::other("the command is empty"))?;
    let mut process = Command::new(program);
    process
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Ctrl+C in Rillway's terminal must not reach it.
        .process_group(0);
    if let Some(directory) = directory {
        process.current_dir(directory);
    }
    process.spawn()?.wait().map(drop)
}

/// What to put in front of a command, so that it runs in its own scope. Then it keeps running
/// when Rillway is stopped as a service. Empty without systemd.
pub(crate) fn scope(slice: &'static str) -> Vec<&'static str> {
    if !is_installed("systemd-run") {
        return Vec::new();
    }
    vec![
        "systemd-run",
        "--user",
        "--scope",
        "--collect",
        "--quiet",
        slice,
        "--",
    ]
}

pub(crate) fn state_directory() -> Option<PathBuf> {
    let state = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("rillway"))
}

/// Counts how often each application was started.
fn launches_file() -> Option<PathBuf> {
    Some(state_directory()?.join("launches.json"))
}

fn read_launches() -> Option<HashMap<String, u32>> {
    serde_json::from_slice(&fs::read(launches_file()?).ok()?).ok()
}

fn write_launches(launches: &HashMap<String, u32>) -> io::Result<()> {
    let path = launches_file().ok_or_else(|| io::Error::other("there is no home directory"))?;
    replace_json(&path, launches)
}

pub(crate) fn replace_json(path: &Path, contents: &impl Serialize) -> io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    // Replaced at once, so that it is never incomplete.
    let new = path.with_extension("json.new");
    fs::write(&new, serde_json::to_vec(contents)?)?;
    fs::rename(new, path)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn app(name: &str, detail: &str, keywords: &[&str]) -> App {
        App {
            id: name.to_lowercase(),
            name: name.into(),
            detail: detail.into(),
            categories: Vec::new(),
            keywords: keywords.iter().map(ToString::to_string).collect(),
            icon: String::new(),
            command: vec![format!("/usr/bin/{}", name.to_lowercase())],
            directory: None,
            in_terminal: false,
        }
    }

    pub(crate) fn launcher(names: &[&str]) -> Launcher {
        let mut launcher = Launcher {
            apps: names.iter().map(|name| app(name, "", &[])).collect(),
            ..Launcher::default()
        };
        launcher.reset();
        launcher
    }

    fn names(launcher: &Launcher) -> Vec<&str> {
        launcher
            .results
            .iter()
            .map(|&index| launcher.apps[index].name.as_str())
            .collect()
    }

    fn parse(entry: &str) -> Option<App> {
        let entry = format!("[Desktop Entry]\n{entry}\n[Desktop Action x]\nName=Wrong\n");
        parse_app(
            "id".into(),
            Path::new("/a/id.desktop"),
            &entry,
            "de_AT.UTF-8",
            "Hyprland",
        )
    }

    #[test]
    fn entries_are_read_in_the_right_language() {
        let app = parse(
            "Type=Application\nName=Files\nName[de]=Dateien\nName[fr]=Fichiers\n\
             GenericName=File Manager\nKeywords=Folder;Disk;\nTerminal=true\nPath=/tmp\n\
             Exec=files --title %c %U",
        )
        .unwrap();
        assert_eq!(
            (app.name.as_str(), app.detail.as_str()),
            ("Dateien", "File Manager")
        );
        assert_eq!(app.keywords, ["folder", "disk"]);
        assert_eq!(app.command, ["files", "--title", "Dateien"]);
        assert!(app.in_terminal);
        assert_eq!(app.directory, Some("/tmp".into()));
    }

    #[test]
    fn hidden_entries_are_left_out() {
        assert!(parse("Name=A\nExec=a").is_some());
        for extra in [
            "NoDisplay=true",
            "Hidden=true",
            "Type=Link",
            "OnlyShowIn=GNOME;KDE;",
            "NotShowIn=Hyprland;",
            "TryExec=/does/not/exist",
        ] {
            assert_eq!(parse(&format!("Name=A\nExec=a\n{extra}")), None, "{extra}");
        }
        assert!(parse("Name=A\nExec=a\nOnlyShowIn=GNOME;Hyprland;").is_some());
        assert_eq!(parse("Name=A"), None);
        assert_eq!(parse("Name=A\nExec=\"a"), None);
        assert_eq!(parse("Name=A\nExec=%U"), None);
    }

    #[test]
    fn commands_are_split_without_a_shell() {
        let command = |exec: &str| {
            parse(&format!("Name=N\nIcon=i\nExec={exec}"))
                .unwrap()
                .command
        };
        assert_eq!(
            command(r#"sh -c "echo \\$HOME; ls" "" 100%% %i"#),
            ["sh", "-c", "echo $HOME; ls", "", "100%", "--icon", "i"]
        );
        assert_eq!(command("a --file=%f %k"), ["a", "--file=", "/a/id.desktop"]);
        assert_eq!(command(r"a\sb; rm"), ["a", "b;", "rm"]);
    }

    #[test]
    fn best_matches_come_first() {
        let mut launcher = Launcher {
            apps: vec![
                app("GNU Image Manipulation", "Image Editor", &["photo"]),
                app("Firefox", "Web Browser", &[]),
                app("Image Viewer", "", &[]),
                app("Chromium", "Web Browser", &["internet"]),
            ],
            ..Launcher::default()
        };
        let mut search = |query: &str| {
            launcher.reset();
            launcher.handle(Key::Text(query.into()));
            names(&launcher)
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        };
        assert_eq!(search("IMAGE"), ["Image Viewer", "GNU Image Manipulation"]);
        assert_eq!(search("web"), ["Chromium", "Firefox"]);
        assert_eq!(search("image man"), ["GNU Image Manipulation"]);
        assert_eq!(search("ffx"), ["Firefox"]);
        // In "Image Viewer", but not from its start.
        assert!(search("mvw").is_empty());
        assert_eq!(search("photo"), ["GNU Image Manipulation"]);
        assert!(search("nothing").is_empty());

        launcher.launches.insert("firefox".into(), 3);
        launcher.reset();
        assert_eq!(names(&launcher)[..2], ["Firefox", "Chromium"]);
    }

    #[test]
    fn selection_stays_visible() {
        let all: Vec<String> = (10..30).map(|number| format!("App {number}")).collect();
        let mut launcher = launcher(&all.iter().map(String::as_str).collect::<Vec<_>>());
        let mut after = |key| {
            assert!(!launcher.handle(key));
            (
                launcher.selection.selected,
                launcher.selection.first_visible,
            )
        };
        assert_eq!(after(Key::Move(-1)), (0, 0));
        assert_eq!(after(Key::Move(7)), (7, 0));
        assert_eq!(after(Key::Move(1)), (8, 1));
        assert_eq!(after(Key::Last), (19, 12));
        assert_eq!(after(Key::Move(8)), (19, 12));
        assert_eq!(after(Key::First), (0, 0));

        launcher.scroll(3);
        assert_eq!(
            (
                launcher.selection.selected,
                launcher.selection.first_visible
            ),
            (3, 3)
        );
        launcher.scroll(100);
        assert_eq!(launcher.selection.first_visible, 12);
        launcher.select_row(2);
        assert_eq!(launcher.selection.selected, 14);

        launcher.handle(Key::Text("none".into()));
        launcher.scroll(1);
        launcher.handle(Key::Move(1));
        assert_eq!(
            (launcher.selection.selected, launcher.selected_app()),
            (0, None)
        );
        assert!(!launcher.launch());
    }

    #[test]
    fn compact_layout_shows_fewer_rows() {
        let all: Vec<String> = (10..30).map(|number| format!("App {number}")).collect();
        let mut launcher = launcher(&all.iter().map(String::as_str).collect::<Vec<_>>());
        launcher.open(Layout::COMPACT);
        assert_eq!(launcher.selection.visible(), 0..7);

        // A page is shorter, too, and searching keeps the layout.
        launcher.handle(Key::Move(VISIBLE_ROWS as isize));
        assert_eq!(launcher.selection.selected, 7);
        assert_eq!(launcher.selection.visible(), 1..8);
        launcher.handle(Key::Text("app".into()));
        assert_eq!(launcher.selection.visible(), 0..7);
        launcher.scroll(100);
        assert_eq!(launcher.selection.visible(), 13..20);

        launcher.open(Layout::FULL);
        assert_eq!(launcher.selection.visible(), 0..8);
    }

    #[test]
    fn keys_edit_the_query() {
        let mut launcher = launcher(&["A"]);
        let mut after = |symbol, text, ctrl| {
            if let Some(key) = Key::read(symbol, text, ctrl) {
                launcher.handle(key);
            }
            launcher.query.clone()
        };
        assert_eq!(after(Keysym::adiaeresis, Some("ä b"), false), "ä b");
        assert_eq!(after(Keysym::BackSpace, Some("\u{8}"), false), "ä ");
        assert_eq!(after(Keysym::c, Some("cd"), false), "ä cd");
        assert_eq!(after(Keysym::BackSpace, None, true), "ä ");
        assert_eq!(after(Keysym::c, Some("\u{3}"), true), "ä ");
        assert_eq!(after(Keysym::Shift_L, None, false), "ä ");
        assert_eq!(after(Keysym::u, Some("\u{15}"), true), "");
        assert_eq!(after(Keysym::BackSpace, None, false), "");
        assert_eq!(
            Key::read(Keysym::Return, Some("\r"), false),
            Some(Key::Launch)
        );
    }
}
