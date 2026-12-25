//! Shows a month and the events of the selected day.

use chrono::{Datelike, Days, Local, Months, NaiveDate, Weekday};
use smithay_client_toolkit::seat::keyboard::Keysym;

use crate::{
    CalendarDay, CalendarEntry, CalendarWindow,
    agenda::{Event, Request},
    models,
};

/// Has room for some events. The frame is only as high as needed.
pub(crate) const SIZE: (u32, u32) = (440, 620);
/// Six weeks, so that every month fits and the height stays the same.
const VISIBLE_DAYS: u64 = 42;
const MAX_ENTRIES: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CalendarEvent {
    /// Shows a later month, or an earlier one if negative.
    Turn(i32),
    /// Selects a later day, or an earlier one if negative.
    Move(i32),
    /// Contains the position among the visible days.
    Select(u32),
    Today,
}

impl CalendarEvent {
    pub(crate) fn read(symbol: Keysym) -> Option<Self> {
        Some(match symbol {
            Keysym::Left | Keysym::KP_Left => Self::Move(-1),
            Keysym::Right | Keysym::KP_Right => Self::Move(1),
            Keysym::Up | Keysym::KP_Up => Self::Move(-7),
            Keysym::Down | Keysym::KP_Down => Self::Move(7),
            Keysym::Page_Up | Keysym::KP_Page_Up => Self::Turn(-1),
            Keysym::Page_Down | Keysym::KP_Page_Down => Self::Turn(1),
            Keysym::Home | Keysym::KP_Home => Self::Today,
            _ => return None,
        })
    }
}

pub(crate) struct CalendarView {
    today: NaiveDate,
    selected: NaiveDate,
    /// Any day of the month that is shown.
    month: NaiveDate,
    /// `None` if khal is not used.
    events: Option<Vec<Event>>,
}

impl Default for CalendarView {
    fn default() -> Self {
        Self::new(Local::now().date_naive())
    }
}

impl CalendarView {
    fn new(today: NaiveDate) -> Self {
        Self {
            today,
            selected: today,
            month: today,
            events: None,
        }
    }

    /// Starts again with the current day. The known events stay until they were read again.
    pub(crate) fn open(&mut self) -> Request {
        self.today = Local::now().date_naive();
        self.handle(CalendarEvent::Today);
        self.request()
    }

    /// Follows the date at midnight.
    pub(crate) fn update_today(&mut self, today: NaiveDate) {
        if self.selected == self.today && today != self.today {
            self.selected = today;
            self.month = today;
        }
        self.today = today;
    }

    pub(crate) fn update_events(&mut self, events: Option<Vec<Event>>) {
        self.events = events;
    }

    /// Returns what to read if other days are visible now.
    pub(crate) fn handle(&mut self, event: CalendarEvent) -> Option<Request> {
        let before = self.first_visible();
        match event {
            CalendarEvent::Turn(months) => {
                self.month = add_months(self.month, months).unwrap_or(self.month);
            }
            CalendarEvent::Move(days) => {
                self.select(add_days(self.selected, days));
            }
            CalendarEvent::Select(index) => {
                self.select(before.checked_add_days(Days::new(index.into())));
            }
            CalendarEvent::Today => self.select(Some(self.today)),
        }
        (self.first_visible() != before).then(|| self.request())
    }

    fn select(&mut self, day: Option<NaiveDate>) {
        // `None` is beyond the dates that can be calculated with.
        if let Some(day) = day {
            self.selected = day;
            self.month = day;
        }
    }

    fn request(&self) -> Request {
        Request {
            from: self.first_visible(),
            days: VISIBLE_DAYS,
        }
    }

    /// The Monday of the week in which the month begins.
    fn first_visible(&self) -> NaiveDate {
        let first = self.month.with_day(1).unwrap_or(self.month);
        first
            .week(Weekday::Mon)
            .checked_first_day()
            .unwrap_or(first)
    }

    pub(crate) fn show(&self, window: &CalendarWindow) {
        let text = |day: NaiveDate, format| day.format(format).to_string().to_uppercase();
        window.set_day(text(self.selected, "%d").into());
        window.set_weekday(text(self.selected, "%A").into());
        window.set_date(text(self.selected, "%B %Y").into());
        window.set_distance(describe_distance(self.today, self.selected).into());
        window.set_week(format!("WEEK {}", self.selected.iso_week().week()).into());
        let year_length = if self.selected.leap_year() { 366 } else { 365 };
        window.set_day_of_year(format!("DAY {} / {year_length}", self.selected.ordinal()).into());
        window.set_month(text(self.month, "%B %Y").into());

        let events = self.events.as_deref().unwrap_or_default();
        let visible: Vec<NaiveDate> = self
            .first_visible()
            .iter_days()
            .take(VISIBLE_DAYS as usize)
            .collect();
        let days = visible
            .iter()
            .map(|day| CalendarDay {
                number: day.day() as i32,
                in_month: day.month() == self.month.month(),
                is_today: *day == self.today,
                is_selected: *day == self.selected,
                is_weekend: matches!(day.weekday(), Weekday::Sat | Weekday::Sun),
                has_events: events.iter().any(|event| event.is_on(*day)),
            })
            .collect();
        window.set_days(models::update(window.get_days(), days));
        let weeks = visible
            .iter()
            .step_by(7)
            .map(|day| day.iso_week().week() as i32)
            .collect();
        window.set_weeks(models::update(window.get_weeks(), weeks));

        window.set_has_agenda(self.events.is_some());
        window.set_entries(models::update(window.get_entries(), self.entries()));
    }

