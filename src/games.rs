//! Finds the installed games of all stores.

use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::mpsc::{self, Sender},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::Deserialize;

use crate::{
    config,
    icons::IconFinder,
    launcher::{self, App},
    media, thumbnails,
    vdf::{self, Value},
};

/// Parts of Steam that are listed like games, but do not have a `toolmanifest.vdf`.
const STEAM_TOOLS: [u64; 3] = [
    // Steamworks Common Redistributables
    228_980, // The runtimes for BattlEye and Easy Anti-Cheat
    1_161_040, 1_826_330,
];
/// In `StateFlags`.
const FULLY_INSTALLED: u64 = 4;
/// The launchers themselves, by the names of their desktop entries.
const STEAM: [&str; 2] = ["steam", "com.valvesoftware.Steam"];
const EPIC: &str = "epic-games-launcher";
/// Only real games have one of these. Mod managers and launchers are just a `Game`.
const GENRES: [&str; 13] = [
    "ActionGame",
    "AdventureGame",
    "ArcadeGame",
    "BlocksGame",
    "BoardGame",
    "CardGame",
    "KidsGame",
    "LogicGame",
    "RolePlaying",
    "Shooter",
    "Simulation",
    "SportsGame",
    "StrategyGame",
];
/// Of the names of pictures, best first. Games without the newer ones have the older ones.
const COVERS: [&str; 4] = [
    "library_600x900.jpg",
    "library_capsule.jpg",
    "library_header.jpg",
    "header.jpg",
];
const BANNERS: [&str; 3] = ["library_hero.jpg", "library_header.jpg", "header.jpg"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Store {
    Steam,
    Epic,
    /// Shortcuts to games of any kind.
    Other,
}

impl Store {
    pub(crate) const ALL: [Self; 3] = [Self::Steam, Self::Epic, Self::Other];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Steam => "STEAM",
            Self::Epic => "EPIC",
            Self::Other => "OTHER",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Art {
    File(PathBuf),
    /// Has to be downloaded once.
    Address(String),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Game {
    /// Unique among all stores.
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) store: Store,
    /// Other words to find it with.
    pub(crate) keywords: Vec<String>,
    /// How to start it.
    app: App,
    /// In seconds since 1970, or 0.
    pub(crate) last_played: u64,
    pub(crate) minutes: u64,
    /// In bytes, or 0 if it is unknown.
    pub(crate) size: u64,
    cover: Option<Art>,
    pub(crate) banner: Option<Art>,
    /// Stands in for a missing cover.
    pub(crate) icon: Option<PathBuf>,
}

/// The picture of a game to load.
#[derive(Debug, PartialEq)]
pub(crate) struct Banner {
    pub(crate) id: String,
    pub(crate) art: Art,
    /// In pixels.
    pub(crate) size: (u32, u32),
}

pub(crate) enum Update {
    /// All games, those played last first.
    Games(Vec<Game>),
    /// Contains the number of the game, and the pixels as RGBA.
    Cover(String, Vec<u8>, (u32, u32)),
}

/// Finds the games every time a size for their covers is sent.
pub(crate) fn start(
    publish: impl Fn(Update) -> bool + Send + Sync + 'static,
) -> io::Result<Sender<(u32, u32)>> {
    let (sender, sizes) = mpsc::channel::<(u32, u32)>();
    thread::Builder::new().name("games".into()).spawn(move || {
        // The covers that the panel has already.
        let mut known = HashMap::new();
        while let Ok(size) = sizes.recv() {
            let size = sizes.try_iter().last().unwrap_or(size);
            let games = find();
            let covers: Vec<(String, Art)> = games
                .iter()
                .filter_map(|game| Some((game.id.clone(), game.cover.clone()?)))
                .filter(|(id, art)| known.get(id) != Some(&(art.clone(), size)))
                .collect();
            if !publish(Update::Games(games)) {
                return;
            }
            let (loaded, results) = mpsc::channel();
            thumbnails::in_parallel(covers, |(id, art)| {
                let Some(pixels) = load(&art, size) else {
                    return true;
                };
                let is_wanted = publish(Update::Cover(id.clone(), pixels, size));
                is_wanted && loaded.send((id, (art, size))).is_ok()
            });
            drop(loaded);
            known.extend(results);
        }
    })?;
    Ok(sender)
}

/// Publishes the picture of the last game that was sent.
pub(crate) fn start_banners(
    publish: impl Fn(String, Vec<u8>, (u32, u32)) -> bool + Send + 'static,
) -> io::Result<Sender<Banner>> {
    let (sender, requests) = mpsc::channel::<Banner>();
    thread::Builder::new()
        .name("banner".into())
        .spawn(move || {
            while let Ok(request) = requests.recv() {
                let Banner { id, art, size } = requests.try_iter().last().unwrap_or(request);
                if let Some(pixels) = load(&art, size)
                    && !publish(id, pixels, size)
                {
                    return;
                }
            }
        })?;
    Ok(sender)
}

fn load(art: &Art, size: (u32, u32)) -> Option<Vec<u8>> {
    let path = match art {
        Art::File(path) => path.clone(),
        Art::Address(address) => download(address)?,
    };
    thumbnails::read(&path, size, "games")
        .inspect_err(|error| eprintln!("rillway: could not read {}: {error}", path.display()))
        .ok()
}

/// Keeps the picture, so that it is only downloaded once.
fn download(address: &str) -> Option<PathBuf> {
    let mut hasher = DefaultHasher::new();
    address.hash(&mut hasher);
    let directory = config::cache_home()?.join("rillway/downloads");
    let path = directory.join(format!("{:016x}", hasher.finish()));
    if path.is_file() {
        return Some(path);
    }
    let picture = media::download(address)?;
    let new = path.with_extension("new");
    fs::create_dir_all(&directory)
        .and_then(|()| fs::write(&new, picture))
        .and_then(|()| fs::rename(&new, &path))
        .inspect_err(|error| eprintln!("rillway: could not save a picture: {error}"))
        .ok()?;
    Some(path)
}

fn find() -> Vec<Game> {
    let apps = launcher::installed_apps();
    let icons = IconFinder::new();
    let mut games = Vec::new();
    for (root, name) in steam_roots() {
        let steam = apps.iter().find(|app| app.id == name);
        games.extend(steam_games(&root, &starter(steam, "steam"), &icons));
    }
    if let Some(data) = config::data_home() {
        let epic = apps.iter().find(|app| app.id == EPIC);
        let starter = starter(epic, "EpicGamesLauncher");
        games.extend(epic_games(&data.join("com.epicgames.eglv2"), &starter));
    }
    games.extend(other_games(
        &apps,
        &launcher::application_directories(),
        &icons,
    ));
    let mut known = HashSet::new();
    games.retain(|game| known.insert(game.id.clone()));
    // Not every store tells when something was played.
    let played = read_played();
    for game in &mut games {
        let here = played.get(&game.id).copied().unwrap_or(0);
        game.last_played = game.last_played.max(here);
    }
    games.sort_by_cached_key(|game| (u64::MAX - game.last_played, game.name.to_lowercase()));
    games
}

/// The program that opens the addresses of games. Its desktop entry can contain changes of the
/// user, such as other environment variables.
fn starter(app: Option<&App>, program: &str) -> App {
    app.cloned().unwrap_or_else(|| App {
        command: vec![program.into()],
        ..App::default()
    })
}

fn with_address(starter: &App, name: &str, address: String) -> App {
    let mut app = starter.clone();
    app.name = name.into();
    app.command.push(address);
    app
}

/// Where Steam keeps its files, and the desktop entry it belongs to.
fn steam_roots() -> Vec<(PathBuf, &'static str)> {
    let [native, flatpak] = STEAM;
    let candidates = [
        config::data_home().map(|data| (data.join("Steam"), native)),
        Some((config::expand("~/.steam/steam"), native)),
        Some((
            config::expand("~/.var/app/com.valvesoftware.Steam/.local/share/Steam"),
            flatpak,
        )),
    ];
    let mut roots: Vec<(PathBuf, &str)> = Vec::new();
    for (path, name) in candidates.into_iter().flatten() {
        if let Ok(path) = fs::canonicalize(path)
            && !roots.iter().any(|(known, _)| *known == path)
        {
            roots.push((path, name));
        }
    }
    roots
}

fn read_vdf(path: &Path) -> Option<Value> {
    vdf::parse(&String::from_utf8_lossy(&fs::read(path).ok()?))
}

/// Files whose name fits, without the order of the directory.
fn files(directory: &Path, fits: impl Fn(&str) -> bool) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(&fits)
        })
        .collect();
    files.sort();
    files
}

