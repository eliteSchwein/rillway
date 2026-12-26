//! Lets matugen derive colors from the wallpaper and write them for other applications.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toml::Table;

use crate::{
    config::{self, Mode},
    palette::{self, Rgb},
};

/// Changes when the templates do, so that they are written again.
const REVISION: u32 = 1;

#[derive(Clone, Copy)]
enum Base {
    Config,
    Data,
}

/// Files for one application. The paths are those of DankMaterialShell, so applications that
/// were set up for it need no changes.
pub(crate) struct Template {
    pub(crate) name: &'static str,
    /// What the settings call it.
    pub(crate) title: &'static str,
    base: Base,
    /// Has to exist, relative to the base.
    directory: &'static str,
    /// The name of the template, its contents, and where to write it, relative to the base.
    files: &'static [(&'static str, &'static str, &'static str)],
}

impl Template {
    /// Whether the application seems to be used.
    pub(crate) fn is_available(&self) -> bool {
        Directories::find().is_ok_and(|directories| self.has_directory(&directories))
    }

    fn has_directory(&self, directories: &Directories) -> bool {
        directories.base(self.base).join(self.directory).is_dir()
    }
}

pub(crate) fn has_user_templates() -> bool {
    config::config_home().is_some_and(|config| config.join("matugen/config.toml").is_file())
}

/// The types that matugen knows, except for "smart", which picks one of the others.
pub(crate) const SCHEMES: [&str; 9] = [
    "scheme-tonal-spot",
    "scheme-vibrant",
    "scheme-expressive",
    "scheme-content",
    "scheme-fidelity",
    "scheme-fruit-salad",
    "scheme-rainbow",
    "scheme-neutral",
    "scheme-monochrome",
];
/// How many of them are calculated at the same time.
const PREVIEW_WORKERS: usize = 3;

/// The most important colors of a scheme.
pub(crate) type Preview = [Rgb; 4];

macro_rules! file {
    ($name:literal, $output:literal) => {
        ($name, include_str!(concat!("../matugen/", $name)), $output)
    };
}

pub(crate) const TEMPLATES: &[Template] = &[
    Template {
        name: "gtk",
        title: "GTK",
        base: Base::Config,
        directory: "",
        files: &[
            file!("gtk-colors.css", "gtk-3.0/dank-colors.css"),
            file!("gtk-colors.css", "gtk-4.0/dank-colors.css"),
        ],
    },
    Template {
        name: "hyprland",
        title: "Hyprland",
        base: Base::Config,
        directory: "hypr/dms",
        files: &[file!("hypr-colors.lua", "hypr/dms/colors.lua")],
    },
    Template {
        name: "qt5ct",
        title: "Qt 5",
        base: Base::Config,
        directory: "qt5ct",
        files: &[file!("qtct-colors.conf", "qt5ct/colors/matugen.conf")],
    },
    Template {
        name: "qt6ct",
        title: "Qt 6",
        base: Base::Config,
        directory: "qt6ct",
        files: &[file!("qtct-colors.conf", "qt6ct/colors/matugen.conf")],
    },
    Template {
        name: "kcolorscheme",
        title: "KDE",
        base: Base::Data,
        directory: "",
        files: &[
            file!("kcolorscheme.colors", "color-schemes/DankMatugen.colors"),
            file!(
                "light-kcolorscheme.colors",
                "color-schemes/DankMatugenLight.colors"
            ),
            file!(
                "dark-kcolorscheme.colors",
                "color-schemes/DankMatugenDark.colors"
            ),
        ],
    },
    Template {
        name: "kitty",
        title: "Kitty",
        base: Base::Config,
        directory: "kitty",
        files: &[
            file!("kitty.conf", "kitty/dank-theme.conf"),
            file!("kitty-tabs.conf", "kitty/dank-tabs.conf"),
        ],
    },
    Template {
        name: "vencord",
        title: "Vencord",
        base: Base::Config,
        directory: "Vencord",
        files: &[file!("vesktop.css", "Vencord/themes/dank-discord.css")],
    },
    Template {
        name: "dgop",
        title: "Dgop",
        base: Base::Config,
        directory: "dgop",
        files: &[file!("dgop.json", "dgop/colors.json")],
    },
];

