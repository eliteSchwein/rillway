//! Searches emojis, and pastes them into the focused window.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::LazyLock,
    thread,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    EmojiPicker, EmojiTile,
    grid::{Grid, GridKey},
    hyprland,
    launcher::{self, Key},
    models,
};

/// Created by `scripts/make-emojis.py`, which describes the format.
const DATA: &str = include_str!("../emojis/emojis.tsv");
/// These sizes match `emojis.slint`.
const COLUMNS: usize = 10;
const WIDTH: u32 = 472;
const ROW_HEIGHT: u32 = 44;
/// Everything around the emojis.
const FRAME_HEIGHT: u32 = 182;
const MAX_ROWS: u32 = 8;
const MAX_RECENT: usize = 60;
const RECENT: &str = "Recently used";
const RECENT_SYMBOL: &str = "🕙";
/// In the order of the data.
const SYMBOLS: [&str; 8] = ["🙂", "🐯", "🍔", "⚽", "✈️", "💡", "⁉️", "🇺🇳"];
/// How long the compositor may take to give the keyboard back to the other window.
const FOCUS_TIME: Duration = Duration::from_millis(150);
/// Their windows paste with Shift, too. In lower case.
const TERMINALS: [&str; 8] = [
    "kitty",
    "foot",
    "footclient",
    "alacritty",
    "com.mitchellh.ghostty",
    "org.wezfurlong.wezterm",
    "org.kde.konsole",
    "xterm",
];

struct Emoji {
    text: &'static str,
    name: &'static str,
    /// In lower case, the name first.
    searched: Vec<String>,
    /// From light to dark, or empty.
    tones: Vec<&'static str>,
    category: usize,
}

impl Emoji {
    /// Tone 0 is the one without a color of the skin.
    fn toned(&self, tone: usize) -> &'static str {
        tone.checked_sub(1)
            .and_then(|tone| self.tones.get(tone).copied())
            .unwrap_or(self.text)
    }

    /// How well it fits, best first. Returns `None` unless every word is found.
    fn rank(&self, query: &str) -> Option<u8> {
        let name = self.searched.first()?;
        if name == query {
            return Some(0);
        }
        let starts = |text: &str, word: &str| {
            text.split(|character: char| !character.is_alphanumeric())
                .any(|part| part.starts_with(word))
        };
        let rank = |word: &str| {
            if starts(name, word) {
                Some(2)
            } else if self.searched.iter().any(|text| starts(text, word)) {
                Some(3)
            } else {
                self.searched
                    .iter()
                    .any(|text| text.contains(word))
                    .then_some(4)
            }
        };
        let worst = query
            .split_whitespace()
            .map(rank)
            .try_fold(0, |worst, rank| Some(worst.max(rank?)))?;
        Some(if name.starts_with(query) { 1 } else { worst })
    }
}

struct Catalog {
    categories: Vec<&'static str>,
    emojis: Vec<Emoji>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| Catalog::parse(DATA));

impl Catalog {
    fn parse(data: &'static str) -> Self {
        let mut categories = Vec::new();
        let mut emojis = Vec::new();
        for line in data.lines() {
            if let Some(category) = line.strip_prefix("# ") {
                categories.push(category);
                continue;
            }
            let mut fields = line.split('\t');
            let (Some(text), Some(name)) = (fields.next(), fields.next()) else {
                continue;
            };
            let keywords = fields.next().unwrap_or_default();
            emojis.push(Emoji {
                text,
                name,
                searched: std::iter::once(name)
                    .chain(keywords.split(", "))
                    .map(str::to_lowercase)
                    .collect(),
                tones: fields
                    .next()
                    .unwrap_or_default()
                    .split_whitespace()
                    .collect(),
                category: categories.len().saturating_sub(1),
            });
        }
        Self { categories, emojis }
    }

    fn find(&self, text: &str) -> Option<usize> {
        self.emojis.iter().position(|emoji| emoji.text == text)
    }
}

/// What is kept in a file.
#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
struct Memory {
    /// The latest first, without a color of the skin.
    recent: Vec<String>,
    tone: usize,
}

impl Memory {
    fn read(path: &Path) -> Option<Self> {
        serde_json::from_slice(&fs::read(path).ok()?).ok()
    }

    fn remember(&mut self, text: &str) {
        self.recent.retain(|old| old != text);
        self.recent.insert(0, text.to_owned());
        self.recent.truncate(MAX_RECENT);
    }
}