fn steam_games(root: &Path, starter: &App, icons: &IconFinder) -> Vec<Game> {
    let mut libraries = vec![root.to_path_buf()];
    if let Some(folders) = read_vdf(&root.join("steamapps/libraryfolders.vdf")) {
        let folders = folders
            .at(&["libraryfolders"])
            .map_or(&[][..], Value::entries);
        let paths = folders.iter().filter_map(|(_, folder)| folder.text("path"));
        // Drives can be missing.
        libraries.extend(paths.filter_map(|path| fs::canonicalize(path).ok()));
    }
    let users = files(&root.join("userdata"), |name| name != "0");
    let minutes = steam_minutes(&users);
    let grids: Vec<PathBuf> = users.iter().map(|user| user.join("config/grid")).collect();

    let mut games = Vec::new();
    for library in libraries {
        let apps = library.join("steamapps");
        let manifests = files(&apps, |name| {
            name.starts_with("appmanifest_") && name.ends_with(".acf")
        });
        for manifest in manifests {
            let Some(manifest) = read_vdf(&manifest) else {
                continue;
            };
            let Some(state) = manifest.at(&["AppState"]) else {
                continue;
            };
            let (Some(number), Some(name)) = (state.number("appid"), state.text("name")) else {
                continue;
            };
            let is_tool = STEAM_TOOLS.contains(&number)
                || state.text("installdir").is_some_and(|directory| {
                    apps.join("common")
                        .join(directory)
                        .join("toolmanifest.vdf")
                        .is_file()
                });
            let flags = state.number("StateFlags").unwrap_or(0);
            if is_tool || flags & FULLY_INSTALLED == 0 {
                continue;
            }
            let pictures = root.join(format!("appcache/librarycache/{number}"));
            games.push(Game {
                id: format!("steam:{number}"),
                name: name.into(),
                store: Store::Steam,
                keywords: Vec::new(),
                app: with_address(starter, name, format!("steam://rungameid/{number}")),
                last_played: state.number("LastPlayed").unwrap_or(0),
                minutes: minutes.get(&number).copied().unwrap_or(0),
                size: state.number("SizeOnDisk").unwrap_or(0),
                cover: own_picture(&grids, &format!("{number}p"))
                    .or_else(|| steam_picture(&pictures, &COVERS)),
                banner: own_picture(&grids, &format!("{number}_hero"))
                    .or_else(|| steam_picture(&pictures, &BANNERS)),
                icon: icons.find(&format!("steam_icon_{number}"), None),
            });
        }
    }
    for user in &users {
        games.extend(steam_shortcuts(user, starter, &grids));
    }
    games
}

