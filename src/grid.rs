//! Which tile of a grid is selected, and which rows are visible.

use std::ops::Range;

use smithay_client_toolkit::seat::keyboard::Keysym;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GridKey {
    /// Contains the number of tiles.
    Move(i32),
    MoveRows(i32),
    First,
    Last,
    Pick,
}

impl GridKey {
    pub(crate) fn read(symbol: Keysym) -> Option<Self> {
        Some(match symbol {
            Keysym::Left | Keysym::KP_Left => Self::Move(-1),
            Keysym::Right | Keysym::KP_Right => Self::Move(1),
            Keysym::Up | Keysym::KP_Up => Self::MoveRows(-1),
            Keysym::Down | Keysym::KP_Down => Self::MoveRows(1),
            Keysym::Page_Up | Keysym::KP_Page_Up => Self::MoveRows(-3),
            Keysym::Page_Down | Keysym::KP_Page_Down => Self::MoveRows(3),
            Keysym::Home | Keysym::KP_Home => Self::First,
            Keysym::End | Keysym::KP_End => Self::Last,
            Keysym::Return | Keysym::KP_Enter => Self::Pick,
            _ => return None,
        })
    }
}

pub(crate) struct Grid {
    columns: usize,
    count: usize,
    selected: usize,
    first_row: usize,
    visible_rows: usize,
}

impl Default for Grid {
    fn default() -> Self {
        Self::new(Self::COLUMNS)
    }
}

impl Grid {
    /// Unless there is a reason for another number.
    pub(crate) const COLUMNS: usize = 4;

    pub(crate) fn new(columns: usize) -> Self {
        Self {
            columns,
            count: 0,
            selected: 0,
            first_row: 0,
            visible_rows: 0,
        }
    }

    pub(crate) fn set_columns(&mut self, columns: usize) {
        self.columns = columns;
    }

    pub(crate) fn set_visible_rows(&mut self, rows: usize) {
        self.visible_rows = rows;
    }

    /// Changes the number of tiles, and selects one of them.
    pub(crate) fn reset(&mut self, count: usize, selected: usize) {
        self.count = count;
        self.select(selected);
    }

    pub(crate) fn select(&mut self, index: usize) {
        self.selected = index.min(self.count.saturating_sub(1));
        let row = self.selected / self.columns;
        // No row is visible before the window opens for the first time.
        let last_first = (row + 1).saturating_sub(self.visible_rows.max(1));
        self.first_row = self.first_row.clamp(last_first, row);
    }

    pub(crate) fn scroll(&mut self, rows: i32) {
        let hidden = self.rows().saturating_sub(self.visible_rows);
        self.first_row = add(self.first_row, rows).min(hidden);
    }

    /// Selects one of the visible tiles. Returns whether it exists.
    pub(crate) fn point_at(&mut self, tile: usize) -> bool {
        let index = self.first_row * self.columns + tile;
        let exists = index < self.count;
        if exists {
            self.selected = index;
        }
        exists
    }

    /// Returns the selected tile if it was picked.
    pub(crate) fn press(&mut self, key: GridKey) -> Option<usize> {
        match key {
            GridKey::Move(tiles) => self.select(add(self.selected, tiles)),
            GridKey::MoveRows(rows) => {
                let index = add(self.selected, rows * self.columns as i32);
                // Stays in its column at the top, and reaches the last tile at the bottom.
                if rows > 0 || self.selected >= self.columns {
                    self.select(index);
                }
            }
            GridKey::First => self.select(0),
            GridKey::Last => self.select(usize::MAX),
            GridKey::Pick => return self.selected(),
        }
        None
    }

    /// Returns `None` if there are no tiles.
    pub(crate) fn selected(&self) -> Option<usize> {
        (self.selected < self.count).then_some(self.selected)
    }

    pub(crate) fn visible(&self) -> Range<usize> {
        let start = (self.first_row * self.columns).min(self.count);
        start..(start + self.visible_rows * self.columns).min(self.count)
    }

    pub(crate) fn columns(&self) -> usize {
        self.columns
    }

    pub(crate) fn first_row(&self) -> usize {
        self.first_row
    }

    pub(crate) fn visible_rows(&self) -> usize {
        self.visible_rows
    }

    pub(crate) fn rows(&self) -> usize {
        self.count.div_ceil(self.columns)
    }

    /// Such as `3 / 12`, or the given text if there are no tiles.
    pub(crate) fn position(&self, empty: &str) -> String {
        self.selected().map_or_else(
            || empty.to_owned(),
            |selected| format!("{} / {}", selected + 1, self.count),
        )
    }
}

fn add(value: usize, change: i32) -> usize {
    let amount = change.unsigned_abs() as usize;
    if change < 0 {
        value.saturating_sub(amount)
    } else {
        value.saturating_add(amount)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_moves_and_stays_visible() {
        let mut grid = Grid::default();
        grid.set_visible_rows(3);
        grid.reset(19, 0);
        assert_eq!(grid.press(GridKey::MoveRows(-1)), None);
        assert_eq!(grid.selected, 0);
        grid.press(GridKey::MoveRows(3));
        assert_eq!((grid.selected, grid.first_row), (12, 1));
        grid.press(GridKey::MoveRows(3));
        // There is nothing further down.
        assert_eq!((grid.selected, grid.first_row), (18, 2));
        assert_eq!(grid.visible(), 8..19);
        grid.press(GridKey::First);
        assert_eq!((grid.selected, grid.first_row), (0, 0));
        grid.scroll(9);
        assert_eq!(grid.first_row, 2);
        // The last row is not full.
        assert!(!grid.point_at(11));
        assert_eq!(grid.selected, 0);
        assert!(grid.point_at(1));
        assert_eq!(grid.press(GridKey::Pick), Some(9));
        assert_eq!(grid.position("NONE"), "10 / 19");
    }

    #[test]
    fn nothing_can_be_picked_in_an_empty_grid() {
        let mut grid = Grid::default();
        grid.reset(9, 8);
        assert_eq!(grid.visible(), 8..8);
        grid.set_visible_rows(2);
        grid.select(8);
        grid.reset(0, 0);
        assert_eq!(grid.press(GridKey::Pick), None);
        assert!(!grid.point_at(0));
        assert_eq!(grid.visible(), 0..0);
        assert_eq!(grid.position("NONE"), "NONE");
    }
}