fn memory_file() -> Option<PathBuf> {
    Some(launcher::state_directory()?.join("emojis.json"))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum EmojiEvent {
    /// Contain the position among the visible emojis.
    Pick(usize),
    /// Collects it, to paste several at once.
    Add(usize),
    Point(usize),
    /// Contains the number of rows.
    Scroll(i32),
    /// Contains the position in the list. The recent ones come first.
    Category(usize),
    Tone(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EmojiKey {
    Grid(GridKey),
    Add,
    NextCategory,
    PreviousCategory,
    Search(Key),
}

impl EmojiKey {
    pub(crate) fn read(symbol: Keysym, text: Option<&str>, ctrl: bool) -> Option<Self> {
        Some(match (GridKey::read(symbol), symbol) {
            (Some(GridKey::Pick), _) if ctrl => Self::Add,
            (Some(key), _) => Self::Grid(key),
            (None, Keysym::Tab) => Self::NextCategory,
            (None, Keysym::ISO_Left_Tab) => Self::PreviousCategory,
            _ => Self::Search(Key::read(symbol, text, ctrl)?),
        })
    }
}

/// What the window shows.
pub(crate) struct Emojis {
    memory: Memory,
    /// Where to keep the memory, if anywhere.
    file: Option<PathBuf>,
    /// 0 for the recent ones.
    category: usize,
    query: String,
    /// The positions of the matching emojis.
    results: Vec<usize>,
    grid: Grid,
    collected: String,
}

impl Emojis {
    pub(crate) fn load() -> Self {
        Self::new(memory_file())
    }

    fn new(file: Option<PathBuf>) -> Self {
        Self {
            memory: file.as_deref().and_then(Memory::read).unwrap_or_default(),
            file,
            category: 0,
            query: String::new(),
            results: Vec::new(),
            grid: Grid::new(COLUMNS),
            collected: String::new(),
        }
    }

    /// Returns the size that fits into the given height.
    pub(crate) fn open(&mut self, height: u32) -> (u32, u32) {
        let rows = (height.saturating_sub(FRAME_HEIGHT) / ROW_HEIGHT).clamp(1, MAX_ROWS);
        self.grid.set_visible_rows(rows as usize);
        self.query.clear();
        self.collected.clear();
        self.category = 0;
        self.search();
        if self.results.is_empty() {
            self.select_category(1);
        }
        (WIDTH, FRAME_HEIGHT + rows * ROW_HEIGHT)
    }

    fn search(&mut self) {
        let query = self.query.trim().to_lowercase();
        let emojis = &CATALOG.emojis;
        self.results = if !query.is_empty() {
            let mut found: Vec<_> = emojis
                .iter()
                .enumerate()
                .filter_map(|(index, emoji)| Some((emoji.rank(&query)?, index)))
                .collect();
            found.sort_unstable();
            found.into_iter().map(|(_, index)| index).collect()
        } else if let Some(category) = self.category.checked_sub(1) {
            (0..emojis.len())
                .filter(|&index| emojis[index].category == category)
                .collect()
        } else {
            let recent = self.memory.recent.iter();
            recent.filter_map(|text| CATALOG.find(text)).collect()
        };
        self.grid.reset(self.results.len(), 0);
    }

    fn select_category(&mut self, category: usize) {
        self.category = category.min(CATALOG.categories.len());
        self.query.clear();
        self.search();
    }

    fn selected(&self) -> Option<&'static Emoji> {
        CATALOG
            .emojis
            .get(*self.results.get(self.grid.selected()?)?)
    }

    /// Adds the selected emoji to what will be pasted.
    fn collect(&mut self) {
        if let Some(emoji) = self.selected() {
            self.collected.push_str(emoji.toned(self.memory.tone));
            // The list only changes when it opens again, to keep the others in their place.
            self.memory.remember(emoji.text);
            self.save();
        }
    }

    /// Returns what to paste.
    fn take(&mut self) -> Option<String> {
        self.collect();
        Some(std::mem::take(&mut self.collected)).filter(|text| !text.is_empty())
    }

    fn save(&self) {
        if let Some(file) = &self.file
            && let Err(error) = launcher::replace_json(file, &self.memory)
        {
            eprintln!("rillway: could not remember the emojis: {error}");
        }
    }

    /// Returns what to paste.
    pub(crate) fn handle(&mut self, event: EmojiEvent) -> Option<String> {
        match event {
            EmojiEvent::Pick(tile) => {
                if self.grid.point_at(tile) {
                    return self.take();
                }
            }
            EmojiEvent::Add(tile) => {
                if self.grid.point_at(tile) {
                    self.collect();
                }
            }
            EmojiEvent::Point(tile) => {
                self.grid.point_at(tile);
            }
            EmojiEvent::Scroll(rows) => self.grid.scroll(rows),
            EmojiEvent::Category(category) => self.select_category(category),
            EmojiEvent::Tone(tone) => {
                self.memory.tone = tone;
                self.save();
            }
        }
        None
    }

    /// The same for keys.
    pub(crate) fn press(&mut self, key: &EmojiKey) -> Option<String> {
        // The recent ones come in addition.
        let count = CATALOG.categories.len() + 1;
        match key {
            EmojiKey::Grid(key) => {
                if *key == GridKey::Pick {
                    return self.take();
                }
                self.grid.press(*key);
            }
            EmojiKey::Add => self.collect(),
            EmojiKey::NextCategory => self.select_category((self.category + 1) % count),
            EmojiKey::PreviousCategory => {
                self.select_category((self.category + count - 1) % count);
            }
            EmojiKey::Search(key) => {
                let old = self.query.clone();
                key.edit(&mut self.query);
                if self.query != old {
                    self.search();
                }
            }
        }
        None
    }

    pub(crate) fn show(&self, window: &EmojiPicker) {
        let selected = self.grid.selected();
        let tiles = self
            .grid
            .visible()
            .map(|position| {
                let emoji = &CATALOG.emojis[self.results[position]];
                EmojiTile {
                    emoji: emoji.toned(self.memory.tone).into(),
                    name: emoji.name.into(),
                    selected: selected == Some(position),
                }
            })
            .collect();
        window.set_tiles(models::update(window.get_tiles(), tiles));
        let list = |first: &str, others: &[&str]| {
            let all = std::iter::once(&first).chain(others);
            all.map(|text| (*text).into()).collect()
        };
        let categories = list(RECENT, &CATALOG.categories);
        window.set_categories(models::update(window.get_categories(), categories));
        let symbols = list(RECENT_SYMBOL, &SYMBOLS);
        window.set_symbols(models::update(window.get_symbols(), symbols));
        let is_searching = !self.query.trim().is_empty();
        window.set_category(if is_searching {
            -1
        } else {
            self.category as i32
        });
        window.set_tone(self.memory.tone as i32);
        window.set_query(self.query.as_str().into());
        window.set_name(self.selected().map_or("", |emoji| emoji.name).into());
        window.set_collected(self.collected.as_str().into());
        window.set_first_row(self.grid.first_row() as i32);
        window.set_visible_rows(self.grid.visible_rows() as i32);
        window.set_all_rows(self.grid.rows() as i32);
    }
}

pub(crate) fn connect(window: &EmojiPicker, emit: impl Fn(EmojiEvent) + Clone + 'static) {
    let on = |event: fn(usize) -> EmojiEvent| {
        let emit = emit.clone();
        move |index| {
            if let Ok(index) = usize::try_from(index) {
                emit(event(index));
            }
        }
    };
    window.on_picked(on(EmojiEvent::Pick));
    window.on_added(on(EmojiEvent::Add));
    window.on_pointed(on(EmojiEvent::Point));
    window.on_select_category(on(EmojiEvent::Category));
    window.on_select_tone(on(EmojiEvent::Tone));
    window.on_scrolled(move |rows| emit(EmojiEvent::Scroll(rows)));
}

/// Pastes what was just copied into the window that gets the keyboard back. Without `wtype`,
/// it only stays copied.
pub(crate) fn paste() {
    if !launcher::is_installed("wtype") {
        return;
    }
    let result = thread::Builder::new().name("paste emoji".into()).spawn(|| {
        thread::sleep(FOCUS_TIME);
        let class = hyprland::focused_class().unwrap_or_default();
        if let Err(error) = press_paste(&class) {
            eprintln!("rillway: could not paste the emoji: {error}");
        }
    });
    if let Err(error) = result {
        eprintln!("rillway: could not paste the emoji: {error}");
    }
}

fn press_paste(class: &str) -> io::Result<()> {
    let status = Command::new("wtype")
        .args(paste_keys(class))
        .stdin(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("wtype: {status}")))
    }
}

