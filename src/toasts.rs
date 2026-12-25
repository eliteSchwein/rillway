//! The notifications that are shown on the screen when they arrive.

use std::{rc::Rc, time::Duration, time::Instant};

use crate::{
    ToastWindow, models,
    notifications::{Entry, History, Key, Reply, Timeout, update_rows},
    panel::Reveal,
};

/// The width of the window, and how high it can get.
pub(crate) const SIZE: (u32, u32) = (400, 760);
/// More would cover too much of the screen. The others are in the notification center.
const MAX_VISIBLE: usize = 4;
/// The line that shows the remaining time does not need every frame.
const STEP: Duration = Duration::from_millis(50);
/// How long they stay at least after the pointer has left them.
const AFTER_HOVER: Duration = Duration::from_secs(2);

struct Toast {
    entry: Rc<Entry>,
    /// `None` if it stays until it is closed.
    remaining: Option<Duration>,
    total: Duration,
    reveal: Reveal,
}

impl Toast {
    fn restart(&mut self) {
        self.remaining = match self.entry.timeout() {
            Timeout::Never => None,
            Timeout::After(time) => Some(time),
        };
        self.total = self.remaining.unwrap_or_default();
    }
}

/// Newest first.
#[derive(Default)]
pub(crate) struct Toasts {
    toasts: Vec<Toast>,
    updated: Option<Instant>,
}

impl Toasts {
    pub(crate) fn is_empty(&self) -> bool {
        self.toasts.is_empty()
    }

    /// Shows a notification, or replaces the previous version of it.
    pub(crate) fn add(&mut self, entry: Rc<Entry>) {
        let is_same = |toast: &&mut Toast| toast.reveal.is_open() && toast.entry.key == entry.key;
        if let Some(toast) = self.toasts.iter_mut().find(is_same) {
            toast.entry = entry;
            toast.restart();
            return;
        }
        let mut toast = Toast {
            entry,
            remaining: None,
            total: Duration::ZERO,
            reveal: Reveal::open(),
        };
        toast.restart();
        self.toasts.insert(0, toast);

        let open = || self.toasts.iter().filter(|toast| toast.reveal.is_open());
        if open().count() > MAX_VISIBLE {
            // The oldest one makes room, but rather one that would disappear anyway.
            let key = open()
                .rev()
                .find(|toast| toast.remaining.is_some())
                .or(open().next_back())
                .map(|toast| toast.entry.key.clone());
            if let Some(key) = key {
                self.remove(&key);
            }
        }
    }

    /// Returns `None` for those that are already disappearing.
    pub(crate) fn get(&self, index: usize) -> Option<Rc<Entry>> {
        let toast = self.toasts.get(index)?;
        toast.reveal.is_open().then(|| toast.entry.clone())
    }

    pub(crate) fn remove(&mut self, key: &Key) {
        for toast in &mut self.toasts {
            if toast.entry.key == *key && toast.reveal.is_open() {
                toast.reveal.close();
            }
        }
    }

    /// Hides all of them, or only those that are not critical.
    pub(crate) fn hide(&mut self, critical: bool) {
        for toast in &mut self.toasts {
            if (critical || !toast.entry.is_critical()) && toast.reveal.is_open() {
                toast.reveal.close();
            }
        }
    }

    /// Lets the time pass, except for the remaining time while `is_paused`. Returns whether the
    /// list has changed, and the notifications whose time is up.
    pub(crate) fn advance(&mut self, now: Instant, is_paused: bool) -> (bool, Vec<Rc<Entry>>) {
        let elapsed = self
            .updated
            .replace(now)
            .map_or(Duration::ZERO, |updated| now.duration_since(updated));
        let mut expired = Vec::new();
        for toast in &mut self.toasts {
            if toast.reveal.is_moving() {
                toast.reveal.advance(now);
            }
            let Some(remaining) = &mut toast.remaining else {
                continue;
            };
            if is_paused {
                *remaining = (*remaining).max(AFTER_HOVER.min(toast.total));
            } else if toast.reveal.is_open() {
                *remaining = remaining.saturating_sub(elapsed);
                if remaining.is_zero() {
                    toast.reveal.close();
                    expired.push(toast.entry.clone());
                }
            }
        }
        let count = self.toasts.len();
        self.toasts
            .retain(|toast| toast.reveal.is_open() || toast.reveal.is_moving());
        if self.toasts.is_empty() {
            self.updated = None;
        }
        (self.toasts.len() != count, expired)
    }