/// Steam puts some pictures into directories whose name changes with the picture.
fn steam_picture(directory: &Path, names: &[&str]) -> Option<Art> {
    let mut places = vec![directory.to_path_buf()];
    places.extend(files(directory, |_| true));
    names.iter().find_map(|name| {
        let mut pictures = places.iter().map(|place| place.join(name));
        pictures.find(|picture| picture.is_file()).map(Art::File)
    })
}

/// A picture that the user chose in Steam.
fn own_picture(grids: &[PathBuf], name: &str) -> Option<Art> {
    grids.iter().find_map(|grid| {
        let mut pictures =
            ["png", "jpg", "jpeg", "webp"].map(|kind| grid.join(format!("{name}.{kind}")));
        pictures
            .iter_mut()
            .find(|picture| picture.is_file())
            .map(|picture| Art::File(std::mem::take(picture)))
    })
}

/// How long each game was played, by all users together.
fn steam_minutes(users: &[PathBuf]) -> HashMap<u64, u64> {
    let mut minutes = HashMap::new();
    for user in users {
        let Some(settings) = read_vdf(&user.join("config/localconfig.vdf")) else {
            continue;
        };
        let apps = settings.at(&["UserLocalConfigStore", "Software", "Valve", "Steam", "apps"]);
        for (number, app) in apps.map_or(&[][..], Value::entries) {
            if let (Ok(number), Some(played)) = (number.parse(), app.number("Playtime")) {
                *minutes.entry(number).or_default() += played;
            }
        }
    }
    minutes
}

