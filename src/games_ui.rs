//! Shows the games of all stores.

use std::collections::HashMap;

use chrono::{DateTime, Local};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, SharedString};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    GameCenter, GameTile,
    games::{Banner, Game, Store, Update},
    grid::{Grid, GridKey},
    icons,
    launcher::Key,
    models,
    tray::Icon,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Layout {
    /// In the middle of the screen.
    Full,
    /// Next to the pointer, with fewer covers.
    AtPointer,
}

impl Layout {
    fn columns(self) -> usize {
        match self {
            Self::Full => 7,
            Self::AtPointer => 4,
        }
    }

    fn max_rows(self) -> u32 {
        match self {
            Self::Full => 4,
            Self::AtPointer => 2,
        }
    }

    fn width(self) -> u32 {
        // The margins, and the covers without the space after the last one.
        MARGINS + self.columns() as u32 * COLUMN_WIDTH - (COLUMN_WIDTH - COVER.0)
    }

    fn banner_size(self) -> (u32, u32) {
        (self.width() - MARGINS, BANNER_IMAGE_HEIGHT)
    }
}

/// What the tiles are surrounded by, without the banner.
const FRAME_HEIGHT: u32 = 128;
const BANNER_HEIGHT: u32 = 222;
const ROW_HEIGHT: u32 = 204;
/// These sizes match `games.slint`.
const COLUMN_WIDTH: u32 = 140;
/// To the left and the right together.
const MARGINS: u32 = 32;
const COVER: (u32, u32) = (128, 192);
const BANNER_IMAGE_HEIGHT: u32 = 210;
const ICON: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GameEvent {
    /// Contain the position among the visible games.
    Start(usize),
    Point(usize),
    /// Contains the number of rows.
    Scroll(i32),
    /// Contains the position in the list of stores.
    Store(usize),
    /// Starts the selected game.
    Play,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GameKey {
    Grid(GridKey),
    NextStore,
    PreviousStore,
    Search(Key),
}

impl GameKey {
    pub(crate) fn read(symbol: Keysym, text: Option<&str>, ctrl: bool) -> Option<Self> {
        if let Some(key) = GridKey::read(symbol) {
            return Some(Self::Grid(key));
        }
        match symbol {
            Keysym::Tab => Some(Self::NextStore),
            Keysym::ISO_Left_Tab => Some(Self::PreviousStore),
            _ => Key::read(symbol, text, ctrl).map(Self::Search),
        }
    }
}

pub(crate) struct GameLibrary {
    games: Vec<Game>,
    is_loading: bool,
    covers: HashMap<String, Image>,
    icons: HashMap<String, Option<Image>>,
    /// Belongs to the game with this name.
    banner: Option<(String, Image)>,
    /// `None` for all of them.
    store: Option<Store>,
    query: String,
    /// The positions of the games that match.
    results: Vec<usize>,
    grid: Grid,
    layout: Layout,
    scale: u32,
    has_room: bool,
}

impl Default for GameLibrary {
    fn default() -> Self {
        Self {
            games: Vec::new(),
            is_loading: true,
            covers: HashMap::new(),
            icons: HashMap::new(),
            banner: None,
            store: None,
            query: String::new(),
            results: Vec::new(),
            grid: Grid::new(Layout::Full.columns()),
            layout: Layout::Full,
            scale: 1,
            has_room: true,
        }
    }
}

impl GameLibrary {
    /// Returns the size that fits into the given height.
    pub(crate) fn open(&mut self, layout: Layout, height: u32, scale: u32) -> (u32, u32) {
        self.has_room = height >= FRAME_HEIGHT + BANNER_HEIGHT + ROW_HEIGHT;
        let frame = FRAME_HEIGHT + if self.has_room { BANNER_HEIGHT } else { 0 };
        let rows = (height.saturating_sub(frame) / ROW_HEIGHT).clamp(1, layout.max_rows());
        self.grid.set_columns(layout.columns());
        self.grid.set_visible_rows(rows as usize);
        if self.scale != scale {
            self.scale = scale;
            self.icons.clear();
            self.banner = None;
        }
        if self.layout != layout {
            self.layout = layout;
            // It was cut for the other width.
            self.banner = None;
        }
        self.store = None;
        self.query.clear();
        self.search();
        (layout.width(), frame + rows * ROW_HEIGHT)
    }

    /// The size of the covers in pixels of the screen.
    pub(crate) fn cover_size(&self) -> (u32, u32) {
        (COVER.0 * self.scale, COVER.1 * self.scale)
    }

    pub(crate) fn update(&mut self, update: Update) {
        match update {
            Update::Games(games) => {
                let selected = self.selected().map(|game| game.id.clone());
                // A new icon can have the same name.
                self.icons.clear();
                self.covers
                    .retain(|id, _| games.iter().any(|game| game.id == *id));
                self.is_loading = false;
                self.games = games;
                if self
                    .store
                    .is_some_and(|store| !self.stores().contains(&store))
                {
                    self.store = None;
                }
                let was_first = self.grid.selected().unwrap_or(0) == 0;
                self.search();
                // The one played last stays selected, even if it is another one now.
                let position = self
                    .results
                    .iter()
                    .position(|&game| Some(&self.games[game].id) == selected.as_ref());
                if let Some(position) = position.filter(|_| !was_first) {
                    self.grid.select(position);
                }
            }
            Update::Cover(id, pixels, size) => {
                self.covers.insert(id, picture(&pixels, size));
            }
        }
    }

    pub(crate) fn set_banner(&mut self, id: String, pixels: &[u8], size: (u32, u32)) {
        self.banner = Some((id, picture(pixels, size)));
    }

    /// What to load for the selected game, if that is another one than before.
    pub(crate) fn wanted_banner(&self) -> Option<Banner> {
        let game = self.selected().filter(|_| self.has_room)?;
        let is_shown = self.banner.as_ref().is_some_and(|(id, _)| *id == game.id);
        let (width, height) = self.layout.banner_size();
        let size = (width * self.scale, height * self.scale);
        let art = game.banner.clone()?;
        (!is_shown).then(|| Banner {
            id: game.id.clone(),
            art,
            size,
        })
    }

    /// Those with games.
    fn stores(&self) -> Vec<Store> {
        let has_games = |store: &Store| self.games.iter().any(|game| game.store == *store);
        Store::ALL.into_iter().filter(has_games).collect()
    }

    fn search(&mut self) {
        let query = self.query.trim().to_lowercase();
        let is_shown = |game: &Game| self.store.is_none_or(|store| game.store == store);
        self.results = (0..self.games.len())
            .filter(|&game| is_shown(&self.games[game]) && matches(&self.games[game], &query))
            .collect();
        // Within these two groups, those played last stay first.
        self.results
            .sort_by_key(|&game| !self.games[game].name.to_lowercase().starts_with(&query));
        self.grid.reset(self.results.len(), 0);
    }

    fn selected(&self) -> Option<&Game> {
        self.games.get(*self.results.get(self.grid.selected()?)?)
    }

    fn select_store(&mut self, store: Option<Store>) {
        self.store = store;
        self.search();
    }

    /// Returns the game to start.
    pub(crate) fn handle(&mut self, event: GameEvent) -> Option<&Game> {
        match event {
            GameEvent::Start(tile) => {
                return if self.grid.point_at(tile) {
                    self.selected()
                } else {
                    None
                };
            }
            GameEvent::Play => return self.selected(),
            GameEvent::Point(tile) => {
                self.grid.point_at(tile);
            }
            GameEvent::Scroll(rows) => self.grid.scroll(rows),
            GameEvent::Store(index) => {
                let store = index.checked_sub(1);
                self.select_store(store.and_then(|index| self.stores().get(index).copied()));
            }
        }
        None
    }

    /// Returns the game to start.
    pub(crate) fn press(&mut self, key: &GameKey) -> Option<&Game> {
        match key {
            GameKey::Grid(key) => {
                self.grid.press(*key)?;
                return self.selected();
            }
            GameKey::NextStore | GameKey::PreviousStore => {
                let stores: Vec<Option<Store>> = std::iter::once(None)
                    .chain(self.stores().into_iter().map(Some))
                    .collect();
                let current = stores.iter().position(|store| *store == self.store);
                let step = if *key == GameKey::NextStore {
                    1
                } else {
                    stores.len() - 1
                };
                self.select_store(stores[(current.unwrap_or(0) + step) % stores.len()]);
            }
            GameKey::Search(key) => {
                let old = self.query.clone();
                key.edit(&mut self.query);
                if self.query != old {
                    self.search();
                }
            }
        }
        None
    }

    pub(crate) fn show(&mut self, window: &GameCenter) {
        let visible = self.grid.visible();
        let selected = self.grid.selected();
        // Most games are from Steam, so only the others need to be told apart.
        let tells_store = self.store.is_none() && self.stores().len() > 1;
        let mut tiles = Vec::new();
        for position in visible {
            let game = &self.games[self.results[position]];
            let cover = self.covers.get(&game.id).cloned();
            let icon = if cover.is_some() {
                None
            } else {
                let load = || icons::load(&Icon::File(game.icon.clone()?), ICON * self.scale);
                self.icons
                    .entry(game.id.clone())
                    .or_insert_with(load)
                    .clone()
            };
            tiles.push(GameTile {
                name: game.name.as_str().into(),
                store: if tells_store && game.store != Store::Steam {
                    game.store.name().into()
                } else {
                    SharedString::default()
                },
                has_cover: cover.is_some(),
                cover: cover.unwrap_or_default(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                selected: selected == Some(position),
            });
        }
        window.set_tiles(models::update(window.get_tiles(), tiles));

        let stores = self.stores();
        let current = stores.iter().position(|store| Some(*store) == self.store);
        window.set_store(current.map_or(0, |index| index as i32 + 1));
        let names = std::iter::once("ALL").chain(stores.into_iter().map(Store::name));
        let names = names.map(SharedString::from).collect();
        window.set_stores(models::update(window.get_stores(), names));
        window.set_query(self.query.as_str().into());
        window.set_position(self.grid.position("").into());
        window.set_loading(self.is_loading);
        window.set_columns(self.grid.columns() as i32);
        window.set_first_row(self.grid.first_row() as i32);
        window.set_visible_rows(self.grid.visible_rows() as i32);
        window.set_all_rows(self.grid.rows() as i32);

        window.set_roomy(self.has_room);
        let game = self.selected();
        window.set_has_game(game.is_some());
        let banner = self
            .banner
            .as_ref()
            .filter(|(id, _)| game.is_some_and(|game| game.id == *id));
        window.set_has_banner(banner.is_some());
        if let Some((_, banner)) = banner {
            window.set_banner(banner.clone());
        }
        if let Some(game) = game {
            window.set_name(game.name.as_str().into());
            window.set_details(game.store.name().into());
            window.set_last_played(date_text(game.last_played).into());
            window.set_played(time_text(game.minutes).into());
            window.set_size(size_text(game.size).into());
        }
    }
}

pub(crate) fn connect(window: &GameCenter, emit: impl Fn(GameEvent) + Clone + 'static) {
    let on = |event: fn(usize) -> GameEvent| {
        let emit = emit.clone();
        move |index| {
            if let Ok(index) = usize::try_from(index) {
                emit(event(index));
            }
        }
    };
    window.on_started(on(GameEvent::Start));
    window.on_pointed(on(GameEvent::Point));
    window.on_select_store(on(GameEvent::Store));
    window.on_scrolled({
        let emit = emit.clone();
        move |rows| emit(GameEvent::Scroll(rows))
    });
    window.on_play(move || emit(GameEvent::Play));
}

fn picture(pixels: &[u8], (width, height): (u32, u32)) -> Image {
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        pixels, width, height,
    ))
}