/// The colors to use for Rillway itself.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Scheme {
    pub(crate) primary: String,
    pub(crate) tertiary: String,
    pub(crate) surface: String,
    pub(crate) text: String,
    pub(crate) muted_text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Request {
    pub(crate) image: PathBuf,
    pub(crate) settings: config::Theme,
}

/// Remembers the last run, so that nothing has to be written at every start.
#[derive(Deserialize, Serialize)]
struct Record {
    key: String,
    scheme: Scheme,
}

/// The colors that were used last. Returns `None` if there are none yet.
pub(crate) fn last_scheme() -> Option<Scheme> {
    let record = fs::read(config::cache_home()?.join("rillway/theme.json")).ok()?;
    let record: Record = serde_json::from_slice(&record).ok()?;
    Some(record.scheme)
}

struct Directories {
    config: PathBuf,
    data: PathBuf,
    cache: PathBuf,
}

impl Directories {
    fn find() -> io::Result<Self> {
        let missing = || io::Error::other("there is no home directory");
        Ok(Self {
            config: config::config_home().ok_or_else(missing)?,
            data: config::data_home().ok_or_else(missing)?,
            cache: config::cache_home().ok_or_else(missing)?.join("rillway"),
        })
    }

    fn base(&self, base: Base) -> &Path {
        match base {
            Base::Config => &self.config,
            Base::Data => &self.data,
        }
    }
}

/// Colors everything for each request and publishes the colors for Rillway itself, or what
/// went wrong.
pub(crate) fn start(
    publish: impl Fn(Result<Scheme, String>) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel::<Request>();
    thread::Builder::new().name("theme".into()).spawn(move || {
        while let Ok(request) = requests.recv() {
            // Only the latest one matters after picking several wallpapers.
            let request = requests.try_iter().last().unwrap_or(request);
            let result = Directories::find()
                .and_then(|directories| handle(&request, &directories))
                .map_err(|error| error.to_string());
            if let Err(error) = &result {
                eprintln!("rillway: could not change the colors: {error}");
            }
            if !publish(result) {
                return;
            }
        }
    })?;
    Ok(sender)
}

