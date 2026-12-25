//! Reads events from khal, which other programs such as vdirsyncer fill.

use std::{
    io,
    process::{Command, Stdio},
    sync::mpsc::{self, Sender},
    thread,
};

use chrono::{Days, NaiveDate};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Event {
    pub(crate) title: String,
    pub(crate) location: String,
    pub(crate) first_day: NaiveDate,
    pub(crate) last_day: NaiveDate,
    /// As written by khal, or `None` for the whole day.
    pub(crate) start_time: Option<String>,
}

impl Event {
    pub(crate) fn is_on(&self, day: NaiveDate) -> bool {
        (self.first_day..=self.last_day).contains(&day)
    }
}

/// Reads the events of so many days, starting with the given one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Request {
    pub(crate) from: NaiveDate,
    pub(crate) days: u64,
}

/// Publishes the events of every request, or `None` if khal is missing or not set up.
pub(crate) fn start(
    publish: impl Fn(Option<Vec<Event>>) -> bool + Send + 'static,
) -> io::Result<Sender<Request>> {
    let (sender, requests) = mpsc::channel::<Request>();
    thread::Builder::new()
        .name("agenda".into())
        .spawn(move || {
            while let Ok(request) = requests.recv() {
                // Only the latest one matters after turning several pages.
                let request = requests.try_iter().last().unwrap_or(request);
                if !publish(read(request)) {
                    return;
                }
            }
        })?;
    Ok(sender)
}

fn read(request: Request) -> Option<Vec<Event>> {
    // Dates are read and written as the user has set it up.
    let format = date_format(&khal(&["printformats"])?)?;
    let to = request.from.checked_add_days(Days::new(request.days))?;
    let mut arguments = vec!["list", "--once"];
    for field in [
        "title",
        "location",
        "start-date-long",
        "end-date-long",
        "start-time",
        "all-day",
    ] {
        arguments.extend(["--json", field]);
    }
    let [from, to] = [request.from, to].map(|day| day.format(&format).to_string());
    arguments.extend([from.as_str(), to.as_str()]);
    Some(parse(&khal(&arguments)?, &format))
}

/// Returns `None` if khal is missing or fails, for example without a configuration.
fn khal(arguments: &[&str]) -> Option<String> {
    let output = Command::new("khal")
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// khal shows its formats with the example of Saturday, 21 December 2013.
fn date_format(examples: &str) -> Option<String> {
    let example = examples
        .lines()
        .find_map(|line| line.strip_prefix("longdateformat:"))?;
    let format = [
        ("2013", "%Y"),
        ("13", "%y"),
        ("12", "%m"),
        ("21", "%d"),
        ("December", "%B"),
        ("Dec", "%b"),
        ("Saturday", "%A"),
        ("Sat", "%a"),
    ]
    .into_iter()
    .fold(example.trim().to_owned(), |format, (text, field)| {
        format.replace(text, field)
    });
    Some(format)
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Row {
    title: String,
    location: String,
    start_date_long: String,
    end_date_long: String,
    start_time: String,
    all_day: String,
}

/// Every line lists the events of one day.
fn parse(output: &str, format: &str) -> Vec<Event> {
    let date = |text: &str| NaiveDate::parse_from_str(text, format).ok();
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<Vec<Row>>(line).ok())
        .flatten()
        .filter_map(|row| {
            let first_day = date(&row.start_date_long)?;
            Some(Event {
                first_day,
                last_day: date(&row.end_date_long)?.max(first_day),
                start_time: (row.all_day != "True").then_some(row.start_time),
                title: row.title,
                location: row.location,
            })
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn event(title: &str, first: NaiveDate, last: NaiveDate) -> Event {
        Event {
            title: title.into(),
            location: String::new(),
            first_day: first,
            last_day: last,
            start_time: None,
        }
    }

    #[test]
    fn formats_are_recognized_by_their_example() {
        for (example, expected) in [
            ("21.12.2013", "%d.%m.%Y"),
            ("12/21/13", "%m/%d/%y"),
            ("Sat 21 December 2013", "%a %d %B %Y"),
        ] {
            let examples = format!("dateformat: 21.12.\nlongdateformat: {example}\n");
            assert_eq!(date_format(&examples).as_deref(), Some(expected));
        }
        assert_eq!(date_format("critical: no configuration"), None);
    }

    #[test]
    fn events_are_read() {
        let output = r#"[]
[{"start-date-long": "28.12.26", "start-time": "09:30", "end-date-long": "28.12.26", "title": "Say \"hi\"", "location": "Here", "all-day": "False"}]
not json
[{"start-date-long": "30.12.26", "start-time": "", "end-date-long": "02.01.27", "title": "Trip", "location": "", "all-day": "True"}, {"start-date-long": "?", "start-time": "", "end-date-long": "?", "title": "Broken", "location": "", "all-day": "True"}]"#;
        let events = parse(output, "%d.%m.%y");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].title, "Say \"hi\"");
        assert_eq!(events[0].start_time.as_deref(), Some("09:30"));
        assert_eq!(events[1].start_time, None);
        let day = |year, month, day| NaiveDate::from_ymd_opt(year, month, day).unwrap();
        assert!(events[1].is_on(day(2027, 1, 1)));
        assert!(!events[1].is_on(day(2027, 1, 3)));
    }
}