/// Games from elsewhere that the user added to Steam.
fn steam_shortcuts(user: &Path, starter: &App, grids: &[PathBuf]) -> Vec<Game> {
    let shortcuts = fs::read(user.join("config/shortcuts.vdf"))
        .ok()
        .and_then(|bytes| vdf::parse_binary(&bytes));
    let Some(shortcuts) = shortcuts else {
        return Vec::new();
    };
    let entries = shortcuts.at(&["shortcuts"]).map_or(&[][..], Value::entries);
    entries
        .iter()
        .filter(|(_, shortcut)| shortcut.number("IsHidden") != Some(1))
        .filter_map(|(_, shortcut)| {
            let number = shortcut.number("appid")?;
            let name = shortcut.text("AppName")?;
            let name = name.strip_suffix(".exe").unwrap_or(name);
            // Tells Steam that it is a shortcut.
            let address = format!("steam://rungameid/{}", number << 32 | 0x0200_0000);
            Some(Game {
                id: format!("steam:{number}"),
                name: name.into(),
                store: Store::Steam,
                keywords: Vec::new(),
                app: with_address(starter, name, address),
                last_played: shortcut.number("LastPlayTime").unwrap_or(0),
                minutes: 0,
                size: 0,
                cover: own_picture(grids, &format!("{number}p")),
                banner: own_picture(grids, &format!("{number}_hero")),
                icon: shortcut
                    .text("icon")
                    .map(PathBuf::from)
                    .filter(|icon| icon.is_file()),
            })
        })
        .collect()
}

/// A line of the log of the Epic launcher for Linux. Later ones replace earlier ones.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Installation {
    installation_id: String,
    #[serde(default)]
    complete: bool,
    #[serde(default)]
    dir: PathBuf,
    #[serde(default)]
    namespace: String,
    #[serde(default)]
    item_id: String,
    #[serde(default)]
    artifact_id: String,
    #[serde(default)]
    launch_executable: String,
}

#[derive(Default, Deserialize)]
struct Catalog {
    items: HashMap<String, CatalogEntry>,
}

