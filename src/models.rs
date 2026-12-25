//! Updates lists without rebuilding their elements.

use slint::{Model, ModelRc, VecModel};

/// Returns the list to show. It reuses `current`, because Slint would otherwise create all
/// elements again, which ends their animations and whatever the pointer is doing with them.
pub(crate) fn update<T: Clone + PartialEq + 'static>(
    current: ModelRc<T>,
    rows: Vec<T>,
) -> ModelRc<T> {
    let Some(model) = current.as_any().downcast_ref::<VecModel<T>>() else {
        return ModelRc::new(VecModel::from(rows));
    };
    while model.row_count() > rows.len() {
        model.remove(model.row_count() - 1);
    }
    for (index, row) in rows.into_iter().enumerate() {
        match model.row_data(index) {
            None => model.push(row),
            Some(old) if old != row => model.set_row_data(index, row),
            Some(_) => {}
        }
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_changed_in_place() {
        let first = update(ModelRc::default(), vec![1, 2, 3]);
        for rows in [vec![1, 5], vec![], vec![4, 5, 6, 7]] {
            let next = update(first.clone(), rows.clone());
            assert!(next == first, "the same list");
            assert_eq!(next.iter().collect::<Vec<_>>(), rows);
        }
    }
}