/// Publishes how every scheme would look like, without changing anything.
pub(crate) fn start_previews(
    publish: impl Fn(&'static str, Preview) -> bool + Send + Sync + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel::<Request>();
    thread::Builder::new()
        .name("schemes".into())
        .spawn(move || {
            while let Ok(request) = requests.recv() {
                let request = requests.try_iter().last().unwrap_or(request);
                let schemes = Mutex::new(SCHEMES.iter());
                let next = || schemes.lock().ok()?.next();
                thread::scope(|scope| {
                    for _ in 0..PREVIEW_WORKERS {
                        scope.spawn(|| {
                            while let Some(scheme) = next() {
                                let mut request = request.clone();
                                request.settings.scheme = (*scheme).into();
                                // The reason is the same as for the real colors, which tell it.
                                let Ok(preview) = preview(&request) else {
                                    return;
                                };
                                if !publish(scheme, preview) {
                                    return;
                                }
                            }
                        });
                    }
                });
            }
        })?;
    Ok(sender)
}

fn preview(request: &Request) -> io::Result<Preview> {
    let colors = read_colors(request)?;
    let color = |role| colors.rgb(role, request.settings.mode);
    Ok([
        color("primary")?,
        color("secondary")?,
        color("tertiary")?,
        color("primary_container")?,
    ])
}

/// Asks matugen for the colors without writing anything.
fn read_colors(request: &Request) -> io::Result<Colors> {
    // Several of them can be at work.
    let work = WorkDirectory::new()?;
    let empty = work.write("empty.toml", "[config]\n[templates]\n")?;
    let mut command = matugen(request, &empty);
    command.args(["--json", "hex", "--dry-run"]);
    Colors::read(&run(command)?)
}

fn handle(request: &Request, directories: &Directories) -> io::Result<Scheme> {
    let key = key(request, directories);
    let record = directories.cache.join("theme.json");
    if let Some(known) = fs::read(&record)
        .ok()
        .and_then(|text| serde_json::from_slice::<Record>(&text).ok())
        .filter(|known| known.key == key)
    {
        return Ok(known.scheme);
    }
    let colors = generate(request, directories)?;
    if request.settings.matugen {
        refresh_applications(directories, colors.rgb("primary", request.settings.mode)?);
    }
    let scheme = colors.scheme()?;
    fs::create_dir_all(&directories.cache)?;
    let scheme = Record { key, scheme };
    fs::write(record, serde_json::to_vec(&scheme)?)?;
    Ok(scheme.scheme)
}

/// Describes everything that the result depends on.
fn key(request: &Request, directories: &Directories) -> String {
    let changed = |path: &Path| {
        let time = fs::metadata(path).and_then(|metadata| metadata.modified());
        let since = time.ok()?.duration_since(SystemTime::UNIX_EPOCH);
        since.ok().map(|since| since.as_millis())
    };
    let user_templates = changed(&directories.config.join("matugen/config.toml"));
    let image = changed(&request.image);
    format!("{REVISION} {request:?} {image:?} {user_templates:?}")
}

fn generate(request: &Request, directories: &Directories) -> io::Result<Colors> {
    let settings = &request.settings;
    let colors = read_colors(request)?;
    if settings.matugen {
        let work = WorkDirectory::new()?;
        let config = work.write(
            "config.toml",
            &build_config(settings, directories, &work)?.to_string(),
        )?;
        let mut render = matugen(request, &config);
        // One broken template must not keep the others from being written.
        render.arg("--continue-on-error");
        render.args(["--import-json-string", &colors.terminal(settings.mode)?]);
        run(render)?;
    }
    Ok(colors)
}

fn matugen(request: &Request, config: &Path) -> Command {
    let settings = &request.settings;
    let mut command = Command::new("matugen");
    command
        .arg("image")
        .arg(&request.image)
        .args(["--mode", settings.mode.name()])
        .args(["--type", &settings.scheme])
        .arg(format!("--contrast={}", settings.contrast))
        // Without it, matugen asks which color to use.
        .args(["--source-color-index", "0"])
        .arg("--config")
        .arg(config)
        .env("NO_COLOR", "1");
    command
}

fn run(mut command: Command) -> io::Result<String> {
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => io::Error::other("matugen is not installed"),
            _ => error,
        })?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let message = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(format!(
        "matugen failed: {}",
        summarize(&message)
    )))
}

/// Leaves out the hints that follow the causes.
fn summarize(message: &str) -> String {
    message
        .lines()
        .take_while(|line| !line.contains("Suggestion") && !line.contains("Backtrace"))
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}

struct Colors(Value);

impl Colors {
    fn read(output: &str) -> io::Result<Self> {
        // Warnings can precede it.
        let start = output.find('{').unwrap_or_default();
        Ok(Self(serde_json::from_str(&output[start..])?))
    }

    fn get(&self, role: &str, mode: Mode) -> io::Result<&str> {
        self.0["colors"][role][mode.name()]["color"]
            .as_str()
            .ok_or_else(|| io::Error::other(format!("matugen did not return {role:?}")))
    }

    fn rgb(&self, role: &str, mode: Mode) -> io::Result<Rgb> {
        let hex = self.get(role, mode)?;
        Rgb::parse(hex).ok_or_else(|| io::Error::other(format!("{hex:?} is not a color")))
    }