#[derive(Deserialize)]
struct CatalogEntry {
    item: Item,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Item {
    title: String,
    #[serde(default)]
    key_images: Vec<KeyImage>,
    #[serde(default)]
    categories: Vec<Category>,
    /// Only for additions to a game.
    main_game_item: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct KeyImage {
    #[serde(rename = "type")]
    kind: String,
    url: String,
}

#[derive(Deserialize)]
struct Category {
    path: String,
}

#[derive(Default, Deserialize)]
struct Sizes {
    entries: Vec<Size>,
}

#[derive(Deserialize)]
struct Size {
    app_id: SizedApp,
    bytes: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SizedApp {
    item_id: String,
}

fn read_json<T: Default + for<'a> Deserialize<'a>>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else {
        return T::default();
    };
    serde_json::from_slice(&bytes)
        .inspect_err(|error| eprintln!("rillway: could not read {}: {error}", path.display()))
        .unwrap_or_default()
}

fn epic_games(directory: &Path, starter: &App) -> Vec<Game> {
    let Ok(log) = fs::read_to_string(directory.join("installations.jsonl")) else {
        return Vec::new();
    };
    let mut installations: Vec<Installation> = Vec::new();
    // The first line only describes the file.
    for line in log
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
    {
        let line: Installation = line;
        installations.retain(|known| known.installation_id != line.installation_id);
        installations.push(line);
    }
    let catalog: Catalog = read_json(&directory.join("cache/prod/catalog-cache.json"));
    let sizes: Sizes = read_json(&directory.join("cache/disk-size-cache.json"));
    installations
        .into_iter()
        .filter(|game| game.complete && game.dir.join(&game.launch_executable).is_file())
        .filter_map(|game| {
            let item = catalog.items.get(&game.item_id).map(|entry| &entry.item);
            let is_game = item.is_none_or(|item| {
                item.main_game_item.is_none()
                    && item
                        .categories
                        .iter()
                        .any(|category| category.path == "games")
            });
            if !is_game {
                return None;
            }
            let picture = |kind: &str| {
                let mut pictures = item?.key_images.iter();
                let picture = pictures.find(|picture| picture.kind == kind)?;
                Some(Art::Address(picture.url.clone()))
            };
            let name = item.map_or_else(
                || Some(game.dir.file_name()?.to_string_lossy().into_owned()),
                |item| Some(item.title.clone()),
            )?;
            let address = format!(
                "com.epicgames.launcher://apps/{}%3A{}%3A{}?action=launch",
                game.namespace, game.item_id, game.artifact_id
            );
            let size = sizes
                .entries
                .iter()
                .find(|size| size.app_id.item_id == game.item_id);
            Some(Game {
                id: format!("epic:{}", game.artifact_id),
                app: with_address(starter, &name, address),
                name,
                store: Store::Epic,
                keywords: Vec::new(),
                last_played: 0,
                minutes: 0,
                size: size.map_or(0, |size| size.bytes as u64),
                cover: picture("DieselGameBoxTall"),
                banner: picture("DieselGameBox"),
                icon: None,
            })
        })
        .collect()
}

/// Games with a desktop entry: those that have a genre, and those that the user or another
/// launcher added. Programs that were installed for everyone are often only tools for games.
fn other_games(apps: &[App], directories: &[PathBuf], icons: &IconFinder) -> Vec<Game> {
    let is_own = |app: &App| {
        let mut places = directories
            .iter()
            .map(|directory| directory.join(format!("{}.desktop", app.id)).is_file());
        places.next() == Some(true) && !places.any(|is_there| is_there)
    };
    let has = |app: &App, category: &str| app.categories.iter().any(|name| name == category);
    apps.iter()
        .filter(|app| has(app, "Game") && !STEAM.contains(&app.id.as_str()) && app.id != EPIC)
        // These games are already known.
        .filter(|app| {
            let is_known = |part: &String| {
                part.starts_with("steam://rungameid/")
                    || part.starts_with("com.epicgames.launcher://apps/")
            };
            !app.command.iter().any(is_known)
        })
        .filter(|app| GENRES.iter().any(|genre| has(app, genre)) || is_own(app))
        .map(|app| Game {
            id: format!("app:{}", app.id),
            name: app.name.clone(),
            store: Store::Other,
            keywords: app.keywords.clone(),
            app: app.clone(),
            last_played: 0,
            minutes: 0,
            size: 0,
            cover: None,
            banner: None,
            icon: icons.find(&app.icon, None),
        })
        .collect()
}

fn played_file() -> Option<PathBuf> {
    Some(launcher::state_directory()?.join("played.json"))
}

/// When each game was started from here.
fn read_played() -> HashMap<String, u64> {
    played_file().map_or_else(HashMap::new, |file| read_json(&file))
}

/// Starts the game, and remembers when.
pub(crate) fn play(game: &Game) {
    let (id, app) = (game.id.clone(), game.app.clone());
    let result = thread::Builder::new().name("game".into()).spawn(move || {
        if let Err(error) = remember(id) {
            eprintln!("rillway: could not remember the started game: {error}");
        }
        if let Err(error) = launcher::run(&app) {
            eprintln!("rillway: could not start {}: {error}", app.name);
        }
    });
    if let Err(error) = result {
        eprintln!("rillway: could not start a game: {error}");
    }
}

fn remember(id: String) -> io::Result<()> {
    let file = played_file().ok_or_else(|| io::Error::other("there is no home directory"))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut played = read_played();
    played.insert(id, now.map_or(0, |now| now.as_secs()));
    launcher::replace_json(&file, &played)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let name = format!("rillway-games-{name}-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir_all(&path).unwrap();
            Self(fs::canonicalize(path).unwrap())
        }

        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    pub(crate) fn game(name: &str, store: Store, last_played: u64) -> Game {
        Game {
            id: name.to_lowercase(),
            name: name.into(),
            store,
            keywords: Vec::new(),
            app: App::default(),
            last_played,
            minutes: 90,
            size: 81_445_041_657,
            cover: None,
            banner: None,
            icon: None,
        }
    }

    fn manifest(number: u32, name: &str, flags: u32) -> String {
        format!(
            "\"AppState\" {{ \"appid\" \"{number}\" \"name\" \"{name}\" \"StateFlags\" \"{flags}\" \"installdir\" \"{name}\" \"LastPlayed\" \"77\" \"SizeOnDisk\" \"5\" }}"
        )
    }

    #[test]
    fn steam_games_come_from_all_libraries() {
        let root = Directory::new("steam");
        let other = Directory::new("library");
        root.write(
            "steamapps/libraryfolders.vdf",
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} \"2\" {{ \"path\" \"/does/not/exist\" }} }}",
                root.0.display(),
                other.0.display()
            ),
        );
        root.write("steamapps/appmanifest_10.acf", manifest(10, "One", 4));
        root.write("steamapps/appmanifest_11.acf", manifest(11, "Proton", 4));
        root.write("steamapps/common/Proton/toolmanifest.vdf", "");
        root.write(
            "steamapps/appmanifest_12.acf",
            manifest(12, "Loading", 1026),
        );
        root.write("steamapps/appmanifest_13.acf", "\"AppState\" {");
        root.write(
            "steamapps/appmanifest_228980.acf",
            manifest(228_980, "Shared", 4),
        );
        other.write("steamapps/appmanifest_20.acf", manifest(20, "Two", 4));
        root.write("appcache/librarycache/10/header.jpg", "");
        root.write("appcache/librarycache/10/abc/library_capsule.jpg", "");
        root.write("userdata/5/config/grid/20p.png", "");
        root.write(
            "userdata/5/config/localconfig.vdf",
            "\"UserLocalConfigStore\" { \"Software\" { \"valve\" { \"Steam\" { \"apps\" { \"10\" { \"Playtime\" \"61\" } } } } } }",
        );
        root.write(
            "userdata/5/config/shortcuts.vdf",
            b"\0shortcuts\0\x000\0\x02appid\0\x01\0\0\xf0\x01AppName\0Mod.exe\0\x02IsHidden\0\0\0\0\0\x08\x001\0\x02appid\0\x02\0\0\xf0\x01AppName\0Gone\0\x02IsHidden\0\x01\0\0\0\x08\x08\x08",
        );

        let steam = App {
            command: vec!["/usr/bin/steam".into()],
            ..App::default()
        };
        let mut games = steam_games(&root.0, &steam, &IconFinder::new());
        // The first library is listed twice, which `find` takes care of.
        games.dedup_by_key(|game| game.id.clone());
        let mut names: Vec<&str> = games.iter().map(|game| game.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names, ["Mod", "One", "Two"]);
        let find = |name: &str| games.iter().find(|game| game.name == name).unwrap();
        let one = find("One");
        assert_eq!((one.minutes, one.last_played, one.size), (61, 77, 5));
        assert_eq!(one.app.command, ["/usr/bin/steam", "steam://rungameid/10"]);
        let picture = |path: &str| Some(Art::File(root.0.join(path)));
        let pictures = "appcache/librarycache/10";
        assert_eq!(
            one.cover,
            picture(&format!("{pictures}/abc/library_capsule.jpg"))
        );
        assert_eq!(one.banner, picture(&format!("{pictures}/header.jpg")));
        assert_eq!(find("Two").cover, picture("userdata/5/config/grid/20p.png"));
        assert_eq!(
            find("Mod").app.command[1],
            format!("steam://rungameid/{}", 0xf000_0001_0200_0000_u64)
        );
    }

