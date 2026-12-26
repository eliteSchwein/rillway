use std::sync::mpsc::Sender;

use slint::{Image, ModelRc, SharedString};

use crate::{
    MenuRow, TopBar, TrayEntry, TrayItem, TrayMenu, TrayWindow, icons, models,
    tray::{Item, Menu, MenuEntry, Request},
};

/// Matches the icon size in `top-bar.slint`.
pub(crate) const ICON_SIZE: u32 = 18;
pub(crate) const MENU_WIDTH: u32 = 260;
const HEADER_HEIGHT: u32 = 30;
const ROW_HEIGHT: u32 = 28;
const SEPARATOR_HEIGHT: u32 = 9;
/// The space around the rows.
const PADDING: u32 = 6;

/// `set_anchor` receives the middle of the icon that was used last, where its menu belongs.
pub(crate) fn connect(
    bar: &TopBar,
    requests: &Sender<Request>,
    set_anchor: impl Fn(f32) + Clone + 'static,
) {
    let send = {
        let requests = requests.clone();
        move |request| {
            if requests.send(request).is_err() {
                eprintln!("rillway: the tray has stopped");
            }
        }
    };
    let on_icon = |request: fn(String) -> Request| {
        let (send, set_anchor) = (send.clone(), set_anchor.clone());
        move |address: SharedString, middle| {
            set_anchor(middle);
            send(request(address.into()));
        }
    };
    bar.on_tray_activate(on_icon(Request::Activate));
    bar.on_tray_menu(on_icon(Request::OpenMenu));
    bar.on_tray_activate_secondary(move |address| {
        send(Request::ActivateSecondary(address.into()));
    });
}

fn load_icon(item: &Item, scale: u32) -> Option<Image> {
    let icon = item.icon.as_ref()?;
    icons::load(icon, ICON_SIZE * scale)
}

/// Icons with a hidden ID are only in the window behind the arrow.
pub(crate) fn show_items(bar: &TopBar, items: &[Item], hidden: &[String], scale: u32) {
    let is_hidden = |item: &&Item| hidden.contains(&item.id);
    let shown: Vec<TrayItem> = items
        .iter()
        .filter(|item| !is_hidden(item))
        .map(|item| {
            let icon = load_icon(item, scale);
            TrayItem {
                address: item.address.as_str().into(),
                title: item.title.as_str().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                attention: item.attention,
            }
        })
        .collect();
    bar.set_has_hidden_tray(shown.len() < items.len());
    bar.set_tray_attention(items.iter().filter(is_hidden).any(|item| item.attention));
    bar.set_tray(ModelRc::from(shown.as_slice()));
}

/// The icons that are hidden, and those after the ones that fit into the bar.
pub(crate) fn outside_bar<'a>(items: &'a [Item], hidden: &[String], room: usize) -> Vec<&'a Item> {
    let mut in_bar = 0;
    items
        .iter()
        .filter(|item| {
            if hidden.contains(&item.id) {
                return true;
            }
            in_bar += 1;
            in_bar > room
        })
        .collect()
}

const COLUMNS: u32 = 5;
const CELL: u32 = 36;

pub(crate) fn window_size(count: usize) -> (u32, u32) {
    let rows = (count as u32).div_ceil(COLUMNS);
    (
        COLUMNS * CELL + 2 * PADDING,
        HEADER_HEIGHT + rows * CELL + 2 * PADDING,
    )
}

pub(crate) fn show_window(window: &TrayWindow, items: &[&Item], scale: u32) {
    let entries = items
        .iter()
        .map(|item| {
            let icon = load_icon(item, scale);
            TrayEntry {
                title: item.title.as_str().into(),
                has_icon: icon.is_some(),
                icon: icon.unwrap_or_default(),
                attention: item.attention,
            }
        })
        .collect();
    window.set_columns(COLUMNS as i32);
    window.set_cell(CELL as f32);
    window.set_header_height(HEADER_HEIGHT as f32);
    window.set_margin(PADDING as f32);
    window.set_entries(models::update(window.get_entries(), entries));
}