    /// The terminal colors in the form that the templates need.
    fn terminal(&self, default: Mode) -> io::Result<String> {
        let generate = |mode| {
            let color = |role| self.rgb(role, mode);
            io::Result::Ok(palette::generate(
                color("primary")?,
                color("surface")?,
                color("primary_container")?,
                mode == Mode::Light,
            ))
        };
        let (dark, light) = (generate(Mode::Dark)?, generate(Mode::Light)?);
        let variant =
            |hex: &String| json!({"hex": hex, "hex_stripped": hex.trim_start_matches('#')});
        let colors: serde_json::Map<String, Value> = dark
            .iter()
            .zip(&light)
            .enumerate()
            .map(|(index, (dark, light))| {
                let default = match default {
                    Mode::Dark => dark,
                    Mode::Light => light,
                };
                let variants = json!({
                    "dark": variant(dark),
                    "light": variant(light),
                    "default": variant(default),
                });
                (format!("color{index}"), variants)
            })
            .collect();
        Ok(json!({"dank16": colors, "dank16term": colors}).to_string())
    }

    /// Rillway itself is always dark.
    fn scheme(&self) -> io::Result<Scheme> {
        let color = |role| Ok::<_, io::Error>(self.get(role, Mode::Dark)?.to_owned());
        Ok(Scheme {
            primary: color("primary")?,
            tertiary: color("tertiary")?,
            surface: color("surface")?,
            text: color("on_surface")?,
            muted_text: color("on_surface_variant")?,
        })
    }
}

/// Combines the chosen templates with those of the user.
fn build_config(
    settings: &config::Theme,
    directories: &Directories,
    work: &WorkDirectory,
) -> io::Result<Table> {
    let mut merged = Table::new();
    if settings.user_templates {
        let path = directories.config.join("matugen/config.toml");
        match fs::read_to_string(path) {
            Ok(text) => merged = text.parse().map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    for section in ["config", "templates"] {
        merged.entry(section).or_insert_with(|| Table::new().into());
    }
    let templates = merged["templates"]
        .as_table_mut()
        .ok_or_else(|| io::Error::other("the templates of the user are not a table"))?;
    for name in &settings.templates {
        let Some(template) = TEMPLATES.iter().find(|template| template.name == name) else {
            eprintln!("rillway: there is no template {name:?}");
            continue;
        };
        let base = directories.base(template.base);
        if !template.has_directory(directories) {
            continue;
        }
        for (index, (source, contents, output)) in template.files.iter().enumerate() {
            let input = work.write(source, contents)?;
            let mut entry = Table::new();
            entry.insert("input_path".into(), text(&input)?.into());
            entry.insert("output_path".into(), text(&base.join(output))?.into());
            templates.insert(format!("rillway-{name}-{index}"), entry.into());
        }
    }
    Ok(merged)
}

fn text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other(format!("{} is not valid text", path.display())))
}

/// Tells running applications about their new colors. Those that are not installed or not
/// running are no problem.
fn refresh_applications(directories: &Directories, primary: Rgb) {
    let run = |program: &str, arguments: &[&str]| {
        let output = Command::new(program)
            .args(arguments)
            .stdin(Stdio::null())
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        output.status.success().then_some(text)
    };
    // Kitty reads its configuration again.
    if let Some(user) = run("id", &["-u"]) {
        run("pkill", &["-USR1", "-x", "-u", &user, "kitty"]);
    }
    // Qt applications watch this file.
    if let Ok(file) = fs::File::open(directories.config.join("qt6ct/qt6ct.conf"))
        && let Err(error) = file.set_modified(SystemTime::now())
    {
        eprintln!("rillway: Qt applications keep their colors: {error}");
    }
    let uses_colors = ["gtk-4.0/gtk.css", "gtk-3.0/gtk.css"].iter().any(|css| {
        let css = directories.config.join(css);
        fs::read_link(&css).is_ok_and(|target| target.ends_with("dank-colors.css"))
            || fs::read_to_string(css).is_ok_and(|css| css.contains("dank-colors.css"))
    });
    if !uses_colors {
        return;
    }
    let accent = ["org.gnome.desktop.interface", "accent-color"];
    if run("gsettings", &["get", accent[0], accent[1]]).is_some() {
        run(
            "gsettings",
            &["set", accent[0], accent[1], palette::accent(primary)],
        );
    }
    // GTK reads its styles again when this setting changes, even if only for a moment.
    let key = ["org.gnome.desktop.a11y.interface", "reduced-motion"];
    if let Some(current) = run("gsettings", &["get", key[0], key[1]]) {
        let current = current.trim_matches('\'');
        let other = if current == "reduce" {
            "no-preference"
        } else {
            "reduce"
        };
        run("gsettings", &["set", key[0], key[1], other]);
        thread::sleep(Duration::from_millis(100));
        run("gsettings", &["set", key[0], key[1], current]);
    }
}