    #[test]
    fn epic_games_have_to_be_complete() {
        let epic = Directory::new("epic");
        epic.write("game/run.exe", "");
        let line = |id: &str, item: &str, complete: bool, program: &str| {
            format!(
                r#"{{"installationId":"{id}","complete":{complete},"dir":"{}/game","namespace":"n","itemId":"{item}","artifactId":"a{id}","launchExecutable":"{program}"}}"#,
                epic.0.display()
            )
        };
        let log = [
            r#"{"version":1,"entries":5}"#.to_owned(),
            line("1", "one", false, "run.exe"),
            line("2", "two", false, "run.exe"),
            line("3", "three", true, "gone.exe"),
            line("4", "addition", true, "run.exe"),
            line("1", "one", true, "run.exe"),
            line("5", "unknown", true, "run.exe"),
            "{\"instal".into(),
        ];
        epic.write("installations.jsonl", log.join("\n"));
        epic.write(
            "cache/prod/catalog-cache.json",
            r#"{"items": {
                "one": {"item": {"title": "One", "mainGameItem": null, "categories": [{"path": "games"}],
                    "keyImages": [{"type": "DieselGameBoxTall", "url": "https://example.org/a.jpg"}]}},
                "addition": {"item": {"title": "More", "mainGameItem": {"id": "one"}, "categories": [{"path": "games"}]}}
            }}"#,
        );
        epic.write(
            "cache/disk-size-cache.json",
            r#"{"entries": [{"app_id": {"itemId": "one"}, "bytes": 12.0}]}"#,
        );
        let games = epic_games(&epic.0, &App::default());
        let names: Vec<&str> = games.iter().map(|game| game.name.as_str()).collect();
        assert_eq!(names, ["One", "game"]);
        assert_eq!(games[0].size, 12);
        assert_eq!(
            games[0].app.command,
            ["com.epicgames.launcher://apps/n%3Aone%3Aa1?action=launch"]
        );
        let cover = Art::Address("https://example.org/a.jpg".into());
        assert_eq!(games[0].cover, Some(cover));
        assert!(epic_games(Path::new("/does/not/exist"), &App::default()).is_empty());
    }

    #[test]
    fn tools_are_not_games() {
        let (own, system) = (Directory::new("own"), Directory::new("system"));
        for (directory, name) in [
            (&own, "star-citizen"),
            (&own, "changed-tool"),
            (&own, "from-steam"),
            (&own, "notes"),
            (&system, "changed-tool"),
            (&system, "tool"),
            (&system, "chess"),
        ] {
            directory.write(&format!("{name}.desktop"), "");
        }
        let app = |id: &str, categories: &[&str], argument: &str| App {
            id: id.into(),
            name: id.into(),
            categories: categories.iter().map(ToString::to_string).collect(),
            command: vec!["program".into(), argument.into()],
            ..App::default()
        };
        let apps = [
            app("star-citizen", &["Game"], ""),
            app("changed-tool", &["Game"], ""),
            app("from-steam", &["Game"], "steam://rungameid/1"),
            app("notes", &["Office"], ""),
            app("tool", &["Game"], ""),
            app("chess", &["Game", "BoardGame"], ""),
            app("steam", &["Game", "Shooter"], ""),
        ];
        let directories = [own.0.clone(), system.0.clone()];
        let games = other_games(&apps, &directories, &IconFinder::new());
        let names: Vec<&str> = games.iter().map(|game| game.name.as_str()).collect();
        assert_eq!(names, ["star-citizen", "chess"]);
    }
}