/// Hides an icon, or shows it again. Applications that are not running keep their setting.
pub(crate) fn toggle(hidden: &[String], id: &str) -> Vec<String> {
    let mut hidden = hidden.to_vec();
    if hidden.iter().any(|known| known == id) {
        hidden.retain(|known| known != id);
    } else {
        hidden.push(id.to_owned());
    }
    hidden
}

/// An open menu and the submenus that lead to the visible level.
pub(crate) struct MenuView {
    menu: Menu,
    path: Vec<usize>,
}

impl MenuView {
    pub(crate) fn new(menu: Menu) -> Self {
        Self {
            menu,
            path: Vec::new(),
        }
    }

    pub(crate) fn address(&self) -> &str {
        &self.menu.address
    }

    /// The title and entries of the visible level.
    fn level(&self) -> (&str, &[MenuEntry]) {
        let mut level = (self.menu.title.as_str(), self.menu.entries.as_slice());
        for &index in &self.path {
            if let Some(MenuEntry::Action {
                label, children, ..
            }) = level.1.get(index)
            {
                level = (label, children);
            }
        }
        level
    }

    /// Enters a submenu, or returns the request for a final choice.
    pub(crate) fn select(&mut self, index: usize) -> Option<Request> {
        match self.level().1.get(index)? {
            MenuEntry::Action { id, children, .. } if children.is_empty() => {
                Some(Request::SelectEntry {
                    address: self.menu.address.clone(),
                    id: *id,
                })
            }
            MenuEntry::Action { .. } => {
                self.path.push(index);
                None
            }
            MenuEntry::Separator => None,
        }
    }

    pub(crate) fn back(&mut self) {
        self.path.pop();
    }

    pub(crate) fn height(&self) -> u32 {
        let rows: u32 = self
            .level()
            .1
            .iter()
            .map(|entry| match entry {
                MenuEntry::Separator => SEPARATOR_HEIGHT,
                MenuEntry::Action { .. } => ROW_HEIGHT,
            })
            .sum();
        HEADER_HEIGHT + rows + 2 * PADDING
    }

    pub(crate) fn show(&self, window: &TrayMenu) {
        let (title, entries) = self.level();
        let rows: Vec<MenuRow> = entries
            .iter()
            .map(|entry| match entry {
                MenuEntry::Separator => MenuRow {
                    separator: true,
                    ..MenuRow::default()
                },
                MenuEntry::Action {
                    label,
                    enabled,
                    checked,
                    children,
                    ..
                } => MenuRow {
                    label: label.as_str().into(),
                    enabled: *enabled,
                    separator: false,
                    checkable: checked.is_some(),
                    checked: *checked == Some(true),
                    submenu: !children.is_empty(),
                },
            })
            .collect();
        window.set_header_height(HEADER_HEIGHT as f32);
        window.set_margin(PADDING as f32);
        window.set_row_height(ROW_HEIGHT as f32);
        window.set_separator_height(SEPARATOR_HEIGHT as f32);
        window.set_menu_title(title.into());
        window.set_nested(!self.path.is_empty());
        window.set_rows(ModelRc::from(rows.as_slice()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(id: i32, children: Vec<MenuEntry>) -> MenuEntry {
        MenuEntry::Action {
            id,
            label: format!("Entry {id}"),
            enabled: true,
            checked: None,
            children,
        }
    }

    #[test]
    fn submenus_can_be_entered_and_left() {
        let mut view = MenuView::new(Menu {
            address: ":1.5/item".into(),
            title: "App".into(),
            entries: vec![
                action(1, Vec::new()),
                MenuEntry::Separator,
                action(2, vec![action(3, Vec::new())]),
            ],
        });
        let choice = |id| {
            Some(Request::SelectEntry {
                address: ":1.5/item".into(),
                id,
            })
        };
        let root_height = view.height();
        assert_eq!(view.select(0), choice(1));
        assert_eq!(view.select(1), None);
        assert_eq!(view.select(9), None);
        assert_eq!(view.level().0, "App");

        assert_eq!(view.select(2), None);
        assert_eq!(view.level().0, "Entry 2");
        assert!(view.height() < root_height);
        assert_eq!(view.select(0), choice(3));

        view.back();
        view.back();
        assert_eq!(view.level().0, "App");
    }
}