/// Contains the files for one run of matugen.
struct WorkDirectory(PathBuf);

impl WorkDirectory {
    fn new() -> io::Result<Self> {
        // Only accessible to the user.
        let parent = env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not set"))?;
        // Every run has its own.
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let number = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("rillway-theme-{}-{number}", std::process::id()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn write(&self, name: &str, contents: &str) -> io::Result<PathBuf> {
        let path = self.0.join(name);
        fs::write(&path, contents)?;
        Ok(path)
    }
}

impl Drop for WorkDirectory {
    fn drop(&mut self) {
        // The system removes it when the user logs out.
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn colors() -> Colors {
        let role = |dark: &str, light: &str| json!({"dark": {"color": dark}, "light": {"color": light}, "default": {"color": dark}});
        Colors(json!({"colors": {
            "primary": role("#ffb693", "#8d4e2c"),
            "primary_container": role("#703717", "#ffdbcc"),
            "tertiary": role("#d1c88f", "#665f31"),
            "surface": role("#1a120e", "#fff8f6"),
            "on_surface": role("#f0dfd8", "#221a15"),
            "on_surface_variant": role("#d7c2b9", "#52443d"),
        }}))
    }

    #[test]
    fn terminal_colors_have_the_chosen_default() -> io::Result<()> {
        for (mode, expected) in [(Mode::Dark, "ffb693"), (Mode::Light, "8d4e2c")] {
            let data: Value = serde_json::from_str(&colors().terminal(mode)?)?;
            let color = &data["dank16term"]["color6"];
            assert_eq!(color["default"]["hex_stripped"], expected);
            assert_eq!(color["dark"]["hex"], "#ffb693");
        }
        Ok(())
    }

    #[test]
    fn missing_colors_are_reported() -> io::Result<()> {
        let warned = Colors::read("a warning\n{\"colors\": {}}")?;
        assert!(warned.scheme().is_err());
        assert!(Colors::read("no colors").is_err());
        assert_eq!(colors().scheme()?.surface, "#1a120e");
        Ok(())
    }

    #[test]
    fn templates_of_the_user_are_combined_with_the_chosen_ones() -> io::Result<()> {
        let root = env::temp_dir().join(format!("rillway-theme-{}", std::process::id()));
        let directories = Directories {
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
        };
        fs::create_dir_all(directories.config.join("matugen"))?;
        fs::create_dir_all(directories.config.join("kitty"))?;
        fs::write(
            directories.config.join("matugen/config.toml"),
            "[config]\n[templates.mine]\ninput_path = 'a'\noutput_path = 'b'\n",
        )?;
        let work = WorkDirectory(root.join("work"));
        fs::create_dir_all(&work.0)?;
        let mut settings = config::Theme::default();
        let names = |settings: &_| -> io::Result<Vec<String>> {
            let config = build_config(settings, &directories, &work)?;
            Ok(config["templates"]
                .as_table()
                .map(|templates| templates.keys().cloned().collect())
                .unwrap_or_default())
        };
        // There is no directory for the others.
        let expected = [
            "mine",
            "rillway-gtk-0",
            "rillway-gtk-1",
            "rillway-kitty-0",
            "rillway-kitty-1",
        ];
        assert_eq!(names(&settings)?, expected);
        settings.user_templates = false;
        settings.templates = vec!["kitty".into(), "unknown".into()];
        assert_eq!(names(&settings)?, expected[3..]);
        fs::remove_dir_all(root)
    }
}
