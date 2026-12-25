//! Remembers the latest values of a measurement for the graphs.

use std::collections::VecDeque;

/// How many seconds the graphs cover.
pub(crate) const SECONDS: usize = 61;

#[derive(Clone, Default)]
pub(crate) struct History(VecDeque<u64>);

impl History {
    /// Must be called once per second.
    pub(crate) fn push(&mut self, value: u64) {
        if self.0.len() == SECONDS {
            self.0.pop_front();
        }
        self.0.push_back(value);
    }

    pub(crate) fn max(&self) -> u64 {
        self.0.iter().copied().max().unwrap_or_default()
    }

    /// In percent of `full`. Always has the same length, so that the graph grows from the right.
    pub(crate) fn percent_of(&self, full: u64) -> Vec<i32> {
        let percent = |value: u64| 100.0 * value as f64 / full.max(1) as f64;
        std::iter::repeat_n(0, SECONDS - self.0.len())
            .chain(
                self.0
                    .iter()
                    .map(|value| percent(*value).round().min(100.0) as i32),
            )
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_stays_the_same() {
        let mut history = History::default();
        assert_eq!(history.percent_of(100), [0; SECONDS]);
        assert_eq!(history.max(), 0);
        history.push(7);
        assert_eq!(history.percent_of(100).len(), SECONDS);
        assert_eq!(history.percent_of(100).last(), Some(&7));
        for value in 0..2 * SECONDS as u64 {
            history.push(value);
        }
        assert_eq!(history.percent_of(100).len(), SECONDS);
        assert_eq!(history.max(), 2 * SECONDS as u64 - 1);
    }

    #[test]
    fn values_are_scaled() {
        let mut history = History::default();
        history.push(120);
        history.push(600);
        assert_eq!(history.percent_of(480)[SECONDS - 2..], [25, 100]);
        // Nothing is known about the scale.
        assert_eq!(history.percent_of(0).last(), Some(&100));
    }
}