fn paste_keys(class: &str) -> &'static [&'static str] {
    if TERMINALS.contains(&class.to_lowercase().as_str()) {
        &[
            "-M", "ctrl", "-M", "shift", "-k", "v", "-m", "shift", "-m", "ctrl",
        ]
    } else {
        &["-M", "ctrl", "-k", "v", "-m", "ctrl"]
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::env;

    use super::*;

    /// Remembers nothing, so that tests do not depend on the user.
    pub(crate) fn emojis() -> Emojis {
        Emojis::new(None)
    }

    fn found(emojis: &mut Emojis, query: &str) -> Vec<&'static str> {
        emojis.query = query.into();
        emojis.search();
        let results = emojis.results.iter();
        results.map(|&index| CATALOG.emojis[index].text).collect()
    }

    #[test]
    fn data_is_complete() {
        assert_eq!(CATALOG.categories.len(), SYMBOLS.len());
        assert!(CATALOG.emojis.len() > 1800);
        for emoji in &CATALOG.emojis {
            assert!(!emoji.text.is_empty() && !emoji.name.is_empty());
            assert!([0, 5].contains(&emoji.tones.len()), "{}", emoji.name);
        }
        for category in 0..SYMBOLS.len() {
            let mut emojis = CATALOG.emojis.iter();
            assert!(emojis.any(|emoji| emoji.category == category));
        }
        // It begins with the sign that also starts a category.
        assert!(CATALOG.find("#️⃣").is_some());
    }

    #[test]
    fn best_matches_come_first() {
        let mut emojis = emojis();
        assert_eq!(found(&mut emojis, "Red Heart ")[0], "❤️");
        assert_eq!(found(&mut emojis, "fire")[0], "🔥");
        assert_eq!(found(&mut emojis, "+1"), ["👍"]);
        // In any order.
        assert_eq!(found(&mut emojis, "austria flag"), ["🇦🇹"]);
        assert!(found(&mut emojis, "xyzzy").is_empty());
        assert_eq!(emojis.press(&EmojiKey::Grid(GridKey::Pick)), None);
    }

    #[test]
    fn several_can_be_collected_in_the_chosen_tone() {
        let mut emojis = emojis();
        assert_eq!(emojis.open(1000), (WIDTH, 182 + 8 * 44));
        // Nothing was used yet.
        assert_eq!(emojis.category, 1);
        emojis.handle(EmojiEvent::Tone(5));
        found(&mut emojis, "thumbs up");
        assert_eq!(emojis.press(&EmojiKey::Add), None);
        found(&mut emojis, "fire");
        let picked = emojis.press(&EmojiKey::Grid(GridKey::Pick));
        assert_eq!(picked.as_deref(), Some("👍🏿🔥"));
        assert_eq!(emojis.memory.recent, ["🔥", "👍"]);

        assert_eq!(emojis.open(10), (WIDTH, 182 + 44));
        assert_eq!(emojis.category, 0);
        assert_eq!(emojis.handle(EmojiEvent::Pick(1)).as_deref(), Some("👍🏿"));
        assert_eq!(emojis.memory.recent, ["👍", "🔥"]);
        assert_eq!(emojis.handle(EmojiEvent::Pick(9)), None);
    }

    #[test]
    fn categories_go_around_and_end_the_search() {
        let mut emojis = emojis();
        emojis.open(1000);
        found(&mut emojis, "cat");
        emojis.press(&EmojiKey::PreviousCategory);
        assert_eq!((emojis.category, emojis.query.as_str()), (0, ""));
        emojis.press(&EmojiKey::PreviousCategory);
        assert_eq!(emojis.category, 8);
        emojis.press(&EmojiKey::NextCategory);
        assert_eq!(emojis.category, 0);
    }

    #[test]
    fn keys_are_read() {
        let read = |symbol, text, ctrl| EmojiKey::read(symbol, text, ctrl);
        let pick = Some(EmojiKey::Grid(GridKey::Pick));
        assert_eq!(read(Keysym::Return, None, false), pick);
        assert_eq!(read(Keysym::Return, None, true), Some(EmojiKey::Add));
        assert_eq!(read(Keysym::Tab, None, false), Some(EmojiKey::NextCategory));
        assert_eq!(
            read(Keysym::a, Some("a"), false),
            Some(EmojiKey::Search(Key::Text("a".into())))
        );
    }

    #[test]
    fn recent_ones_and_the_tone_are_kept() -> io::Result<()> {
        let directory = env::temp_dir().join(format!("rillway-emojis-{}", std::process::id()));
        let file = directory.join("emojis.json");
        let mut emojis = Emojis::new(Some(file.clone()));
        for emoji in &CATALOG.emojis[..=MAX_RECENT] {
            emojis.memory.remember(emoji.text);
        }
        emojis.handle(EmojiEvent::Tone(2));
        let again = Emojis::new(Some(file.clone()));
        assert_eq!(again.memory, emojis.memory);
        assert_eq!(again.memory.recent.len(), MAX_RECENT);
        assert_eq!(again.memory.recent[0], CATALOG.emojis[MAX_RECENT].text);
        // A damaged file is the same as none.
        fs::write(&file, "{")?;
        assert_eq!(Emojis::new(Some(file)).memory, Memory::default());
        fs::remove_dir_all(directory)
    }

    #[test]
    fn terminals_paste_with_shift() {
        assert!(paste_keys("Alacritty").contains(&"shift"));
        assert!(!paste_keys("firefox").contains(&"shift"));
        assert!(!paste_keys("").contains(&"shift"));
    }
}