/// Whether all words occur. Punctuation can be left out, as in "repo" for "R.E.P.O.".
fn matches(game: &Game, query: &str) -> bool {
    let name = game.name.to_lowercase();
    let plain: String = name
        .chars()
        .filter(|character| character.is_alphanumeric() || character.is_whitespace())
        .collect();
    query.split_whitespace().all(|word| {
        name.contains(word)
            || plain.contains(word)
            || game.keywords.iter().any(|keyword| keyword.contains(word))
    })
}

/// Empty if it was never played.
fn date_text(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .filter(|seconds| *seconds > 0)
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0))
        .map(|time| time.with_timezone(&Local).format("%d-%m-%Y").to_string())
        .unwrap_or_default()
}

fn time_text(minutes: u64) -> String {
    match minutes {
        0 => String::new(),
        1..120 => format!("{minutes} min"),
        _ => format!("{} h", minutes / 60),
    }
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0 => String::new(),
        1..1_000_000_000 => format!("{} MB", bytes.div_ceil(1_000_000)),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::games::tests::game;

    pub(crate) fn library() -> GameLibrary {
        let mut library = GameLibrary::default();
        library.open(Layout::Full, 1000, 1);
        let mut games = vec![
            game("Elite", Store::Epic, 9),
            game("R.E.P.O.", Store::Steam, 8),
            game("Star Citizen", Store::Other, 7),
        ];
        games.extend((0..30).map(|index| game(&format!("Game {index}"), Store::Steam, 0)));
        library.update(Update::Games(games));
        library
    }

    fn names(library: &GameLibrary) -> Vec<&str> {
        let results = library.results.iter();
        results
            .map(|&index| library.games[index].name.as_str())
            .collect()
    }

    fn write(library: &mut GameLibrary, text: &str) {
        library.press(&GameKey::Search(Key::DeleteAll));
        library.press(&GameKey::Search(Key::Text(text.into())));
    }

    #[test]
    fn size_fits_the_monitor() {
        let mut library = GameLibrary::default();
        assert_eq!(library.open(Layout::Full, 2060, 1), (1000, 1166));
        assert_eq!(library.open(Layout::Full, 980, 1), (1000, 962));
        assert!(library.has_room);
        // Without the banner.
        assert_eq!(library.open(Layout::Full, 500, 2), (1000, 332));
        assert!(!library.has_room && library.wanted_banner().is_none());
        assert_eq!(library.cover_size(), (256, 384));
        // Two rows next to the pointer, however much room there is.
        assert_eq!(library.open(Layout::AtPointer, 2060, 1), (580, 758));
        assert!(library.has_room);
        assert_eq!(Layout::Full.banner_size(), (968, 210));
        assert_eq!(library.layout.banner_size(), (548, 210));
        assert_eq!(library.grid.columns(), 4);
    }

    #[test]
    fn games_are_found_by_store_and_name() {
        let mut library = library();
        assert_eq!(names(&library).len(), 33);
        write(&mut library, "repo");
        assert_eq!(names(&library), ["R.E.P.O."]);
        write(&mut library, "citizen star");
        assert_eq!(names(&library), ["Star Citizen"]);
        write(&mut library, "e");
        // The first letter counts more than the date.
        assert_eq!(names(&library)[..2], ["Elite", "R.E.P.O."]);
        library.press(&GameKey::NextStore);
        assert_eq!(library.store, Some(Store::Steam));
        assert!(!names(&library).contains(&"Elite"));
        library.press(&GameKey::PreviousStore);
        library.press(&GameKey::PreviousStore);
        assert_eq!(
            (library.store, names(&library).len()),
            (Some(Store::Other), 1)
        );
        library.press(&GameKey::NextStore);
        assert_eq!(library.store, None);
        write(&mut library, "nothing");
        assert_eq!(library.press(&GameKey::Grid(GridKey::Pick)), None);
        assert_eq!(library.handle(GameEvent::Play), None);
    }

    #[test]
    fn selection_survives_an_update() {
        let mut library = library();
        library.handle(GameEvent::Point(2));
        let mut games = library.games.clone();
        games.insert(0, game("New", Store::Steam, 10));
        library.update(Update::Games(games.clone()));
        assert_eq!(library.selected().unwrap().name, "Star Citizen");
        // Unless it was only the first one.
        library.handle(GameEvent::Point(0));
        games.insert(0, game("Newer", Store::Steam, 11));
        library.update(Update::Games(games));
        assert_eq!(library.selected().unwrap().name, "Newer");
        // The store of the only games is gone.
        library.handle(GameEvent::Store(2));
        assert_eq!(library.store, Some(Store::Epic));
        library.update(Update::Games(vec![game("A", Store::Steam, 0)]));
        assert_eq!(names(&library), ["A"]);
    }

    #[test]
    fn facts_are_readable() {
        assert_eq!(
            [time_text(0), time_text(119), time_text(7799)],
            ["", "119 min", "129 h"]
        );
        assert_eq!(size_text(81_445_041_657), "81.4 GB");
        assert_eq!([size_text(0), size_text(5)], ["", "1 MB"]);
        assert_eq!(date_text(0), "");
        assert_eq!(date_text(1_798_238_804).len(), 10);
    }
}