    /// How long to wait before `advance` has something to do.
    pub(crate) fn next_step(&self, is_paused: bool) -> Option<Duration> {
        if self.toasts.iter().any(|toast| toast.reveal.is_moving()) {
            return Some(crate::panel::ANIMATION_STEP);
        }
        let is_counting = self.toasts.iter().any(|toast| toast.remaining.is_some());
        (is_counting && !is_paused).then_some(STEP)
    }

    pub(crate) fn show(&self, window: &ToastWindow, history: &History, reply: Option<&Reply>) {
        let entries = self.toasts.iter().map(|toast| (&*toast.entry, false));
        window.set_notifications(update_rows(
            window.get_notifications(),
            entries,
            history,
            reply,
        ));
        self.show_progress(window);
    }

    /// Shows only what changes all the time.
    pub(crate) fn show_progress(&self, window: &ToastWindow) {
        let reveals = self.toasts.iter().map(|toast| toast.reveal.visible());
        window.set_reveals(models::update(window.get_reveals(), reveals.collect()));
        let remaining = self.toasts.iter().map(|toast| {
            toast.remaining.map_or(0.0, |remaining| {
                remaining.div_duration_f32(toast.total.max(STEP))
            })
        });
        window.set_remaining(models::update(window.get_remaining(), remaining.collect()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::tests::entry;

    fn summaries(toasts: &Toasts) -> Vec<String> {
        (0..toasts.toasts.len())
            .filter_map(|index| toasts.get(index))
            .map(|entry| entry.summary().to_owned())
            .collect()
    }

    const NORMAL: Timeout = Timeout::After(Duration::from_secs(6));

    #[test]
    fn time_only_runs_out_without_a_pause() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut toasts = Toasts::default();
        toasts.add(entry(1, "short", NORMAL));
        toasts.add(entry(2, "stays", Timeout::Never));
        toasts.advance(at(0), false);
        assert_eq!(toasts.advance(at(5), false).1.len(), 0);
        assert_eq!(toasts.next_step(false), Some(STEP));
        assert_eq!(toasts.next_step(true), None);
        // The pointer rests on them for a long time.
        assert_eq!(toasts.advance(at(100), true).1.len(), 0);
        assert_eq!(toasts.advance(at(101), false).1.len(), 0);
        let (_, expired) = toasts.advance(at(103), false);
        assert_eq!(expired.len(), 1);
        assert_eq!(summaries(&toasts), ["stays"]);
        // Folds up before it is gone.
        assert!(!toasts.advance(at(103), false).0);
        assert!(toasts.advance(at(104), false).0);
        toasts.hide(true);
        toasts.advance(at(105), false);
        toasts.advance(at(106), false);
        assert!(toasts.is_empty());
        assert_eq!(toasts.next_step(false), None);
    }

    #[test]
    fn new_versions_replace_the_old_one() {
        let start = Instant::now();
        let mut toasts = Toasts::default();
        toasts.add(entry(1, "10%", NORMAL));
        toasts.advance(start, false);
        toasts.advance(start + Duration::from_secs(5), false);
        toasts.add(entry(1, "20%", NORMAL));
        assert_eq!(summaries(&toasts), ["20%"]);
        let (_, expired) = toasts.advance(start + Duration::from_secs(10), false);
        assert!(expired.is_empty(), "its time starts again");
    }

    #[test]
    fn those_that_stay_are_the_last_to_make_room() {
        let mut toasts = Toasts::default();
        toasts.add(entry(1, "critical", Timeout::Never));
        for id in 2..=5 {
            toasts.add(entry(id, &id.to_string(), NORMAL));
        }
        assert_eq!(summaries(&toasts), ["5", "4", "3", "critical"]);
        toasts.remove(&entry(4, "", NORMAL).key);
        assert_eq!(summaries(&toasts), ["5", "3", "critical"]);
        let mut toasts = Toasts::default();
        for id in 1..=5 {
            toasts.add(entry(id, &id.to_string(), Timeout::Never));
        }
        assert_eq!(summaries(&toasts), ["5", "4", "3", "2"]);
    }
}