    /// The events of the selected day, those for the whole day first.
    fn entries(&self) -> Vec<CalendarEntry> {
        let mut events: Vec<&Event> = self
            .events
            .iter()
            .flatten()
            .filter(|event| event.is_on(self.selected))
            .collect();
        // khal sorts by time.
        events.sort_by_key(|event| event.start_time.is_some());
        let hidden = events.len().saturating_sub(MAX_ENTRIES);
        // The last row tells how many do not fit.
        let shown = if hidden > 0 {
            MAX_ENTRIES - 1
        } else {
            events.len()
        };
        let mut entries: Vec<CalendarEntry> = events[..shown]
            .iter()
            .map(|event| CalendarEntry {
                time: match &event.start_time {
                    Some(time) if event.first_day == self.selected => time.as_str().into(),
                    Some(_) => "ONGOING".into(),
                    None => "ALL DAY".into(),
                },
                title: event.title.as_str().into(),
                location: event.location.as_str().into(),
            })
            .collect();
        if hidden > 0 {
            entries.push(CalendarEntry {
                title: format!("{} more", hidden + 1).into(),
                ..CalendarEntry::default()
            });
        }
        entries
    }
}

fn add_days(day: NaiveDate, days: i32) -> Option<NaiveDate> {
    let count = Days::new(days.unsigned_abs().into());
    if days < 0 {
        day.checked_sub_days(count)
    } else {
        day.checked_add_days(count)
    }
}

fn add_months(day: NaiveDate, months: i32) -> Option<NaiveDate> {
    let count = Months::new(months.unsigned_abs());
    if months < 0 {
        day.checked_sub_months(count)
    } else {
        day.checked_add_months(count)
    }
}

fn describe_distance(today: NaiveDate, day: NaiveDate) -> String {
    match day.signed_duration_since(today).num_days() {
        0 => "TODAY".into(),
        1 => "TOMORROW".into(),
        -1 => "YESTERDAY".into(),
        days if days > 0 => format!("IN {days} DAYS"),
        days => format!("{} DAYS AGO", -days),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::agenda::tests::event;

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    /// Saturday, 26 December 2026, with several events on the 31st.
    pub(crate) fn view() -> CalendarView {
        let mut view = CalendarView::new(day(2026, 12, 26));
        let mut party = event("Party", day(2026, 12, 31), day(2027, 1, 1));
        party.start_time = Some("20:00".into());
        party.location = "Rooftop".into();
        view.update_events(Some(vec![
            party,
            event("Trip", day(2026, 12, 30), day(2027, 1, 2)),
        ]));
        view
    }

    #[test]
    fn months_begin_with_a_monday() {
        let mut view = view();
        assert_eq!(view.first_visible(), day(2026, 11, 30));
        // The same days stay visible, so nothing has to be read.
        assert_eq!(view.handle(CalendarEvent::Move(1)), None);
        let request = view.handle(CalendarEvent::Turn(2)).unwrap();
        // The month itself begins with a Monday.
        assert_eq!((request.from, request.days), (day(2027, 2, 1), 42));
        assert_eq!(view.selected, day(2026, 12, 27));
    }

    #[test]
    fn selecting_a_day_shows_its_month() {
        let mut view = view();
        // The last visible one.
        view.handle(CalendarEvent::Select(41));
        assert_eq!(view.selected, day(2027, 1, 10));
        assert_eq!(view.first_visible(), day(2026, 12, 28));
        view.handle(CalendarEvent::Move(-7));
        view.handle(CalendarEvent::Move(-7));
        assert_eq!(view.selected, day(2026, 12, 27));
        view.handle(CalendarEvent::Turn(-12));
        view.handle(CalendarEvent::Today);
        assert_eq!(view.first_visible(), day(2026, 11, 30));
        // Nobody can turn beyond the end of time.
        view.handle(CalendarEvent::Turn(i32::MAX));
        view.handle(CalendarEvent::Turn(i32::MIN));
    }

    #[test]
    fn midnight_moves_the_selection_only_from_today() {
        let mut view = view();
        view.update_today(day(2026, 12, 27));
        assert_eq!(view.selected, day(2026, 12, 27));
        view.handle(CalendarEvent::Move(3));
        view.update_today(day(2026, 12, 28));
        assert_eq!(view.selected, day(2026, 12, 30));
    }

    #[test]
    fn events_of_a_day_are_listed() {
        let mut view = view();
        assert!(view.entries().is_empty());
        view.handle(CalendarEvent::Move(5));
        let texts = |view: &CalendarView| -> Vec<(String, String)> {
            let entries = view.entries().into_iter();
            entries
                .map(|entry| (entry.time.into(), entry.title.into()))
                .collect()
        };
        let pair = |time: &str, title: &str| (time.to_owned(), title.to_owned());
        assert_eq!(
            texts(&view),
            [pair("ALL DAY", "Trip"), pair("20:00", "Party")]
        );
        view.handle(CalendarEvent::Move(1));
        assert_eq!(
            texts(&view),
            [pair("ALL DAY", "Trip"), pair("ONGOING", "Party")]
        );
        let many = vec![event("One", view.selected, view.selected); 9];
        view.update_events(Some(many));
        assert_eq!(view.entries().len(), MAX_ENTRIES);
        assert_eq!(view.entries()[MAX_ENTRIES - 1].title, "3 more");
    }

    #[test]
    fn distances_are_described() {
        let today = day(2026, 12, 26);
        for (day, text) in [
            (today, "TODAY"),
            (day(2026, 12, 27), "TOMORROW"),
            (day(2026, 12, 25), "YESTERDAY"),
            (day(2027, 1, 1), "IN 6 DAYS"),
            (day(2025, 12, 26), "365 DAYS AGO"),
        ] {
            assert_eq!(describe_distance(today, day), text);
        }
    }
}
